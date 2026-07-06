//! XRP Ledger 어댑터 — 공개 JSON-RPC(키 불필요, `XRPL_RPC_URL`로 교체 가능)
//!
//! `account_tx`가 메타데이터를 포함한 페이지(마커 페이지네이션)로 내역을 주므로
//! 트랜잭션당 추가 호출이 없다. Payment 유형은 부분지불에 안전한 `delivered_amount`로
//! 금액을 읽고(XRP 드롭 또는 IOU 객체), 지갑이 개시한 그 외 유형·실패 트랜잭션은
//! 수수료 행(수량 0)으로 기록한다 — EVM·솔라나 어댑터와 같은 원칙.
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
            let v = self.rpc(&json!({"method": "account_tx", "params": [params]})).await?;
            if let Some(page) = v["result"]["transactions"].as_array() {
                items.extend(page.iter().cloned());
            }
            marker = v["result"].get("marker").filter(|m| !m.is_null()).cloned();
            if marker.is_none() {
                break;
            }
            if items.len() >= MAX_TXS {
                eprintln!("경고: 트랜잭션이 많아 최신 {}건까지만 조회합니다", items.len());
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        }

        let mut records: Vec<TransferRecord> =
            items.iter().filter_map(|i| item_to_record(i, wallet)).collect();
        records.sort_by_key(|r| r.time); // 최신순 응답을 시간 오름차순으로
        Ok(records)
    }
}

/// 드롭 문자열(XRP) 또는 IOU 객체 → (자산 심볼, 수량, 비고)
fn parse_amount(v: &Value) -> Option<(String, f64, String)> {
    if let Some(drops) = v.as_str() {
        return Some(("XRP".into(), drops.parse::<f64>().ok()? / 1e6, String::new()));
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

/// account_tx 항목 하나 → 레코드. 기준지갑과 무관하거나 검증 안 된 항목은 None
fn item_to_record(item: &Value, wallet: &str) -> Option<TransferRecord> {
    // rippled api_version에 따라 tx 또는 tx_json
    let tx = [&item["tx"], &item["tx_json"]]
        .into_iter()
        .find(|t| !t.is_null())?;
    let meta = &item["meta"];
    let time = DateTime::from_timestamp(tx["date"].as_i64()? + RIPPLE_EPOCH_OFFSET, 0)?;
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
    };

    if tx_type == "Payment" && success {
        // 부분지불에 안전한 delivered_amount 우선, 없으면(구버전) Amount
        let delivered = [&meta["delivered_amount"], &tx["Amount"]]
            .into_iter()
            .find_map(parse_amount);
        let (asset, amount, note) = delivered?;
        let destination = tx["Destination"].as_str().unwrap_or_default();
        let direction = if is_sender {
            Direction::Out
        } else if destination == wallet {
            Direction::In
        } else {
            return None; // 경유·발행자 관련 등 기준지갑의 직접 수취/송금이 아님
        };
        Some(TransferRecord {
            direction,
            from: Some(sender.to_string()),
            to: Some(destination.to_string()),
            asset,
            amount,
            note,
            ..base
        })
    } else if is_sender {
        // 지갑이 개시한 그 외 유형·실패 트랜잭션: 수수료 행 (금액 이동은 미추적 — 비고로 안내)
        let mut notes = vec![format!("유형: {tx_type}")];
        if !success {
            notes.push("실패".into());
        }
        Some(TransferRecord {
            from: Some(sender.to_string()),
            note: notes.join(", "),
            ..base
        })
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: &str = "r기준지갑";

    fn payment(sender: &str, dest: &str, delivered: Value) -> Value {
        json!({
            "tx": {
                "TransactionType": "Payment", "Account": sender, "Destination": dest,
                "Fee": "12", "date": 700_000_000, "hash": "해시"
            },
            "meta": {"TransactionResult": "tesSUCCESS", "delivered_amount": delivered}
        })
    }

    #[test]
    fn xrp_payment_out_with_fee() {
        let r = item_to_record(&payment(W, "상대", json!("25000000")), W).unwrap();
        assert_eq!(r.direction, Direction::Out);
        assert_eq!(r.asset, "XRP");
        assert_eq!(r.amount, 25.0);
        assert_eq!(r.fee, Some(0.000012));
        // 리플 에포크 변환: 700,000,000 + 946,684,800 = 2022-03-08 근방
        assert_eq!(r.time.timestamp(), 1_646_684_800);
    }

    #[test]
    fn xrp_payment_in_without_fee() {
        let r = item_to_record(&payment("상대", W, json!("1000000")), W).unwrap();
        assert_eq!(r.direction, Direction::In);
        assert_eq!(r.amount, 1.0);
        assert_eq!(r.fee, None);
    }

    #[test]
    fn iou_payment_notes_issuer() {
        let iou = json!({"currency": "USD", "issuer": "r발행자", "value": "9.5"});
        let r = item_to_record(&payment("상대", W, iou), W).unwrap();
        assert_eq!(r.asset, "USD");
        assert_eq!(r.amount, 9.5);
        assert!(r.note.contains("발행자 r발행자"));
    }

    #[test]
    fn hex_currency_decodes_to_ascii() {
        // "RLUSD" 패딩된 160비트 hex
        assert_eq!(currency_code("524C555344000000000000000000000000000000"), "RLUSD");
        assert_eq!(currency_code("USD"), "USD");
    }

    #[test]
    fn non_payment_initiated_by_wallet_is_fee_only() {
        let item = json!({
            "tx": {"TransactionType": "OfferCreate", "Account": W, "Fee": "10",
                    "date": 700_000_000, "hash": "해시"},
            "meta": {"TransactionResult": "tesSUCCESS"}
        });
        let r = item_to_record(&item, W).unwrap();
        assert_eq!(r.amount, 0.0);
        assert_eq!(r.fee, Some(0.00001));
        assert!(r.note.contains("OfferCreate"));
    }

    #[test]
    fn unrelated_or_failed_incoming_is_skipped() {
        // 실패한 Payment를 상대가 개시 → 지갑 입장에선 기록할 것 없음
        let mut item = payment("상대", W, json!("1000000"));
        item["meta"]["TransactionResult"] = json!("tecPATH_DRY");
        assert!(item_to_record(&item, W).is_none());
    }
}
