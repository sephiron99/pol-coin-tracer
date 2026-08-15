//! XRP Ledger 어댑터 — 공개 JSON-RPC(키 불필요, `XRPL_RPC_URL`로 교체 가능)
//!
//! `account_tx`가 메타데이터를 포함한 페이지(마커 페이지네이션)로 내역을 주므로
//! 트랜잭션당 추가 호출이 없다. Payment 유형은 부분지불에 안전한 `delivered_amount`로
//! 금액을 읽고(XRP 드롭 또는 IOU 객체), 그 외 유형(OfferCreate 등)은 메타의
//! 잔액 변화(AffectedNodes: AccountRoot=XRP, RippleState=IOU)로 실이동을 추적한다.
//! 남의 트랜잭션이 기준지갑의 오퍼를 체결한 경우도 잔액 변화로 잡힌다.
//! 잔액 변화가 없으면 개시자에 한해 수수료 행(수량 0) — EVM·솔라나와 같은 원칙.
//!
//! 시각 주의: XRPL의 date는 리플 에포크(2000-01-01T00:00:00Z) 기준 초

use chrono::DateTime;
use serde_json::{Value, json};

use crate::provider::{ChainAdapter, Error};
use crate::record::{Direction, TransferRecord};

const DEFAULT_RPC: &str = "https://xrplcluster.com";
/// 리플 에포크(2000-01-01) → 유닉스 에포크 오프셋 초
const RIPPLE_EPOCH_OFFSET: i64 = 946_684_800;
const PAGE_LIMIT: u32 = 200;
/// 다른 어댑터들과 같은 취지의 조회 상한
const MAX_TXS: usize = 1000;

pub struct XrpAdapter {
    client: reqwest::Client,
    rpc_url: String,
}

impl XrpAdapter {
    pub fn new() -> Result<Self, Error> {
        Ok(Self {
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()?,
            rpc_url: std::env::var("XRPL_RPC_URL").unwrap_or_else(|_| DEFAULT_RPC.into()),
        })
    }

    /// JSON-RPC 호출. 429(요청 과다)면 10초 대기 후 1회 재시도
    async fn rpc(&self, body: &Value) -> Result<Value, Error> {
        let mut resp = self.client.post(&self.rpc_url).json(body).send().await?;
        if resp.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
            tokio::time::sleep(std::time::Duration::from_secs(10)).await;
            resp = self.client.post(&self.rpc_url).json(body).send().await?;
        }
        let v: Value = resp.error_for_status()?.json().await?;
        if v["result"]["status"].as_str() == Some("error") {
            let code = v["result"]["error"].as_str().unwrap_or("unknown");
            return Err(format!("XRPL RPC 오류(주소 형식 확인): {code}").into());
        }
        Ok(v)
    }
}

impl ChainAdapter for XrpAdapter {
    async fn fetch_transfers(&self, wallet: &str) -> Result<Vec<TransferRecord>, Error> {
        let mut items: Vec<Value> = Vec::new();
        let mut marker: Option<Value> = None;
        loop {
            let mut params = json!({
                "account": wallet,
                "ledger_index_min": -1,
                "ledger_index_max": -1,
                "limit": PAGE_LIMIT,
                "forward": false,
            });
            if let Some(m) = &marker {
                params["marker"] = m.clone();
            }
            let v = self
                .rpc(&json!({"method": "account_tx", "params": [params]}))
                .await?;
            if let Some(page) = v["result"]["transactions"].as_array() {
                items.extend(page.iter().cloned());
            }
            marker = v["result"].get("marker").filter(|m| !m.is_null()).cloned();
            if marker.is_none() {
                break;
            }
            if items.len() >= MAX_TXS {
                eprintln!(
                    "경고: 트랜잭션이 많아 최신 {}건까지만 조회합니다",
                    items.len()
                );
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        }

        let mut records: Vec<TransferRecord> = items
            .iter()
            .flat_map(|i| item_to_records(i, wallet))
            .collect();
        records.sort_by_key(|r| r.time); // 최신순 응답을 시간 오름차순으로
        Ok(records)
    }
}

/// 드롭 문자열(XRP) 또는 IOU 객체 → (자산 심볼, 수량, 비고)
fn parse_amount(v: &Value) -> Option<(String, f64, String)> {
    if let Some(drops) = v.as_str() {
        return Some((
            "XRP".into(),
            drops.parse::<f64>().ok()? / 1e6,
            String::new(),
        ));
    }
    let value: f64 = v["value"].as_str()?.parse().ok()?;
    let currency = currency_code(v["currency"].as_str()?);
    let issuer = v["issuer"].as_str().unwrap_or("");
    Some((currency, value, format!("IOU(발행자 {issuer})")))
}

/// 통화 코드: 3자면 그대로, 160비트 hex면 ASCII 복원 시도
fn currency_code(c: &str) -> String {
    if c.len() != 40 {
        return c.into();
    }
    let bytes: Option<Vec<u8>> = (0..c.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&c[i..i + 2], 16).ok())
        .collect();
    match bytes {
        Some(b) => {
            let text: String = b
                .into_iter()
                .take_while(|&x| x != 0)
                .map(char::from)
                .collect();
            if !text.is_empty() && text.chars().all(|ch| ch.is_ascii_graphic()) {
                text
            } else {
                format!("{}…", &c[..6])
            }
        }
        None => format!("{}…", &c[..6]),
    }
}

/// meta.AffectedNodes에서 기준지갑의 자산별 잔액 변화를 추출.
/// 반환: (자산 심볼, 변화량 — 입금 +/출금 −, IOU 발행자 — XRP는 빈 문자열)
fn balance_changes(meta: &Value, wallet: &str) -> Vec<(String, f64, String)> {
    let mut changes = Vec::new();
    for node in meta["AffectedNodes"]
        .as_array()
        .map(|a| a.as_slice())
        .unwrap_or_default()
    {
        let (inner, created) = if !node["ModifiedNode"].is_null() {
            (&node["ModifiedNode"], false)
        } else if !node["CreatedNode"].is_null() {
            (&node["CreatedNode"], true)
        } else if !node["DeletedNode"].is_null() {
            (&node["DeletedNode"], false)
        } else {
            continue;
        };
        let fields = if created {
            &inner["NewFields"]
        } else {
            &inner["FinalFields"]
        };

        match inner["LedgerEntryType"].as_str() {
            // XRP 잔액: 기준지갑의 AccountRoot
            Some("AccountRoot") if fields["Account"].as_str() == Some(wallet) => {
                let parse_drops = |v: &Value| {
                    v.as_str()
                        .and_then(|s| s.parse::<f64>().ok())
                        .map(|d| d / 1e6)
                };
                let Some(fin) = parse_drops(&fields["Balance"]) else {
                    continue;
                };
                let prev = if created {
                    0.0
                } else {
                    // PreviousFields에 Balance가 없으면 이 트랜잭션에서 변화 없음
                    match parse_drops(&inner["PreviousFields"]["Balance"]) {
                        Some(p) => p,
                        None => continue,
                    }
                };
                if fin != prev {
                    changes.push(("XRP".into(), fin - prev, String::new()));
                }
            }
            // IOU 잔액: 트러스트라인. Balance는 low 계정 관점 부호
            Some("RippleState") => {
                let low = fields["LowLimit"]["issuer"].as_str();
                let high = fields["HighLimit"]["issuer"].as_str();
                let (sign, issuer) = if low == Some(wallet) {
                    (1.0, high.unwrap_or_default())
                } else if high == Some(wallet) {
                    (-1.0, low.unwrap_or_default())
                } else {
                    continue;
                };
                let parse_value =
                    |v: &Value| v["value"].as_str().and_then(|s| s.parse::<f64>().ok());
                let Some(fin) = parse_value(&fields["Balance"]) else {
                    continue;
                };
                let prev = if created {
                    0.0
                } else {
                    match parse_value(&inner["PreviousFields"]["Balance"]) {
                        Some(p) => p,
                        None => continue,
                    }
                };
                if fin != prev {
                    let currency =
                        currency_code(fields["Balance"]["currency"].as_str().unwrap_or(""));
                    changes.push((currency, sign * (fin - prev), issuer.to_string()));
                }
            }
            _ => {}
        }
    }
    changes
}

/// account_tx 항목 하나 → 레코드들. 기준지갑과 무관하거나 검증 안 된 항목은 빈 벡터
fn item_to_records(item: &Value, wallet: &str) -> Vec<TransferRecord> {
    // rippled api_version에 따라 tx 또는 tx_json
    let Some(tx) = [&item["tx"], &item["tx_json"]]
        .into_iter()
        .find(|t| !t.is_null())
    else {
        return Vec::new();
    };
    let meta = &item["meta"];
    let Some(time) = tx["date"]
        .as_i64()
        .and_then(|d| DateTime::from_timestamp(d + RIPPLE_EPOCH_OFFSET, 0))
    else {
        return Vec::new();
    };
    let hash = tx["hash"]
        .as_str()
        .or(item["hash"].as_str())
        .unwrap_or_default()
        .to_string();
    let sender = tx["Account"].as_str().unwrap_or_default();
    let is_sender = sender == wallet;
    let tx_type = tx["TransactionType"].as_str().unwrap_or_default();
    let success = meta["TransactionResult"].as_str() == Some("tesSUCCESS");
    // 수수료(드롭)는 개시자 부담
    let fee = is_sender
        .then(|| tx["Fee"].as_str().and_then(|f| f.parse::<f64>().ok()))
        .flatten()
        .map(|drops| drops / 1e6);

    let base = TransferRecord {
        time,
        direction: Direction::Out,
        from: None,
        to: None,
        asset: "XRP".into(),
        amount: 0.0,
        fee,
        hash,
        chain: "xrp".into(),
        note: String::new(),
        balance: None,
    };

    // 실패: 개시자에게만 수수료 행
    if !success {
        return if is_sender {
            vec![TransferRecord {
                from: Some(sender.to_string()),
                note: format!("유형: {tx_type}, 실패"),
                ..base
            }]
        } else {
            Vec::new()
        };
    }

    // 모든 유형을 메타 잔액 변화(AffectedNodes)로 기록한다 — 기준지갑의 실제 자산 이동은
    // 이것이 유일한 진실원. Payment의 delivered_amount는 "수취인이 받은 것"이라
    // 교차통화 결제(XRP를 보내 IOU를 전달)에서는 지갑의 실제 지출과 다르다.
    // 부분지불(tfPartialPayment)도 잔액 변화라 자동으로 안전
    let destination = tx["Destination"].as_str().unwrap_or_default();
    let is_payment = tx_type == "Payment";
    let mut records = Vec::new();
    for (asset, delta, issuer) in balance_changes(meta, wallet) {
        // 개시자의 XRP 변화량에는 수수료가 섞여 있으므로 분리 (Fee 컬럼은 base에 이미 있음)
        let transferred = if asset == "XRP" && is_sender {
            delta + fee.unwrap_or(0.0)
        } else {
            delta
        };
        if transferred.abs() < 1e-9 {
            continue; // 수수료뿐인 XRP 변화 — 아래 수수료 행으로 처리
        }
        // 상대방 주소는 Payment에서만 특정 가능 (오퍼 체결 등은 상대가 여럿일 수 있음)
        let (direction, from, to) = if transferred > 0.0 {
            let payer = is_payment.then(|| sender.to_string());
            (Direction::In, payer, Some(wallet.to_string()))
        } else {
            let payee = (is_payment && !destination.is_empty()).then(|| destination.to_string());
            (Direction::Out, Some(wallet.to_string()), payee)
        };
        let mut notes = Vec::new();
        if !is_payment {
            notes.push(format!("유형: {tx_type}"));
        }
        if !issuer.is_empty() {
            notes.push(format!("IOU(발행자 {issuer})"));
        }
        records.push(TransferRecord {
            direction,
            from,
            to,
            asset,
            amount: transferred.abs(),
            // 수수료는 이 해시의 첫 행에만 기재해 중복 집계 방지
            fee: if records.is_empty() { fee } else { None },
            note: notes.join(", "),
            ..base.clone()
        });
    }
    if records.is_empty() && is_sender {
        // 잔액 변화 없음(TrustSet·미체결 오퍼 등) — 수수료 행
        records.push(TransferRecord {
            from: Some(sender.to_string()),
            note: format!("유형: {tx_type}"),
            ..base
        });
    }
    records
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: &str = "r기준지갑";

    /// 기준지갑의 XRP 잔액이 pre → post로 바뀌는 AccountRoot 노드 (드롭)
    fn xrp_node(pre: i64, post: i64) -> Value {
        json!({"ModifiedNode": {"LedgerEntryType": "AccountRoot",
            "FinalFields": {"Account": W, "Balance": post.to_string()},
            "PreviousFields": {"Balance": pre.to_string()}}})
    }

    /// 기준지갑의 IOU 트러스트라인 변화 (low 계정이 기준지갑)
    fn iou_node(currency: &str, pre: &str, post: &str) -> Value {
        json!({"ModifiedNode": {"LedgerEntryType": "RippleState",
            "FinalFields": {
                "LowLimit": {"issuer": W}, "HighLimit": {"issuer": "r발행자"},
                "Balance": {"currency": currency, "value": post}},
            "PreviousFields": {"Balance": {"value": pre}}}})
    }

    fn payment(sender: &str, dest: &str, nodes: Vec<Value>) -> Value {
        json!({
            "tx": {
                "TransactionType": "Payment", "Account": sender, "Destination": dest,
                "Fee": "12", "date": 700_000_000, "hash": "해시"
            },
            "meta": {"TransactionResult": "tesSUCCESS", "AffectedNodes": nodes}
        })
    }

    #[test]
    fn xrp_payment_out_with_fee() {
        // 25 XRP 송금 + 수수료 12드롭 → AccountRoot는 25.000012 XRP 감소
        let item = payment(W, "상대", vec![xrp_node(100_000_000, 74_999_988)]);
        let r = &item_to_records(&item, W)[0];
        assert_eq!(r.direction, Direction::Out);
        assert_eq!(r.asset, "XRP");
        assert!((r.amount - 25.0).abs() < 1e-9); // 수수료를 분리한 순 송금액
        assert_eq!(r.fee, Some(0.000012));
        assert_eq!(r.to.as_deref(), Some("상대"));
        // 리플 에포크 변환: 700,000,000 + 946,684,800 = 2022-03-08 근방
        assert_eq!(r.time.timestamp(), 1_646_684_800);
    }

    #[test]
    fn xrp_payment_in_without_fee() {
        let item = payment("상대", W, vec![xrp_node(0, 1_000_000)]);
        let r = &item_to_records(&item, W)[0];
        assert_eq!(r.direction, Direction::In);
        assert_eq!(r.amount, 1.0);
        assert_eq!(r.fee, None); // 수수료는 보낸 쪽 부담
        assert_eq!(r.from.as_deref(), Some("상대"));
    }

    #[test]
    fn iou_payment_notes_issuer() {
        let item = payment("상대", W, vec![iou_node("USD", "0", "9.5")]);
        let r = &item_to_records(&item, W)[0];
        assert_eq!(r.asset, "USD");
        assert_eq!(r.amount, 9.5);
        assert_eq!(r.direction, Direction::In);
        assert!(r.note.contains("발행자 r발행자"));
    }

    #[test]
    fn cross_currency_payment_records_what_the_wallet_actually_spent() {
        // 지갑이 XRP를 팔아 상대에게 USD를 전달 — delivered_amount는 USD지만
        // 지갑이 실제로 쓴 것은 XRP 30. 잔액 변화 기준이라 XRP 지출로 기록돼야 함
        let mut item = payment(W, "상대", vec![xrp_node(100_000_000, 69_999_988)]);
        item["meta"]["delivered_amount"] =
            json!({"currency": "USD", "issuer": "r발행자", "value": "10"});
        let records = item_to_records(&item, W);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].asset, "XRP");
        assert_eq!(records[0].direction, Direction::Out);
        assert!((records[0].amount - 30.0).abs() < 1e-9);
    }

    #[test]
    fn hex_currency_decodes_to_ascii() {
        // "RLUSD" 패딩된 160비트 hex
        assert_eq!(
            currency_code("524C555344000000000000000000000000000000"),
            "RLUSD"
        );
        assert_eq!(currency_code("USD"), "USD");
    }

    #[test]
    fn non_payment_without_balance_change_is_fee_only() {
        let item = json!({
            "tx": {"TransactionType": "OfferCreate", "Account": W, "Fee": "10",
                    "date": 700_000_000, "hash": "해시"},
            "meta": {"TransactionResult": "tesSUCCESS"}
        });
        let r = item_to_records(&item, W);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].amount, 0.0);
        assert_eq!(r[0].fee, Some(0.00001));
        assert!(r[0].note.contains("OfferCreate"));
    }

    #[test]
    fn unrelated_or_failed_incoming_is_skipped() {
        // 실패한 Payment를 상대가 개시 → 지갑 입장에선 기록할 것 없음
        let mut item = payment("상대", W, vec![xrp_node(0, 1_000_000)]);
        item["meta"]["TransactionResult"] = json!("tecPATH_DRY");
        assert!(item_to_records(&item, W).is_empty());
    }

    #[test]
    fn offer_create_tracks_balance_changes() {
        // 지갑이 오퍼 생성 → 즉시 체결: XRP 50 지출(+수수료 12드롭), USD 25 수취
        let item = json!({
            "tx": {"TransactionType": "OfferCreate", "Account": W, "Fee": "12",
                    "date": 700_000_000, "hash": "해시"},
            "meta": {"TransactionResult": "tesSUCCESS", "AffectedNodes": [
                {"ModifiedNode": {"LedgerEntryType": "AccountRoot",
                    "FinalFields": {"Account": W, "Balance": "50000000"},
                    "PreviousFields": {"Balance": "100000012"}}},
                {"CreatedNode": {"LedgerEntryType": "RippleState",
                    "NewFields": {
                        "LowLimit": {"issuer": W}, "HighLimit": {"issuer": "r게이트웨이"},
                        "Balance": {"currency": "USD", "value": "25"}}}}
            ]}
        });
        let r = item_to_records(&item, W);
        assert_eq!(r.len(), 2);
        assert_eq!(
            (r[0].asset.as_str(), r[0].direction),
            ("XRP", Direction::Out)
        );
        assert!((r[0].amount - 50.0).abs() < 1e-9); // 수수료 분리 후 50 XRP
        assert_eq!(r[0].fee, Some(0.000012));
        assert_eq!(
            (r[1].asset.as_str(), r[1].direction),
            ("USD", Direction::In)
        );
        assert_eq!(r[1].amount, 25.0);
        assert_eq!(r[1].fee, None); // 수수료는 첫 행에만
        assert!(r[1].note.contains("IOU(발행자 r게이트웨이)"));
    }

    #[test]
    fn passive_offer_fill_by_others_tx_is_recorded() {
        // 상대의 OfferCreate가 지갑의 대기 오퍼를 체결: 지갑은 USD 2 지출, XRP 10 수취
        let item = json!({
            "tx": {"TransactionType": "OfferCreate", "Account": "상대", "Fee": "12",
                    "date": 700_000_000, "hash": "해시"},
            "meta": {"TransactionResult": "tesSUCCESS", "AffectedNodes": [
                {"ModifiedNode": {"LedgerEntryType": "AccountRoot",
                    "FinalFields": {"Account": W, "Balance": "15000000"},
                    "PreviousFields": {"Balance": "5000000"}}},
                {"ModifiedNode": {"LedgerEntryType": "RippleState",
                    "FinalFields": {
                        "LowLimit": {"issuer": W}, "HighLimit": {"issuer": "r게이트웨이"},
                        "Balance": {"currency": "USD", "value": "3"}},
                    "PreviousFields": {"Balance": {"value": "5"}}}}
            ]}
        });
        let r = item_to_records(&item, W);
        assert_eq!(r.len(), 2);
        assert_eq!(
            (r[0].asset.as_str(), r[0].direction),
            ("XRP", Direction::In)
        );
        assert_eq!(r[0].amount, 10.0);
        assert_eq!(r[0].fee, None); // 수수료는 상대 부담
        assert_eq!(
            (r[1].asset.as_str(), r[1].direction),
            ("USD", Direction::Out)
        );
        assert_eq!(r[1].amount, 2.0);
    }
}
