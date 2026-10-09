//! Tron 어댑터 — TronGrid v1 공개 API (키 없이 동작, `TRONGRID_API_KEY`로 상향 가능)
//!
//! 두 엔드포인트를 병합한다:
//! * `/v1/accounts/{addr}/transactions` — 네이티브 TRX 이동(TransferContract)·컨트랙트 호출·
//!   **내부 트랜잭션**(컨트랙트 경유 TRX 이동 — 스왑 결과·거래소 출금). 주소는 hex(41…)
//! * `/v1/accounts/{addr}/transactions/trc20` — TRC-20 토큰 전송. 주소는 Base58(T…)
//!
//! 수수료(sun)는 개시자(owner)가 부담하므로 지갑이 개시한 행에만 기재하고, 실패 트랜잭션은
//! 수수료만 소각되므로 수수료 행만 남긴다(XRP와 동일). TRC-10은 자산 정밀도를 추가 조회 없이
//! 알 수 없어 수량은 기록하지 않고 개시 수수료만 반영한다.
//! 스테이킹(freeze)·보팅 보상 수령은 가용 잔고를 바꾸지만 전송이 아니라 미기록 — 활발한
//! 스테이킹 지갑은 잔고 컬럼이 온체인과 어긋날 수 있다.

use chrono::DateTime;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::provider::{ChainAdapter, Error};
use crate::record::{Direction, TransferRecord};

const API_BASE: &str = "https://api.trongrid.io/v1";
/// 페이지(200건)를 무한정 따라가지 않기 위한 상한 — 엔드포인트당 최대 1000건
const MAX_PAGES: usize = 5;
const SUN: f64 = 1e6;

pub struct TronAdapter {
    client: reqwest::Client,
    /// 선택 — 없으면 공개(저속) 쿼터로 동작
    api_key: Option<String>,
}

impl TronAdapter {
    pub fn new() -> Result<Self, Error> {
        Ok(Self {
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()?,
            api_key: std::env::var("TRONGRID_API_KEY")
                .ok()
                .filter(|k| !k.is_empty()),
        })
    }

    /// 429(요청 과다)면 잠시 대기 후 1회 재시도
    async fn get_json<T: serde::de::DeserializeOwned>(&self, url: &str) -> Result<T, Error> {
        let req = |u: &str| {
            let mut r = self.client.get(u);
            if let Some(k) = &self.api_key {
                r = r.header("TRON-PRO-API-KEY", k);
            }
            r
        };
        let mut resp = req(url).send().await?;
        if resp.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
            tokio::time::sleep(std::time::Duration::from_secs(10)).await;
            resp = req(url).send().await?;
        }
        Ok(resp
            .error_for_status()
            .map_err(|e| format!("TronGrid 조회 실패(주소 형식 확인): {e}"))?
            .json()
            .await?)
    }

    /// fingerprint 커서를 따라가며 한 엔드포인트의 data를 최대 MAX_PAGES까지 수집
    async fn paginate<T: serde::de::DeserializeOwned>(
        &self,
        base_url: &str,
        what: &str,
    ) -> Result<Vec<T>, Error> {
        let mut items = Vec::new();
        let mut fingerprint: Option<String> = None;
        for page_idx in 0..MAX_PAGES {
            if page_idx > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
            let url = match &fingerprint {
                None => base_url.to_string(),
                Some(fp) => format!("{base_url}&fingerprint={fp}"),
            };
            let page: Page<T> = self.get_json(&url).await?;
            items.extend(page.data);
            fingerprint = page.meta.and_then(|m| m.fingerprint);
            if fingerprint.is_none() {
                break;
            }
            if page_idx == MAX_PAGES - 1 {
                // 내림차순 조회라 상한 초과분은 "과거" 내역이 잘린다 → 잔고 누적이 부정확해질 수 있음
                eprintln!(
                    "경고: {what}이(가) 많아 최근 {}건까지만 조회했습니다 — 이전 이력이 잘려 잔고가 부정확할 수 있습니다(조회 구간을 좁혀 주세요)",
                    items.len()
                );
            }
        }
        Ok(items)
    }

    /// [min_ms, max_ms] 창의 내역 조회 (None이면 전체)
    async fn fetch_window(
        &self,
        wallet: &str,
        min_ms: Option<i64>,
        max_ms: Option<i64>,
    ) -> Result<Vec<TransferRecord>, Error> {
        let wallet_hex = base58_to_hex41(wallet)
            .ok_or("Tron 주소 형식 오류(T로 시작하는 Base58 34자여야 합니다)")?;
        let window = |url: String| {
            let mut u = url;
            if let Some(m) = min_ms {
                u.push_str(&format!("&min_timestamp={m}"));
            }
            if let Some(m) = max_ms {
                u.push_str(&format!("&max_timestamp={m}"));
            }
            u
        };

        // 네이티브(TRX)·컨트랙트 호출·내부 트랜잭션.
        // 최신부터 내림차순으로 받아(상한 초과 시 과거가 잘리도록 — 비트코인·EVM과 동일한 방향) 뒤집는다
        let mut txs: Vec<TronTx> = self
            .paginate(
                &window(format!(
                    "{API_BASE}/accounts/{wallet}/transactions?limit=200&order_by=block_timestamp,desc"
                )),
                "트랜잭션",
            )
            .await?;
        txs.reverse();

        tokio::time::sleep(std::time::Duration::from_millis(500)).await;

        // TRC-20 토큰 전송 (마찬가지로 최신부터 받아 뒤집는다)
        let mut tokens: Vec<Trc20Tx> = self
            .paginate(
                &window(format!(
                    "{API_BASE}/accounts/{wallet}/transactions/trc20?limit=200&order_by=block_timestamp,desc"
                )),
                "TRC-20 전송",
            )
            .await?;
        tokens.reverse();
        Ok(merge_records(&txs, &tokens, &wallet_hex, wallet))
    }
}

impl ChainAdapter for TronAdapter {
    async fn fetch_transfers(&self, wallet: &str) -> Result<Vec<TransferRecord>, Error> {
        self.fetch_window(wallet, None, None).await
    }

    // TronGrid는 밀리초 타임스탬프 창을 지원 — 창 [from_ts, to_ts)를 서버에서 자른다
    async fn fetch_transfers_between(
        &self,
        wallet: &str,
        from_ts: i64,
        to_ts: i64,
    ) -> Result<Vec<TransferRecord>, Error> {
        self.fetch_window(wallet, Some(from_ts * 1000), Some(to_ts * 1000 - 1))
            .await
    }

    /// 온체인 현재 잔고: TRX + 보유 TRC-20 (잔고 역산의 닻).
    /// 토큰 심볼·정밀도는 그 지갑의 해당 토큰 전송 1건에서 얻는다 —
    /// 전송 이력이 전혀 없는 토큰은 xlsx에 행도 없으므로 생략해도 무방
    async fn fetch_current_balances(
        &self,
        wallet: &str,
    ) -> Result<std::collections::HashMap<String, f64>, Error> {
        let mut out = std::collections::HashMap::new();
        let acc: serde_json::Value = self
            .get_json(&format!("{API_BASE}/accounts/{wallet}"))
            .await?;
        let Some(data) = acc.get("data").and_then(|d| d.get(0)) else {
            return Ok(out); // 미활성 계정
        };
        let trx_sun = data.get("balance").and_then(|b| b.as_i64()).unwrap_or(0);
        out.insert("TRX".into(), trx_sun as f64 / SUN);

        // 보유 TRC-20: [{"컨트랙트주소": "원단위 수량 문자열"}, …] — 과다 호출 방지 상한 10종
        let holdings: Vec<(String, f64)> = data
            .get("trc20")
            .and_then(|t| t.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|obj| obj.as_object())
                    .flat_map(|m| m.iter())
                    .filter_map(|(contract, raw)| {
                        Some((contract.clone(), raw.as_str()?.parse::<f64>().ok()?))
                    })
                    .collect()
            })
            .unwrap_or_default();
        for (contract, raw) in holdings.iter().take(10) {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            let url = format!(
                "{API_BASE}/accounts/{wallet}/transactions/trc20?limit=1&contract_address={contract}"
            );
            let Ok(page) = self.get_json::<Page<Trc20Tx>>(&url).await else {
                continue;
            };
            let Some(t) = page.data.first() else { continue };
            out.insert(
                t.token_info.symbol.clone(),
                raw / 10f64.powi(t.token_info.decimals as i32),
            );
        }
        Ok(out)
    }
}

// ── 주소 변환: Base58Check(T…) ↔ hex(41…) ────────────────────────────────

/// hex(41…) 주소 → Base58Check(T…). 형식이 아니면 원문 그대로
fn hex41_to_base58(hex_addr: &str) -> String {
    let Ok(mut payload) = alloy_primitives::hex::decode(hex_addr) else {
        return hex_addr.to_string();
    };
    if payload.len() != 21 || payload[0] != 0x41 {
        return hex_addr.to_string();
    }
    let check = Sha256::digest(Sha256::digest(&payload));
    payload.extend_from_slice(&check[..4]);
    bs58::encode(payload).into_string()
}

/// Base58Check(T…) 주소 → 소문자 hex(41…). 형식·체크섬 오류면 None
fn base58_to_hex41(addr: &str) -> Option<String> {
    let bytes = bs58::decode(addr).into_vec().ok()?;
    if bytes.len() != 25 || bytes[0] != 0x41 {
        return None;
    }
    let (payload, check) = bytes.split_at(21);
    if Sha256::digest(Sha256::digest(payload))[..4] != *check {
        return None;
    }
    Some(alloy_primitives::hex::encode(payload))
}

// ── 응답 형식 ─────────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct Page<T> {
    data: Vec<T>,
    meta: Option<Meta>,
}

#[derive(Deserialize)]
struct Meta {
    fingerprint: Option<String>,
}

#[derive(Deserialize)]
struct TronTx {
    #[serde(rename = "txID")]
    tx_id: String,
    /// 밀리초
    block_timestamp: i64,
    ret: Vec<Ret>,
    raw_data: RawData,
    #[serde(default)]
    internal_transactions: Vec<InternalTx>,
}

#[derive(Deserialize)]
struct Ret {
    #[serde(rename = "contractRet")]
    contract_ret: Option<String>,
    /// sun (1e-6 TRX) — 대역폭·에너지 소각 합계
    fee: Option<i64>,
}

#[derive(Deserialize)]
struct RawData {
    contract: Vec<Contract>,
}

#[derive(Deserialize)]
struct Contract {
    #[serde(rename = "type")]
    contract_type: String,
    parameter: Parameter,
}

#[derive(Deserialize)]
struct Parameter {
    /// 타입별로 필드가 달라 유연하게 (owner_address·to_address·amount·call_value …)
    value: serde_json::Value,
}

/// TronGrid v1의 내부 트랜잭션 — 주의: raw 노드 API(caller_address/callValueInfo)와
/// 필드명이 다르다. 실측(2026-07): from_address/to_address + data.call_value{"_": sun}
#[derive(Deserialize)]
struct InternalTx {
    from_address: Option<String>,
    to_address: Option<String>,
    data: Option<InternalData>,
}

#[derive(Deserialize)]
struct InternalData {
    rejected: Option<bool>,
    /// 자산별 이동량 맵 — 키 "_"가 TRX(sun), 그 외 키는 TRC-10 토큰 ID라 제외
    call_value: Option<std::collections::HashMap<String, i64>>,
}

#[derive(Deserialize)]
struct Trc20Tx {
    transaction_id: String,
    /// 밀리초
    block_timestamp: i64,
    /// Base58(T…)
    from: String,
    to: String,
    #[serde(rename = "type")]
    transfer_type: String,
    /// 정수 문자열 (10^decimals 단위)
    value: String,
    token_info: TokenInfo,
}

#[derive(Deserialize)]
struct TokenInfo {
    symbol: String,
    address: String,
    decimals: u32,
}

// ── 레코드 변환 ───────────────────────────────────────────────────────────

/// 두 엔드포인트의 수집물(각각 시간 오름차순) → 시간 오름차순 병합 레코드
fn merge_records(
    txs: &[TronTx],
    tokens: &[Trc20Tx],
    wallet_hex: &str,
    wallet_b58: &str,
) -> Vec<TransferRecord> {
    // 같은 시각이면 수수료(네이티브) 행이 토큰 행보다 앞에 오도록 먼저 쌓는다 (EVM과 동일)
    let mut records: Vec<TransferRecord> = txs
        .iter()
        .flat_map(|tx| tx_to_records(tx, wallet_hex, wallet_b58))
        .collect();
    records.extend(tokens.iter().filter_map(|t| trc20_to_record(t, wallet_b58)));
    records.sort_by_key(|r| r.time); // 안정 정렬 — 같은 시각이면 위 적재 순서 유지
    records
}

/// 네이티브 트랜잭션 하나 → 레코드들 (본 계약 + 내부 트랜잭션)
fn tx_to_records(tx: &TronTx, wallet_hex: &str, wallet_b58: &str) -> Vec<TransferRecord> {
    let Some(time) = DateTime::from_timestamp_millis(tx.block_timestamp) else {
        return Vec::new();
    };
    let base = TransferRecord {
        time,
        direction: Direction::Out,
        from: None,
        to: None,
        asset: "TRX".into(),
        amount: 0.0,
        fee: None,
        hash: tx.tx_id.clone(),
        chain: "tron".into(),
        note: String::new(),
        balance: None,
    };
    let fee_sun = tx.ret.first().and_then(|r| r.fee).unwrap_or(0);
    let fee = (fee_sun > 0).then(|| fee_sun as f64 / SUN);
    let success = tx.ret.first().and_then(|r| r.contract_ret.as_deref()) == Some("SUCCESS");

    let mut records = Vec::new();
    let Some(contract) = tx.raw_data.contract.first() else {
        return records;
    };
    let v = &contract.parameter.value;
    let field = |name: &str| v.get(name).and_then(|x| x.as_str()).unwrap_or("");
    let owner_hex = field("owner_address").to_ascii_lowercase();
    let initiated = owner_hex == wallet_hex;

    if !success {
        // 실패 트랜잭션은 자산 이동 없이 수수료만 소각 — 개시자면 수수료 행만 (XRP와 동일)
        if initiated && fee.is_some() {
            records.push(TransferRecord {
                from: Some(wallet_b58.into()),
                fee,
                note: "실패 트랜잭션(수수료만)".into(),
                ..base
            });
        }
        return records;
    }

    match contract.contract_type.as_str() {
        // 네이티브 TRX 전송
        "TransferContract" => {
            let to_hex = field("to_address").to_ascii_lowercase();
            let amount = v.get("amount").and_then(|x| x.as_i64()).unwrap_or(0) as f64 / SUN;
            let (direction, fee) = if initiated {
                (Direction::Out, fee)
            } else if to_hex == wallet_hex {
                (Direction::In, None) // 수수료는 보낸 쪽 부담
            } else {
                return records; // 지갑과 무관 (없어야 정상)
            };
            records.push(TransferRecord {
                direction,
                from: Some(hex41_to_base58(&owner_hex)),
                to: Some(hex41_to_base58(&to_hex)),
                amount,
                fee,
                ..base.clone()
            });
        }
        // 컨트랙트 호출 (TRC-20 전송·스왑 등의 껍데기) — 지갑이 개시했으면 TRX 유출·수수료 기재.
        // 토큰 수량은 trc20 엔드포인트가, 컨트랙트가 내보낸 TRX는 내부 트랜잭션이 담당
        "TriggerSmartContract" if initiated => {
            let call_value = v.get("call_value").and_then(|x| x.as_i64()).unwrap_or(0);
            records.push(TransferRecord {
                from: Some(wallet_b58.into()),
                to: Some(hex41_to_base58(field("contract_address"))),
                amount: call_value as f64 / SUN,
                fee,
                note: "컨트랙트 호출".into(),
                ..base.clone()
            });
        }
        // 그 외 유형(TRC-10 전송·스테이킹·투표 등) — 지갑이 개시했으면 수수료만 반영
        other if initiated => {
            records.push(TransferRecord {
                from: Some(wallet_b58.into()),
                fee,
                note: format!("{other}"),
                ..base.clone()
            });
        }
        _ => {}
    }

    // 내부 트랜잭션: 컨트랙트 경유 TRX 이동 (잔고 정확성에 필수 — EVM과 동일).
    // 지갑이 컨트랙트 지갑(수수료 대납 서비스 등)이면 유출이 전부 여기로만 잡힌다
    for itx in &tx.internal_transactions {
        let Some(data) = &itx.data else { continue };
        if data.rejected == Some(true) {
            continue;
        }
        let value_sun = data
            .call_value
            .as_ref()
            .and_then(|m| m.get("_").copied()) // "_"=TRX, 그 외 키는 TRC-10이라 제외
            .unwrap_or(0);
        if value_sun <= 0 {
            continue;
        }
        let from = itx
            .from_address
            .as_deref()
            .unwrap_or("")
            .to_ascii_lowercase();
        let to = itx.to_address.as_deref().unwrap_or("").to_ascii_lowercase();
        let direction = if to == wallet_hex {
            Direction::In
        } else if from == wallet_hex {
            Direction::Out
        } else {
            continue;
        };
        records.push(TransferRecord {
            direction,
            from: Some(hex41_to_base58(&from)),
            to: Some(hex41_to_base58(&to)),
            amount: value_sun as f64 / SUN,
            fee: None, // 수수료는 본 트랜잭션 행에 이미 반영
            note: "내부 트랜잭션".into(),
            ..base.clone()
        });
    }
    records
}

/// TRC-20 전송 → 레코드. 지갑과 무관하거나 전송이 아니면 None
fn trc20_to_record(t: &Trc20Tx, wallet: &str) -> Option<TransferRecord> {
    if t.transfer_type != "Transfer" {
        return None;
    }
    let direction = if t.to == wallet {
        Direction::In
    } else if t.from == wallet {
        Direction::Out
    } else {
        return None;
    };
    let amount = t.value.parse::<f64>().ok()? / 10f64.powi(t.token_info.decimals as i32);
    Some(TransferRecord {
        time: DateTime::from_timestamp_millis(t.block_timestamp)?,
        direction,
        from: Some(t.from.clone()),
        to: Some(t.to.clone()),
        asset: t.token_info.symbol.clone(),
        amount,
        fee: None, // 수수료는 같은 해시의 컨트랙트 호출 행에 기재
        hash: t.transaction_id.clone(),
        chain: "tron".into(),
        note: format!("TRC-20({})", t.token_info.address),
        balance: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // TRON 공식 문서의 변환 예시 + 소각(블랙홀) 주소
    #[test]
    fn address_conversion_roundtrip() {
        assert_eq!(
            hex41_to_base58("418840e6c55b9ada326d211d818c34a994aeced808"),
            "TNPeeaaFB7K9cmo4uQpcU32zGK8G1NYqeL"
        );
        assert_eq!(
            hex41_to_base58("410000000000000000000000000000000000000000"),
            "T9yD14Nj9j7xAB4dbGeiX9h8unkKHxuWwb"
        );
        assert_eq!(
            base58_to_hex41("TNPeeaaFB7K9cmo4uQpcU32zGK8G1NYqeL").as_deref(),
            Some("418840e6c55b9ada326d211d818c34a994aeced808")
        );
        assert_eq!(base58_to_hex41("TNPeeaaFB7K9cmo4uQpcU32zGK8G1NYqeM"), None); // 체크섬 오류
        assert_eq!(base58_to_hex41("hello"), None);
    }

    const W_B58: &str = "TNPeeaaFB7K9cmo4uQpcU32zGK8G1NYqeL";
    const W_HEX: &str = "418840e6c55b9ada326d211d818c34a994aeced808";
    const OTHER_HEX: &str = "41175a3b7c8e0c92a9148b45530ba9a33acc16d290";

    fn native_tx(json: serde_json::Value) -> TronTx {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn native_transfer_in_and_out() {
        let tx = native_tx(serde_json::json!({
            "txID": "h1",
            "block_timestamp": 1_595_918_037_000i64,
            "ret": [{"contractRet": "SUCCESS", "fee": 1_100_000}],
            "raw_data": {"contract": [{
                "type": "TransferContract",
                "parameter": {"value": {
                    "amount": 5_000_000,
                    "owner_address": OTHER_HEX,
                    "to_address": W_HEX
                }}
            }]}
        }));
        let r = tx_to_records(&tx, W_HEX, W_B58);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].direction, Direction::In);
        assert_eq!(r[0].amount, 5.0);
        assert_eq!(r[0].fee, None); // 입금 행에는 수수료 없음
        assert_eq!(r[0].to.as_deref(), Some(W_B58));

        // 반대 방향 — 지갑이 개시: 수수료 기재
        let tx = native_tx(serde_json::json!({
            "txID": "h2",
            "block_timestamp": 1_595_918_037_000i64,
            "ret": [{"contractRet": "SUCCESS", "fee": 1_100_000}],
            "raw_data": {"contract": [{
                "type": "TransferContract",
                "parameter": {"value": {
                    "amount": 5_000_000,
                    "owner_address": W_HEX,
                    "to_address": OTHER_HEX
                }}
            }]}
        }));
        let r = tx_to_records(&tx, W_HEX, W_B58);
        assert_eq!(r[0].direction, Direction::Out);
        assert_eq!(r[0].fee, Some(1.1));
    }

    #[test]
    fn contract_call_with_internal_transfer() {
        // 지갑이 개시한 스왑: 본 행(수수료) + 컨트랙트가 지갑으로 TRX를 보낸 내부 행
        let tx = native_tx(serde_json::json!({
            "txID": "h3",
            "block_timestamp": 1_595_918_037_000i64,
            "ret": [{"contractRet": "SUCCESS", "fee": 2_000_000}],
            "raw_data": {"contract": [{
                "type": "TriggerSmartContract",
                "parameter": {"value": {
                    "owner_address": W_HEX,
                    "contract_address": OTHER_HEX,
                    "call_value": 1_000_000
                }}
            }]},
            "internal_transactions": [
                {"from_address": OTHER_HEX, "to_address": W_HEX,
                 "data": {"note": "call", "rejected": false, "call_value": {"_": 7_000_000}}},
                {"from_address": OTHER_HEX, "to_address": W_HEX,
                 "data": {"note": "call", "rejected": false, "call_value": {"1002927": 3_000_000}}},
                {"from_address": OTHER_HEX, "to_address": W_HEX,
                 "data": {"note": "call", "rejected": true, "call_value": {"_": 9_000_000}}},
                {"from_address": OTHER_HEX, "to_address": W_HEX,
                 "data": {"note": "call", "rejected": false}}
            ]
        }));
        let r = tx_to_records(&tx, W_HEX, W_B58);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].note, "컨트랙트 호출");
        assert_eq!(r[0].amount, 1.0); // call_value
        assert_eq!(r[0].fee, Some(2.0));
        // TRC-10 내부 이동·거부된 내부 이동은 제외되고 TRX 7 입금만
        assert_eq!(r[1].direction, Direction::In);
        assert_eq!(r[1].amount, 7.0);
        assert_eq!(r[1].note, "내부 트랜잭션");
    }

    #[test]
    fn failed_tx_keeps_fee_only() {
        let tx = native_tx(serde_json::json!({
            "txID": "h4",
            "block_timestamp": 1_595_918_037_000i64,
            "ret": [{"contractRet": "REVERT", "fee": 500_000}],
            "raw_data": {"contract": [{
                "type": "TransferContract",
                "parameter": {"value": {
                    "amount": 5_000_000,
                    "owner_address": W_HEX,
                    "to_address": OTHER_HEX
                }}
            }]}
        }));
        let r = tx_to_records(&tx, W_HEX, W_B58);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].amount, 0.0);
        assert_eq!(r[0].fee, Some(0.5));
        assert!(r[0].note.contains("실패"));

        // 남이 개시한 실패 트랜잭션은 기록 없음
        let r = tx_to_records(&tx, OTHER_HEX, "T남의지갑");
        assert!(r.iter().all(|x| x.hash != "h4") || r.is_empty());
    }

    #[test]
    fn trc20_transfer_scales_decimals() {
        let t: Trc20Tx = serde_json::from_value(serde_json::json!({
            "transaction_id": "h5",
            "token_info": {"symbol": "USDT", "address": "TR7NHqjeKQxGTCi8q8ZY4pL8otSzgjLj6t",
                           "decimals": 6, "name": "Tether USD"},
            "block_timestamp": 1_783_505_565_000i64,
            "from": W_B58,
            "to": "TKGunnyAt3p1iJfMVCuKurDrSyVGcYk1KM",
            "type": "Transfer",
            "value": "2011000"
        }))
        .unwrap();
        let r = trc20_to_record(&t, W_B58).unwrap();
        assert_eq!(r.direction, Direction::Out);
        assert_eq!(r.amount, 2.011);
        assert_eq!(r.asset, "USDT");
        assert_eq!(r.note, "TRC-20(TR7NHqjeKQxGTCi8q8ZY4pL8otSzgjLj6t)");
        assert_eq!(r.fee, None);

        // 지갑과 무관한 전송은 None
        assert!(trc20_to_record(&t, "T딴지갑").is_none());
    }

    // 실제 메인넷 응답 재생 — 출처와 수집 시점은 fixtures/README.md.
    // SunSwap V2 라우터로 USDT를 TRX로 스왑: 받은 TRX는 내부 트랜잭션으로만 들어온다
    #[test]
    fn fixture_swap_usdt_to_trx_with_internal_payout() {
        const WALLET: &str = "TNk5j6cD8BnnCXtjkgpzk6DBeVk2byasaN";
        const ROUTER: &str = "TKzxdSv2FZKQrEqkKVgp5DcwEXBEKMg2Ax";
        const PAIR: &str = "TFGDbUyP8xez44C76fin3bn3Ss6jugoUwJ";
        const HASH: &str = "5dc7ad1e322853d2d5e481f160908c7039257137a9463c04b83ebb928806b752";
        let close = |a: f64, b: f64| (a - b).abs() < 1e-9; // 1 sun = 1e-6

        // fetch_window와 같은 순서: 내림차순 응답을 뒤집어 병합
        let mut txs = serde_json::from_str::<Page<TronTx>>(include_str!(
            "../fixtures/tron/swap_usdt_trx.transactions.json"
        ))
        .unwrap()
        .data;
        txs.reverse();
        let mut tokens = serde_json::from_str::<Page<Trc20Tx>>(include_str!(
            "../fixtures/tron/swap_usdt_trx.trc20.json"
        ))
        .unwrap()
        .data;
        tokens.reverse();
        let mut r = merge_records(&txs, &tokens, &base58_to_hex41(WALLET).unwrap(), WALLET);
        crate::record::annotate_swaps(&mut r);

        assert_eq!(r.len(), 3);
        for x in &r {
            assert_eq!(x.hash, HASH);
            assert_eq!(x.time.timestamp_millis(), 1_791_504_462_000);
            assert_eq!(x.chain, "tron");
        }

        // 컨트랙트 호출 행: TRX 유출 없이 수수료(net_fee 0.54 + energy_fee 19.0865)만
        assert_eq!(r[0].direction, Direction::Out);
        assert_eq!(r[0].asset, "TRX");
        assert_eq!(r[0].amount, 0.0);
        assert!(close(r[0].fee.unwrap(), 19.6265));
        assert_eq!(r[0].from.as_deref(), Some(WALLET));
        assert_eq!(r[0].to.as_deref(), Some(ROUTER));
        assert_eq!(r[0].note, "스왑(USDT→TRX), 컨트랙트 호출");

        // 내부 트랜잭션 9건 중 지갑이 받는 1건만 — 페어→라우터의 같은 금액 이동은 제외
        assert_eq!(r[1].direction, Direction::In);
        assert_eq!(r[1].asset, "TRX");
        assert!(close(r[1].amount, 248.384745));
        assert_eq!(r[1].fee, None);
        assert_eq!(r[1].from.as_deref(), Some(ROUTER));
        assert_eq!(r[1].to.as_deref(), Some(WALLET));
        assert_eq!(r[1].note, "스왑(USDT→TRX), 내부 트랜잭션");

        assert_eq!(r[2].direction, Direction::Out);
        assert_eq!(r[2].asset, "USDT");
        assert!(close(r[2].amount, 83.036565));
        assert_eq!(r[2].fee, None);
        assert_eq!(r[2].from.as_deref(), Some(WALLET));
        assert_eq!(r[2].to.as_deref(), Some(PAIR));
        assert_eq!(
            r[2].note,
            "스왑(USDT→TRX), TRC-20(TR7NHqjeKQxGTCi8q8ZY4pL8otSzgjLj6t)"
        );
    }
}
