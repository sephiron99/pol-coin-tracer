//! 솔라나 어댑터 — 공식 JSON-RPC(키 불필요, `SOLANA_RPC_URL`로 교체 가능)
//!
//! `getSignaturesForAddress`로 서명 목록을 받고 서명마다 `getTransaction`(jsonParsed)을
//! 호출해 잔액 변화를 계산한다. SOL은 pre/post 잔액 델타(수수료 지불자면 수수료 분리),
//! SPL 토큰은 mint별 토큰잔액 델타로 행을 만든다.
//!
//! 한계(프로토타입): 상대방 주소는 명령어 파싱 없이 특정이 어려워 기준지갑 쪽만 기재.
//! SPL 심볼은 온체인에 없어 주요 mint만 내장 테이블로 매핑하고 나머지는 mint 축약 표기

use std::collections::HashMap;

use chrono::DateTime;
use serde_json::{Value, json};

use crate::provider::{ChainAdapter, Error};
use crate::record::{Direction, TransferRecord};

const DEFAULT_RPC: &str = "https://api.mainnet-beta.solana.com";
/// getTransaction이 트랜잭션당 1회라 공개 RPC 제한을 고려한 보수적 상한
const MAX_TXS: usize = 200;

pub struct SolanaAdapter {
    client: reqwest::Client,
    rpc_url: String,
}

impl SolanaAdapter {
    pub fn new() -> Result<Self, Error> {
        Ok(Self {
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()?,
            rpc_url: std::env::var("SOLANA_RPC_URL").unwrap_or_else(|_| DEFAULT_RPC.into()),
        })
    }

    /// JSON-RPC 호출. 429(요청 과다)면 10초 대기 후 1회 재시도
    async fn rpc(&self, method: &str, params: Value) -> Result<Value, Error> {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let mut resp = self.client.post(&self.rpc_url).json(&body).send().await?;
        if resp.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
            tokio::time::sleep(std::time::Duration::from_secs(10)).await;
            resp = self.client.post(&self.rpc_url).json(&body).send().await?;
        }
        let mut v: Value = resp.error_for_status()?.json().await?;
        if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
            return Err(format!("솔라나 RPC 오류({method}): {err}").into());
        }
        Ok(v["result"].take())
    }
}

impl ChainAdapter for SolanaAdapter {
    async fn fetch_transfers(&self, wallet: &str) -> Result<Vec<TransferRecord>, Error> {
        let sigs = self
            .rpc(
                "getSignaturesForAddress",
                json!([wallet, {"limit": MAX_TXS}]),
            )
            .await
            .map_err(|e| format!("서명 목록 조회 실패(주소 형식 확인): {e}"))?;
        let sigs = sigs.as_array().cloned().unwrap_or_default();
        if sigs.len() >= MAX_TXS {
            eprintln!("경고: 트랜잭션이 많아 최신 {MAX_TXS}건까지만 조회합니다");
        }

        let mut records = Vec::new();
        for (i, s) in sigs.iter().enumerate() {
            let Some(sig) = s["signature"].as_str() else {
                continue;
            };
            if i > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            }
            let tx = self
                .rpc(
                    "getTransaction",
                    json!([sig, {"encoding": "jsonParsed", "maxSupportedTransactionVersion": 0}]),
                )
                .await?;
            records.extend(tx_to_records(&tx, wallet));
        }
        records.sort_by_key(|r| r.time); // 서명 목록이 최신순이므로 시간 오름차순으로
        Ok(records)
    }
}

/// 주요 SPL 토큰 mint → 심볼. 그 외에는 mint 축약 표기 (시세 조회 불가 → KRW 빈 칸)
fn mint_symbol(mint: &str) -> Option<&'static str> {
    match mint {
        "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v" => Some("USDC"),
        "Es9vMFrzaCERmJfrF4H2FYD4KCoNkY11McCe8BenwNYB" => Some("USDT"),
        "So11111111111111111111111111111111111111112" => Some("SOL"), // wrapped SOL
        _ => None,
    }
}

/// getTransaction 결과 하나 → 레코드들 (SOL 변화 0~1행 + SPL mint별 0~n행)
fn tx_to_records(tx: &Value, wallet: &str) -> Vec<TransferRecord> {
    let Some(time) = tx["blockTime"]
        .as_i64()
        .and_then(|t| DateTime::from_timestamp(t, 0))
    else {
        return Vec::new();
    };
    let meta = &tx["meta"];
    let hash = tx["transaction"]["signatures"][0]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let keys = tx["transaction"]["message"]["accountKeys"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let wallet_idx = keys
        .iter()
        .position(|k| k["pubkey"].as_str() == Some(wallet));
    let is_payer = keys
        .first()
        .is_some_and(|k| k["pubkey"].as_str() == Some(wallet));
    let failed = !meta["err"].is_null();
    let note_failed = if failed { "실패" } else { "" };

    let base = TransferRecord {
        time,
        direction: Direction::In,
        from: None,
        to: None,
        asset: String::new(),
        amount: 0.0,
        fee: None,
        hash,
        chain: "solana".into(),
        note: String::new(),
        balance: None,
    };
    let mut records = Vec::new();

    // SOL: 잔액 델타. 수수료 지불자면 수수료를 분리해 Fee 컬럼으로
    if let Some(i) = wallet_idx {
        let pre = meta["preBalances"][i].as_i64().unwrap_or(0);
        let post = meta["postBalances"][i].as_i64().unwrap_or(0);
        let fee = if is_payer {
            meta["fee"].as_i64().unwrap_or(0)
        } else {
            0
        };
        let transferred = post - pre + fee; // 수수료를 제외한 순변화 (라마포트)
        if transferred != 0 || fee > 0 {
            let lamports = |v: i64| v as f64 / 1e9;
            let (direction, from, to) = if transferred > 0 {
                (Direction::In, None, Some(wallet.to_string()))
            } else {
                (Direction::Out, Some(wallet.to_string()), None)
            };
            records.push(TransferRecord {
                direction,
                from,
                to,
                asset: "SOL".into(),
                amount: lamports(transferred.abs()),
                fee: is_payer.then(|| lamports(fee)),
                note: note_failed.into(),
                ..base.clone()
            });
        }
    }

    // SPL 토큰: mint별 (원시수량, decimals) 델타
    let mut deltas: HashMap<String, (i128, u32)> = HashMap::new();
    for (list, sign) in [
        (&meta["preTokenBalances"], -1i128),
        (&meta["postTokenBalances"], 1i128),
    ] {
        for b in list.as_array().map(|a| a.as_slice()).unwrap_or_default() {
            if b["owner"].as_str() != Some(wallet) {
                continue;
            }
            let Some(mint) = b["mint"].as_str() else {
                continue;
            };
            let raw: i128 = b["uiTokenAmount"]["amount"]
                .as_str()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            let decimals = b["uiTokenAmount"]["decimals"].as_u64().unwrap_or(0) as u32;
            let entry = deltas.entry(mint.to_string()).or_insert((0, decimals));
            entry.0 += sign * raw;
        }
    }
    let mut mints: Vec<_> = deltas.into_iter().filter(|(_, (d, _))| *d != 0).collect();
    mints.sort_by(|a, b| a.0.cmp(&b.0)); // mint 순으로 출력 순서 고정
    for (mint, (delta, decimals)) in mints {
        let (direction, from, to) = if delta > 0 {
            (Direction::In, None, Some(wallet.to_string()))
        } else {
            (Direction::Out, Some(wallet.to_string()), None)
        };
        let asset = mint_symbol(&mint)
            .map(String::from)
            .unwrap_or_else(|| format!("{}…", &mint[..mint.len().min(6)]));
        records.push(TransferRecord {
            direction,
            from,
            to,
            asset,
            amount: delta.unsigned_abs() as f64 / 10f64.powi(decimals as i32),
            note: format!("SPL({mint})"),
            ..base.clone()
        });
    }
    records
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: &str = "지갑주소";

    fn sol_tx(pre: i64, post: i64, payer: bool, fee: i64) -> Value {
        let keys = if payer {
            json!([{"pubkey": W}, {"pubkey": "상대"}])
        } else {
            json!([{"pubkey": "상대"}, {"pubkey": W}])
        };
        let (pre_bal, post_bal) = if payer {
            (json!([pre, 0]), json!([post, 0]))
        } else {
            (json!([0, pre]), json!([0, post]))
        };
        json!({
            "blockTime": 1_700_000_000,
            "transaction": {"signatures": ["시그"], "message": {"accountKeys": keys}},
            "meta": {"err": null, "fee": fee, "preBalances": pre_bal, "postBalances": post_bal,
                     "preTokenBalances": [], "postTokenBalances": []}
        })
    }

    #[test]
    fn sol_incoming() {
        let r = tx_to_records(&sol_tx(1_000_000_000, 3_000_000_000, false, 5000), W);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].direction, Direction::In);
        assert_eq!(r[0].amount, 2.0);
        assert_eq!(r[0].fee, None); // 수수료는 보낸 쪽 부담
    }

    #[test]
    fn sol_outgoing_separates_fee() {
        // 3 SOL → 1 SOL (수수료 5000 라마포트 포함 차감) → 전송액은 2 SOL - 수수료 제외분
        let r = tx_to_records(&sol_tx(3_000_000_000, 1_000_000_000, true, 5_000), W);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].direction, Direction::Out);
        assert_eq!(r[0].amount, 1.999995); // 2 SOL 차감분에서 수수료 5000 제외
        assert_eq!(r[0].fee, Some(0.000005));
    }

    #[test]
    fn spl_token_delta_with_known_mint() {
        let mut tx = sol_tx(1_000_000, 995_000, true, 5_000); // SOL은 수수료만 차감
        tx["meta"]["preTokenBalances"] = json!([{
            "owner": W, "mint": "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v",
            "uiTokenAmount": {"amount": "5000000", "decimals": 6}
        }]);
        tx["meta"]["postTokenBalances"] = json!([{
            "owner": W, "mint": "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v",
            "uiTokenAmount": {"amount": "2000000", "decimals": 6}
        }]);
        let r = tx_to_records(&tx, W);
        assert_eq!(r.len(), 2); // 수수료만 나간 SOL 행 + USDC 행
        assert_eq!(r[0].asset, "SOL");
        assert_eq!(r[0].amount, 0.0);
        assert_eq!(r[0].fee, Some(0.000005));
        assert_eq!(r[1].asset, "USDC");
        assert_eq!(r[1].direction, Direction::Out);
        assert_eq!(r[1].amount, 3.0);
        assert!(r[1].note.contains("SPL("));
    }

    #[test]
    fn unknown_mint_uses_abbreviation() {
        let mut tx = sol_tx(0, 0, false, 0);
        tx["meta"]["postTokenBalances"] = json!([{
            "owner": W, "mint": "F4kEminT000000000000000000000000000000000000",
            "uiTokenAmount": {"amount": "10", "decimals": 0}
        }]);
        let r = tx_to_records(&tx, W);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].asset, "F4kEmi…");
        assert_eq!(r[0].amount, 10.0);
    }
}
