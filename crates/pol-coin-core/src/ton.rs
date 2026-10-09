//! TON(텔레그램 The Open Network) 어댑터 — toncenter v3 공개 인덱서 API
//! (키 없이 동작 — 약 1건/초 제한, `TONCENTER_API_KEY`로 상향 가능)
//!
//! 주소 처리(EQ…/UQ…/raw 상호 변환·검증)는 ston-fi tonlib-rs의 순수 Rust 크레이트
//! `tonlib-core`(TonAddress)를 사용한다. 전체 tonlib-client는 C++ tonlibjson 네이티브
//! 빌드가 필요해 크로스 플랫폼 규칙에 맞지 않고, 계정 이력 인덱스는 어차피 toncenter가 담당.
//!
//! TON의 트랜잭션은 계정별 메시지 처리 단위: in_msg(수신)·out_msgs(발신)의 value(나노톤)를
//! 기록한다. **total_fees는 그 트랜잭션의 계정이 부담하므로 입금 트랜잭션에도 소액 수수료가
//! 기재된다**(EVM·BTC와 다른 점 — 잔고 정확성을 위함). 발신 메시지의 fwd_fee도 Fee에
//! 합산한다(total_fees 미포함분). aborted 트랜잭션도 입금액은 유효해 그대로 기록한다
//! (미초기화 지갑 첫 송금이 aborted로 표기되는 것이 대표 사례). 트랜잭션 없이 차감되는
//! 스토리지 임대료는 기록할 수 없어 잔고가 미세하게 어긋날 수 있다.
//! Jetton(토큰, USDT 포함)은 별도 엔드포인트로 조회하고 심볼·정밀도는 마스터 메타데이터를
//! 조회(런타임 캐시)하되, USDT처럼 메타데이터가 오프체인 URI인 토큰은 내장 매핑으로 보완.

use std::collections::HashMap;

use base64::Engine;
use chrono::DateTime;
use serde::Deserialize;
use tonlib_core::TonAddress;

use crate::provider::{ChainAdapter, Error};
use crate::record::{Direction, TransferRecord};

const API_BASE: &str = "https://toncenter.com/api/v3";
/// 페이지(100건)를 무한정 따라가지 않기 위한 상한 — 엔드포인트당 최대 1000건
const MAX_PAGES: usize = 10;
const NANOTON: f64 = 1e9;
/// 메타데이터가 오프체인 URI라 심볼이 비는 주요 jetton (마스터 raw 주소 → 심볼)
/// USDT 마스터는 toncenter 실조회로 확인(tether.to 메타데이터 URI)
const KNOWN_JETTONS: [(&str, &str); 1] = [(
    "0:b113a994b5024a16719f69139328eb759596c38a25f59028b146fecdc3621dfe",
    "USDT",
)];

pub struct TonAdapter {
    client: reqwest::Client,
    /// 선택 — 없으면 공개(저속) 쿼터로 동작
    api_key: Option<String>,
}

impl TonAdapter {
    pub fn new() -> Result<Self, Error> {
        Ok(Self {
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()?,
            api_key: std::env::var("TONCENTER_API_KEY")
                .ok()
                .filter(|k| !k.is_empty()),
        })
    }

    /// 429(요청 과다)면 잠시 대기 후 1회 재시도
    async fn get_json<T: serde::de::DeserializeOwned>(&self, url: &str) -> Result<T, Error> {
        let req = |u: &str| {
            let mut r = self.client.get(u);
            if let Some(k) = &self.api_key {
                r = r.header("X-Api-Key", k);
            }
            r
        };
        // 공개 쿼터는 타임아웃·429가 잦아 일시 오류면 잠시 대기 후 1회 재시도
        let resp = match req(url).send().await {
            Ok(r) if r.status() != reqwest::StatusCode::TOO_MANY_REQUESTS => r,
            _ => {
                tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                req(url).send().await?
            }
        };
        Ok(resp
            .error_for_status()
            .map_err(|e| format!("toncenter 조회 실패(주소 형식 확인): {e}"))?
            .json()
            .await?)
    }

    /// offset 페이지네이션으로 최대 MAX_PAGES까지 수집. 반환값은 (수집물, 상한 도달 여부)
    async fn paginate<T: serde::de::DeserializeOwned>(
        &self,
        base_url: &str,
        extract: impl Fn(serde_json::Value) -> Option<Vec<T>>,
        what: &str,
    ) -> Result<Vec<T>, Error> {
        let mut items: Vec<T> = Vec::new();
        for page_idx in 0..MAX_PAGES {
            if page_idx > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
            }
            let url = format!("{base_url}&limit=100&offset={}", page_idx * 100);
            let page: serde_json::Value = self.get_json(&url).await?;
            let batch = extract(page).ok_or("toncenter 응답 형식이 예상과 다릅니다")?;
            let batch_len = batch.len();
            items.extend(batch);
            if batch_len < 100 {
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

    /// [from_ts, to_ts] 창(초 단위)의 내역 조회 (None이면 전체)
    async fn fetch_window(
        &self,
        wallet: &str,
        from_ts: Option<i64>,
        to_ts: Option<i64>,
    ) -> Result<Vec<TransferRecord>, Error> {
        let addr = TonAddress::from_str(wallet).map_err(|e| format!("TON 주소 형식 오류: {e}"))?;
        let wallet_raw = addr.to_hex().to_ascii_lowercase();
        let window = |url: String| {
            let mut u = url;
            if let Some(t) = from_ts {
                u.push_str(&format!("&start_utime={t}"));
            }
            if let Some(t) = to_ts {
                u.push_str(&format!("&end_utime={t}"));
            }
            u
        };

        // 네이티브 TON: 계정 트랜잭션의 in/out 메시지.
        // 최신부터 내림차순으로 받아(상한 초과 시 과거가 잘리도록 — 비트코인·EVM과 동일한 방향) 뒤집는다
        let mut txs: Vec<TonTx> = self
            .paginate(
                &window(format!(
                    "{API_BASE}/transactions?account={wallet}&sort=desc"
                )),
                |v| {
                    serde_json::from_value::<TxResp>(v)
                        .ok()
                        .map(|r| r.transactions)
                },
                "트랜잭션",
            )
            .await?;
        txs.reverse();

        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;

        // Jetton 전송 (마찬가지로 최신부터 받아 뒤집는다)
        let mut transfers: Vec<JettonTransfer> = self
            .paginate(
                &window(format!(
                    "{API_BASE}/jetton/transfers?owner_address={wallet}&sort=desc"
                )),
                |v| {
                    serde_json::from_value::<JettonResp>(v)
                        .ok()
                        .map(|r| r.jetton_transfers)
                },
                "Jetton 전송",
            )
            .await?;
        transfers.reverse();

        // 마스터별 심볼·정밀도 조회 (실패해도 축약 표기로 진행)
        let mut meta: HashMap<String, (String, u32)> = HashMap::new();
        for t in &transfers {
            let master = t.jetton_master.to_ascii_lowercase();
            if !meta.contains_key(&master) {
                tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
                let m = self.fetch_jetton_meta(&master).await;
                meta.insert(master, m);
            }
        }
        Ok(merge_records(&txs, &transfers, &wallet_raw, wallet, &meta))
    }

    /// jetton 마스터 → (심볼, 정밀도). 조회 실패·미기재면 (축약 주소, 9)
    async fn fetch_jetton_meta(&self, master_raw: &str) -> (String, u32) {
        let url = format!("{API_BASE}/jetton/masters?address={master_raw}");
        let resp = self.get_json::<MastersResp>(&url).await.ok();
        jetton_meta(master_raw, resp.as_ref())
    }
}

impl ChainAdapter for TonAdapter {
    async fn fetch_transfers(&self, wallet: &str) -> Result<Vec<TransferRecord>, Error> {
        self.fetch_window(wallet, None, None).await
    }

    // toncenter는 초 단위 utime 창을 지원 — 창 [from_ts, to_ts)를 서버에서 자른다.
    // start_utime=0은 전체 이력 스캔이 느려 타임아웃하므로 0이면 파라미터를 생략(의미 동일)
    async fn fetch_transfers_between(
        &self,
        wallet: &str,
        from_ts: i64,
        to_ts: i64,
    ) -> Result<Vec<TransferRecord>, Error> {
        self.fetch_window(wallet, (from_ts > 0).then_some(from_ts), Some(to_ts - 1))
            .await
    }

    /// 온체인 현재 잔고: TON + 보유 jetton (잔고 역산의 닻). 과다 호출 방지 상한 10종
    async fn fetch_current_balances(
        &self,
        wallet: &str,
    ) -> Result<std::collections::HashMap<String, f64>, Error> {
        let mut out = std::collections::HashMap::new();
        let st: serde_json::Value = self
            .get_json(&format!(
                "{API_BASE}/accountStates?address={wallet}&include_boc=false"
            ))
            .await?;
        let Some(acc) = st.get("accounts").and_then(|a| a.get(0)) else {
            return Ok(out);
        };
        let nano = acc.get("balance").map(json_num).unwrap_or(0.0);
        out.insert("TON".into(), nano / NANOTON);

        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
        let jw: serde_json::Value = self
            .get_json(&format!(
                "{API_BASE}/jetton/wallets?owner_address={wallet}&limit=50"
            ))
            .await?;
        let wallets = jw
            .get("jetton_wallets")
            .and_then(|w| w.as_array())
            .cloned()
            .unwrap_or_default();
        for w in wallets.iter().take(10) {
            let (Some(master), Some(raw)) = (
                w.get("jetton").and_then(|j| j.as_str()),
                w.get("balance").map(json_num),
            ) else {
                continue;
            };
            tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
            let (symbol, decimals) = self.fetch_jetton_meta(&master.to_ascii_lowercase()).await;
            out.insert(symbol, raw / 10f64.powi(decimals as i32));
        }
        Ok(out)
    }
}

// ── 변환 도우미 ───────────────────────────────────────────────────────────

/// raw(`0:hex`) → 사용자 친화(EQ… bounceable). 형식이 아니면 원문 그대로
fn raw_to_friendly(raw: &str) -> String {
    TonAddress::from_str(raw)
        .map(|a| a.to_base64_url())
        .unwrap_or_else(|_| raw.to_string())
}

/// base64 트랜잭션 해시 → 소문자 hex (탐색기 URL 형식). 디코딩 실패면 원문 그대로
fn hash_hex(b64: &str) -> String {
    base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map(|b| alloy_primitives::hex::encode(b))
        .unwrap_or_else(|_| b64.to_string())
}

/// 문자열("123")·숫자 어느 쪽으로 와도 수치로 (toncenter는 큰 수를 문자열로 준다)
fn json_num(v: &serde_json::Value) -> f64 {
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        .unwrap_or(0.0)
}

// ── 응답 형식 (toncenter v3 실측) ─────────────────────────────────────────

#[derive(Deserialize)]
struct TxResp {
    transactions: Vec<TonTx>,
}

#[derive(Deserialize)]
struct TonTx {
    /// base64
    hash: String,
    /// 유닉스 초
    now: i64,
    /// 나노톤 문자열 — 이 트랜잭션의 계정(=조회 지갑)이 부담
    total_fees: serde_json::Value,
    in_msg: Option<Msg>,
    #[serde(default)]
    out_msgs: Vec<Msg>,
}

#[derive(Deserialize)]
struct Msg {
    /// 외부 메시지(지갑 서명 트리거)는 source가 없다
    source: Option<String>,
    destination: Option<String>,
    /// 나노톤 문자열
    value: Option<serde_json::Value>,
    /// 메시지 전달 수수료(나노톤) — total_fees에 포함되지 않아 별도 차감 필요
    fwd_fee: Option<serde_json::Value>,
    /// 수신 실패로 반환된 금액이면 true
    bounced: Option<bool>,
}

#[derive(Deserialize)]
struct JettonResp {
    jetton_transfers: Vec<JettonTransfer>,
}

#[derive(Deserialize)]
struct JettonTransfer {
    /// base64
    transaction_hash: String,
    /// 유닉스 초
    transaction_now: i64,
    transaction_aborted: bool,
    /// 소유자 주소, raw(`0:HEX`)
    source: Option<String>,
    destination: Option<String>,
    /// 10^decimals 단위 정수 문자열
    amount: serde_json::Value,
    jetton_master: String,
}

#[derive(Deserialize)]
struct MastersResp {
    jetton_masters: Vec<JettonMaster>,
}

#[derive(Deserialize)]
struct JettonMaster {
    jetton_content: Option<serde_json::Value>,
}

// ── 레코드 변환 ───────────────────────────────────────────────────────────

/// 마스터 조회 응답 → (심볼, 정밀도). 응답이 없거나 미기재면 (내장 매핑 또는 축약 주소, 9)
fn jetton_meta(master_raw: &str, resp: Option<&MastersResp>) -> (String, u32) {
    let fallback_symbol = KNOWN_JETTONS
        .iter()
        .find(|(a, _)| *a == master_raw)
        .map(|(_, s)| s.to_string())
        .unwrap_or_else(|| {
            let eq = raw_to_friendly(master_raw);
            format!("{}…", eq.get(..8).unwrap_or(&eq))
        });
    let content = resp
        .and_then(|r| r.jetton_masters.first())
        .and_then(|m| m.jetton_content.as_ref());
    let symbol = content
        .and_then(|c| c.get("symbol").and_then(|s| s.as_str()).map(String::from))
        .unwrap_or(fallback_symbol);
    let decimals = content
        .and_then(|c| c.get("decimals"))
        .and_then(|d| {
            d.as_str()
                .and_then(|s| s.parse().ok())
                .or(d.as_u64().map(|n| n as u32))
        })
        .unwrap_or(9); // jetton 표준 기본값
    (symbol, decimals)
}

/// 두 엔드포인트의 수집물(각각 시간 오름차순) → 시간 오름차순 병합 레코드
fn merge_records(
    txs: &[TonTx],
    transfers: &[JettonTransfer],
    wallet_raw: &str,
    wallet_display: &str,
    meta: &HashMap<String, (String, u32)>,
) -> Vec<TransferRecord> {
    // 같은 시각이면 수수료(네이티브) 행이 토큰 행보다 앞에 오도록 먼저 쌓는다
    let mut records: Vec<TransferRecord> = txs
        .iter()
        .flat_map(|tx| tx_to_records(tx, wallet_raw, wallet_display))
        .collect();
    records.extend(
        transfers
            .iter()
            .filter_map(|t| jetton_to_record(t, wallet_raw, meta)),
    );
    records.sort_by_key(|r| r.time); // 안정 정렬 — 같은 시각이면 위 적재 순서 유지
    records
}

/// 계정 트랜잭션 하나 → 레코드들. 수수료는 첫 행에만 붙인다(이중 차감 방지)
fn tx_to_records(tx: &TonTx, wallet_raw: &str, wallet_display: &str) -> Vec<TransferRecord> {
    let Some(time) = DateTime::from_timestamp(tx.now, 0) else {
        return Vec::new();
    };
    let base = TransferRecord {
        time,
        direction: Direction::Out,
        from: None,
        to: None,
        asset: "TON".into(),
        amount: 0.0,
        fee: None,
        hash: hash_hex(&tx.hash),
        chain: "ton".into(),
        note: String::new(),
        balance: None,
    };
    // 수수료 = total_fees + 발신 메시지 전달료(fwd_fee).
    // 실검증(2026-07): 입금 − 출금 − total_fees − fwd_fee 합계가 온체인 잔고와 정확히 일치.
    // aborted 트랜잭션도 입금액(credit)은 유효하므로 특별취급하지 않는다 —
    // 미초기화 지갑으로의 첫 송금이 compute 스킵으로 aborted 표기되는 것이 대표 사례
    let fee_nano = json_num(&tx.total_fees)
        + tx.out_msgs
            .iter()
            .map(|m| json_num(m.fwd_fee.as_ref().unwrap_or(&serde_json::Value::Null)))
            .sum::<f64>();
    let fee = (fee_nano > 0.0).then_some(fee_nano / NANOTON);
    let mut records: Vec<TransferRecord> = Vec::new();

    // 발신 메시지 (지갑이 보낸 TON)
    for m in &tx.out_msgs {
        let value = json_num(m.value.as_ref().unwrap_or(&serde_json::Value::Null));
        if value <= 0.0 {
            continue;
        }
        records.push(TransferRecord {
            direction: Direction::Out,
            from: Some(wallet_display.into()),
            to: m.destination.as_deref().map(raw_to_friendly),
            amount: value / NANOTON,
            ..base.clone()
        });
    }
    // 수신 메시지 (외부 서명 메시지는 source 없음 → 제외)
    if let Some(m) = &tx.in_msg {
        let value = json_num(m.value.as_ref().unwrap_or(&serde_json::Value::Null));
        if value > 0.0 && m.source.is_some() {
            records.push(TransferRecord {
                direction: Direction::In,
                from: m.source.as_deref().map(raw_to_friendly),
                to: Some(wallet_display.into()),
                amount: value / NANOTON,
                note: if m.bounced == Some(true) {
                    "바운스 반환".into()
                } else {
                    String::new()
                },
                ..base.clone()
            });
        }
    }

    // 수수료는 이 트랜잭션의 계정(=지갑)이 부담 — 입금뿐인 트랜잭션에도 소액이 기재된다
    match records.first_mut() {
        Some(first) => first.fee = fee,
        // 자산 이동 없는 트랜잭션(지갑 배포 등)은 수수료 행만
        None if fee.is_some() => records.push(TransferRecord {
            from: Some(wallet_display.into()),
            fee,
            note: "수수료만".into(),
            ..base
        }),
        None => {}
    }
    let _ = wallet_raw; // 네이티브 판정은 계정 단위 조회라 주소 비교 불필요
    records
}

/// Jetton 전송 → 레코드. 지갑과 무관하거나 실패면 None
fn jetton_to_record(
    t: &JettonTransfer,
    wallet_raw: &str,
    meta: &HashMap<String, (String, u32)>,
) -> Option<TransferRecord> {
    if t.transaction_aborted {
        return None;
    }
    let source = t.source.as_deref().unwrap_or("").to_ascii_lowercase();
    let destination = t.destination.as_deref().unwrap_or("").to_ascii_lowercase();
    let direction = if destination == wallet_raw {
        Direction::In
    } else if source == wallet_raw {
        Direction::Out
    } else {
        return None;
    };
    let master = t.jetton_master.to_ascii_lowercase();
    let (symbol, decimals) = meta
        .get(&master)
        .cloned()
        .unwrap_or_else(|| (raw_to_friendly(&master), 9));
    Some(TransferRecord {
        time: DateTime::from_timestamp(t.transaction_now, 0)?,
        direction,
        from: t.source.as_deref().map(raw_to_friendly),
        to: t.destination.as_deref().map(raw_to_friendly),
        asset: symbol,
        amount: json_num(&t.amount) / 10f64.powi(decimals as i32),
        fee: None, // 수수료·가스용 TON 이동은 네이티브 행이 담당
        hash: hash_hex(&t.transaction_hash),
        chain: "ton".into(),
        note: format!("Jetton({})", raw_to_friendly(&master)),
        balance: None,
    })
}

// TonAddress::from_str를 쓰기 위한 재수출 (FromStr는 use 필요)
use std::str::FromStr;

#[cfg(test)]
mod tests {
    use super::*;

    const W_EQ: &str = "EQAYqo4u7VF0fa4DPAebk4g9lBytj2VFny7pzXR0trjtXQaO";
    const W_RAW: &str = "0:18aa8e2eed51747dae033c079b93883d941cad8f65459f2ee9cd7474b6b8ed5d";
    const OTHER_RAW: &str = "0:88DAC67CCEADB9CAE6FAAC7118F05C0FA95DF36C2A92E686AC39D96310D0A387";

    // toncenter /api/v2/detectAddress 실조회로 확인한 상호 변환 벡터
    #[test]
    fn address_conversion() {
        assert_eq!(
            TonAddress::from_str(W_EQ)
                .unwrap()
                .to_hex()
                .to_ascii_lowercase(),
            W_RAW
        );
        assert_eq!(raw_to_friendly(W_RAW), W_EQ);
        // 비바운서블(UQ…) 입력도 같은 raw로
        assert_eq!(
            TonAddress::from_str("UQAYqo4u7VF0fa4DPAebk4g9lBytj2VFny7pzXR0trjtXVtL")
                .unwrap()
                .to_hex()
                .to_ascii_lowercase(),
            W_RAW
        );
        assert!(TonAddress::from_str("hello").is_err());
    }

    #[test]
    fn hash_and_numbers() {
        // base64 → hex (실측 해시)
        assert_eq!(
            hash_hex("NdloCuZCbBdQ1WIKdfQ1skVXMB82wqE6kPUTk6VJs7U="),
            "35d9680ae6426c1750d5620a75f435b24557301f36c2a13a90f51393a549b3b5"
        );
        assert_eq!(json_num(&serde_json::json!("664378")), 664378.0);
        assert_eq!(json_num(&serde_json::json!(42)), 42.0);
        assert_eq!(json_num(&serde_json::Value::Null), 0.0);
    }

    fn tx(json: serde_json::Value) -> TonTx {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn incoming_transfer_carries_receiver_fee() {
        let t = tx(serde_json::json!({
            "hash": "aGFzaDE=",
            "now": 1_784_309_151i64,
            "total_fees": "664378",
            "description": {"aborted": false},
            "in_msg": {"source": OTHER_RAW, "destination": W_RAW, "value": "280000000", "bounced": false},
            "out_msgs": []
        }));
        let r = tx_to_records(&t, W_RAW, W_EQ);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].direction, Direction::In);
        assert_eq!(r[0].amount, 0.28);
        // TON은 수신 트랜잭션의 수수료도 수신 계정이 부담 → 입금 행에 기재
        assert_eq!(r[0].fee, Some(0.000664378));
        assert_eq!(r[0].to.as_deref(), Some(W_EQ));
    }

    #[test]
    fn outgoing_transfer_from_external_trigger() {
        // 지갑 발신: in_msg는 외부 서명 메시지(source 없음) → 입금 행 없이 출금+수수료만
        let t = tx(serde_json::json!({
            "hash": "aGFzaDI=",
            "now": 1_784_309_151i64,
            "total_fees": "3308000",
            "description": {"aborted": false},
            "in_msg": {"source": null, "destination": W_RAW, "value": null},
            "out_msgs": [{"source": W_RAW, "destination": OTHER_RAW, "value": "1000000000",
                          "fwd_fee": "666672", "bounce": true}]
        }));
        let r = tx_to_records(&t, W_RAW, W_EQ);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].direction, Direction::Out);
        assert_eq!(r[0].amount, 1.0);
        // Fee = total_fees + 발신 메시지 fwd_fee (실측 잔고 일치 공식)
        assert_eq!(r[0].fee, Some(0.003974672));
        assert_eq!(r[0].from.as_deref(), Some(W_EQ));
    }

    #[test]
    fn aborted_funding_still_credits() {
        // 미초기화 지갑 첫 송금: aborted=true지만 입금액은 유효 (실측 — 잔고 일치의 핵심)
        let t = tx(serde_json::json!({
            "hash": "aGFzaDM=",
            "now": 1_649_860_268i64,
            "total_fees": "0",
            "description": {"aborted": true},
            "in_msg": {"source": OTHER_RAW, "destination": W_RAW, "value": "180000000", "bounced": false},
            "out_msgs": []
        }));
        let r = tx_to_records(&t, W_RAW, W_EQ);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].direction, Direction::In);
        assert_eq!(r[0].amount, 0.18);
        assert_eq!(r[0].fee, None);
    }

    #[test]
    fn bounced_return_is_noted() {
        let t = tx(serde_json::json!({
            "hash": "aGFzaDQ=",
            "now": 1_784_309_151i64,
            "total_fees": "0",
            "description": {"aborted": false},
            "in_msg": {"source": OTHER_RAW, "destination": W_RAW, "value": "990000000", "bounced": true},
            "out_msgs": []
        }));
        let r = tx_to_records(&t, W_RAW, W_EQ);
        assert_eq!(r[0].note, "바운스 반환");
        assert_eq!(r[0].fee, None); // 수수료 0이면 빈 칸
    }

    #[test]
    fn jetton_transfer_scales_decimals() {
        let usdt_master = "0:B113A994B5024A16719F69139328EB759596C38A25F59028B146FECDC3621DFE";
        let t: JettonTransfer = serde_json::from_value(serde_json::json!({
            "transaction_hash": "aGFzaDU=",
            "transaction_now": 1_784_309_138i64,
            "transaction_aborted": false,
            "source": OTHER_RAW,
            "destination": W_RAW,
            "amount": "77643",
            "jetton_master": usdt_master
        }))
        .unwrap();
        let meta = HashMap::from([(usdt_master.to_ascii_lowercase(), ("USDT".to_string(), 6u32))]);
        let r = jetton_to_record(&t, W_RAW, &meta).unwrap();
        assert_eq!(r.direction, Direction::In);
        assert_eq!(r.asset, "USDT");
        assert_eq!(r.amount, 0.077643);
        assert!(r.note.starts_with("Jetton(EQ"));

        // 실패 전송·무관한 지갑은 None
        let mut aborted = serde_json::from_value::<JettonTransfer>(serde_json::json!({
            "transaction_hash": "aGFzaDU=", "transaction_now": 1i64, "transaction_aborted": true,
            "source": OTHER_RAW, "destination": W_RAW, "amount": "1", "jetton_master": usdt_master
        }))
        .unwrap();
        assert!(jetton_to_record(&aborted, W_RAW, &meta).is_none());
        aborted.transaction_aborted = false;
        assert!(jetton_to_record(&aborted, "0:없는지갑", &meta).is_none());
    }

    // 실제 메인넷 응답 재생 — 출처와 수집 시점은 fixtures/README.md.
    // 200초 창: TON 입금 2건 → USDT 출금(가스 0.05 TON 발신) → 잔여 가스 환급
    #[test]
    fn fixture_jetton_usdt_out_with_gas_refund() {
        const WALLET: &str = "EQDhTGlAMcMbTPeb7C-eUuK9-UWXGD7rL6Ipf2XYi0UF3EQ9";
        const USDT_MASTER: &str =
            "0:b113a994b5024a16719f69139328eb759596c38a25f59028b146fecdc3621dfe";
        const RECIPIENT: &str = "EQDJlZqZfh1OQ4PY2ze4bSEBznjc8fGzkE2YiP5XLvDv1M6u";
        let close = |a: f64, b: f64| (a - b).abs() < 1e-10; // 1 nanoton = 1e-9

        // fetch_window와 같은 순서: 내림차순 응답을 뒤집어 병합
        let mut txs = serde_json::from_str::<TxResp>(include_str!(
            "../fixtures/ton/jetton_usdt_out.transactions.json"
        ))
        .unwrap()
        .transactions;
        txs.reverse();
        let mut transfers = serde_json::from_str::<JettonResp>(include_str!(
            "../fixtures/ton/jetton_usdt_out.jetton_transfers.json"
        ))
        .unwrap()
        .jetton_transfers;
        transfers.reverse();
        // USDT 마스터 메타데이터는 오프체인 URI라 심볼이 없다 → 내장 매핑, 정밀도는 응답값
        let masters: MastersResp = serde_json::from_str(include_str!(
            "../fixtures/ton/jetton_usdt_out.jetton_master.json"
        ))
        .unwrap();
        let usdt = jetton_meta(USDT_MASTER, Some(&masters));
        assert_eq!(usdt, ("USDT".to_string(), 6));
        let meta = HashMap::from([(USDT_MASTER.to_string(), usdt)]);

        let wallet_raw = TonAddress::from_str(WALLET)
            .unwrap()
            .to_hex()
            .to_ascii_lowercase();
        let mut r = merge_records(&txs, &transfers, &wallet_raw, WALLET, &meta);
        crate::record::annotate_swaps(&mut r);

        // (방향, 자산, 수량, 수수료, 상대방, 해시, 시각)
        let expected = [
            (
                Direction::In,
                "TON",
                0.016367243,
                Some(0.001451019),
                RECIPIENT,
                "221a44f245563e7843fe3fded609082ed466eb888d203f2da4017f31950d7c8a",
                1_791_499_925,
            ),
            (
                Direction::In,
                "TON",
                0.00001,
                Some(0.000006668),
                "EQBg9LXjcLBwkCJbTV9e8-HiiT7CMEPQjXMTxnzglP6_hMSP",
                "71fe7e768adf5b21b4c7eb015a0556c444811a38b5d6aecf36fcba80f2dff66b",
                1_791_499_950,
            ),
            // 지갑의 jetton 지갑으로 가스 발신: Fee = total_fees 395069 + fwd_fee 80535
            (
                Direction::Out,
                "TON",
                0.05,
                Some(0.000475604),
                "EQBmX2jp-XO5c2KiiCahxknS6N_SpsJ1PYlJ13S7K30bx7db",
                "cbf32c196193bba356c17b60a08d9a0c7df4184cf6b53edaa5b5e2b2696217c9",
                1_791_499_995,
            ),
            // 같은 초의 잔여 가스 환급 — 발신 뒤에 와야 한다(lt 순)
            (
                Direction::In,
                "TON",
                0.049503061,
                Some(0.000006667),
                "EQBmY2_1mWgO118g8EQq5mSdGcNCKM1H7FA4aBXy_sCjhjiU",
                "7cc7930610f1f20dabe2e06239be8a059051e8b569145ffaf8f304c7a087bf4b",
                1_791_499_995,
            ),
            (
                Direction::Out,
                "USDT",
                33.7,
                None,
                RECIPIENT,
                "083924217340b6c11a2efd3010ae8e8efcb078470f51d5c5dadf4b1856b5ffb3",
                1_791_499_995,
            ),
        ];
        assert_eq!(r.len(), expected.len());
        for (x, (direction, asset, amount, fee, counterparty, hash, now)) in r.iter().zip(expected)
        {
            assert_eq!(x.direction, direction, "{hash}");
            assert_eq!(x.asset, asset, "{hash}");
            assert!(close(x.amount, amount), "{hash}: {}", x.amount);
            assert_eq!(x.fee.is_some(), fee.is_some(), "{hash}");
            assert!(close(x.fee.unwrap_or(0.0), fee.unwrap_or(0.0)), "{hash}");
            let (own, other) = match direction {
                Direction::In => (&x.to, &x.from),
                Direction::Out => (&x.from, &x.to),
            };
            assert_eq!(own.as_deref(), Some(WALLET), "{hash}");
            assert_eq!(other.as_deref(), Some(counterparty), "{hash}");
            assert_eq!(x.hash, hash);
            assert_eq!(x.time.timestamp(), now, "{hash}");
            assert_eq!(x.chain, "ton");
        }
        // 해시가 서로 달라 스왑으로 묶이지 않는다
        assert!(r[..4].iter().all(|x| x.note.is_empty()));
        assert_eq!(
            r[4].note,
            "Jetton(EQCxE6mUtQJKFnGfaROTKOt1lZbDiiX1kCixRv7Nw2Id_sDs)"
        );

        // 온체인 잔고 대조: 응답의 account_state_before(첫 tx) → account_state_after(끝 tx)
        let ton_delta: f64 = r
            .iter()
            .map(|x| {
                let amount = match (x.asset.as_str(), x.direction) {
                    ("TON", Direction::In) => x.amount,
                    ("TON", Direction::Out) => -x.amount,
                    _ => 0.0,
                };
                amount - x.fee.unwrap_or(0.0)
            })
            .sum();
        assert!(close(0.046443964 + ton_delta, 0.060384310));
    }
}
