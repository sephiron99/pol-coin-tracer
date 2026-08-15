//! 비트코인 어댑터 — Esplora 계열 공개 API(mempool.space, 키 불필요)
//!
//! UTXO 모델이라 한 트랜잭션 안에서 기준지갑이 입력과 출력에 동시에 등장할 수 있다.
//! 지갑 기준으로 입력·출력을 합산해 순변화를 구하고, 레코드 하나(입금 또는 출금)로 만든다.

use chrono::DateTime;
use serde::Deserialize;

use crate::provider::{ChainAdapter, Error};
use crate::record::{Direction, TransferRecord};

const API_BASE: &str = "https://mempool.space/api";
/// 페이지(25건)를 무한정 따라가지 않기 위한 상한 — 최대 1000건 (Etherscan의 10000건 상한과 같은 취지)
const MAX_PAGES: usize = 40;

pub struct BitcoinAdapter {
    client: reqwest::Client,
}

impl BitcoinAdapter {
    pub fn new() -> Result<Self, Error> {
        Ok(Self {
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()?,
        })
    }
}

impl ChainAdapter for BitcoinAdapter {
    async fn fetch_transfers(&self, wallet: &str) -> Result<Vec<TransferRecord>, Error> {
        // 페이지네이션: /address/{addr}/txs → 최신 25건, 다음 페이지는 /txs/chain/{마지막 txid}
        let mut txs: Vec<EsploraTx> = Vec::new();
        let mut last_txid: Option<String> = None;
        for page_idx in 0..MAX_PAGES {
            // 공개 API 예의: 페이지 사이 지연, 429(요청 과다)면 잠시 대기 후 1회 재시도
            if page_idx > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
            let url = match &last_txid {
                None => format!("{API_BASE}/address/{wallet}/txs"),
                Some(txid) => format!("{API_BASE}/address/{wallet}/txs/chain/{txid}"),
            };
            let mut resp = self.client.get(&url).send().await?;
            if resp.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
                tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                resp = self.client.get(&url).send().await?;
            }
            let page: Vec<EsploraTx> = resp
                .error_for_status()
                .map_err(|e| format!("mempool.space 조회 실패(주소 형식 확인): {e}"))?
                .json()
                .await?;
            let Some(last) = page.last() else { break };
            last_txid = Some(last.txid.clone());
            let page_len = page.len();
            txs.extend(page);
            if page_len < 25 {
                break;
            }
            if page_idx == MAX_PAGES - 1 {
                eprintln!(
                    "경고: 트랜잭션이 많아 최신 {}건까지만 조회했습니다",
                    txs.len()
                );
            }
        }

        let mut records: Vec<TransferRecord> =
            txs.iter().filter_map(|tx| to_record(tx, wallet)).collect();
        records.sort_by_key(|r| r.time); // API가 최신순이므로 시간 오름차순으로
        Ok(records)
    }
}

#[derive(Deserialize)]
struct EsploraTx {
    txid: String,
    /// 사토시
    fee: u64,
    status: TxStatus,
    vin: Vec<Vin>,
    vout: Vec<Vout>,
}

#[derive(Deserialize)]
struct TxStatus {
    /// 확정된 트랜잭션에만 존재
    block_time: Option<i64>,
}

#[derive(Deserialize)]
struct Vin {
    /// 코인베이스(채굴) 입력에는 없음
    prevout: Option<Vout>,
}

#[derive(Deserialize)]
struct Vout {
    /// OP_RETURN 등 주소 없는 출력도 있음
    scriptpubkey_address: Option<String>,
    /// 사토시
    value: u64,
}

fn sats_to_btc(v: u64) -> f64 {
    v as f64 / 1e8
}

/// 기준지갑 관점의 순변화를 레코드 하나로. 미확정(멤풀) 트랜잭션과 순변화 0은 건너뜀
fn to_record(tx: &EsploraTx, wallet: &str) -> Option<TransferRecord> {
    let time = DateTime::from_timestamp(tx.status.block_time?, 0)?;
    let is_wallet = |p: &&Vout| p.scriptpubkey_address.as_deref() == Some(wallet);
    let spent: u64 = tx
        .vin
        .iter()
        .filter_map(|v| v.prevout.as_ref())
        .filter(is_wallet)
        .map(|p| p.value)
        .sum();
    let received: u64 = tx.vout.iter().filter(is_wallet).map(|p| p.value).sum();

    let base = TransferRecord {
        time,
        direction: Direction::In,
        from: None,
        to: None,
        asset: "BTC".into(),
        amount: 0.0,
        fee: None,
        hash: tx.txid.clone(),
        chain: "bitcoin".into(),
        note: String::new(),
        balance: None,
    };

    if spent > received {
        // 출금: 순유출 = 보낸 금액 + 수수료(우리 부담) — 수수료는 Fee 컬럼으로 분리
        let others: Vec<&str> = tx
            .vout
            .iter()
            .filter_map(|p| p.scriptpubkey_address.as_deref())
            .filter(|a| *a != wallet)
            .collect();
        Some(TransferRecord {
            direction: Direction::Out,
            from: Some(wallet.into()),
            to: others.first().map(|s| s.to_string()),
            amount: sats_to_btc((spent - received).saturating_sub(tx.fee)),
            fee: Some(sats_to_btc(tx.fee)),
            note: if others.len() > 1 {
                format!("수신처 {}곳", others.len())
            } else {
                String::new()
            },
            ..base
        })
    } else if received > spent {
        // 입금: 수수료는 보낸 쪽 부담이므로 기재하지 않음
        let coinbase = tx.vin.iter().any(|v| v.prevout.is_none());
        let from = tx
            .vin
            .iter()
            .filter_map(|v| v.prevout.as_ref())
            .filter_map(|p| p.scriptpubkey_address.as_deref())
            .find(|a| *a != wallet)
            .map(String::from);
        Some(TransferRecord {
            direction: Direction::In,
            from,
            to: Some(wallet.into()),
            amount: sats_to_btc(received - spent),
            note: if coinbase {
                "코인베이스(채굴)".into()
            } else {
                String::new()
            },
            ..base
        })
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: &str = "bc1q기준지갑";

    fn vout(addr: &str, value: u64) -> Vout {
        Vout {
            scriptpubkey_address: Some(addr.into()),
            value,
        }
    }

    fn tx(vin: Vec<Vin>, vout: Vec<Vout>, fee: u64) -> EsploraTx {
        EsploraTx {
            txid: "t".into(),
            fee,
            status: TxStatus {
                block_time: Some(1_651_051_034),
            },
            vin,
            vout,
        }
    }

    #[test]
    fn incoming_transfer() {
        let t = tx(
            vec![Vin {
                prevout: Some(vout("보낸이", 100_000)),
            }],
            vec![vout(W, 90_000), vout("보낸이", 9_000)],
            1_000,
        );
        let r = to_record(&t, W).unwrap();
        assert_eq!(r.direction, Direction::In);
        assert_eq!(r.amount, 0.0009); // 90,000 sats
        assert_eq!(r.fee, None);
        assert_eq!(r.from.as_deref(), Some("보낸이"));
    }

    #[test]
    fn outgoing_transfer_separates_fee() {
        // 지갑이 100,000 넣고 거스름돈 59,000 회수, 수수료 1,000 → 상대에게 40,000
        let t = tx(
            vec![Vin {
                prevout: Some(vout(W, 100_000)),
            }],
            vec![vout("상대", 40_000), vout(W, 59_000)],
            1_000,
        );
        let r = to_record(&t, W).unwrap();
        assert_eq!(r.direction, Direction::Out);
        assert_eq!(r.amount, 0.0004);
        assert_eq!(r.fee, Some(0.00001));
        assert_eq!(r.to.as_deref(), Some("상대"));
    }

    #[test]
    fn unconfirmed_is_skipped() {
        let mut t = tx(vec![], vec![vout(W, 1_000)], 0);
        t.status.block_time = None;
        assert!(to_record(&t, W).is_none());
    }

    #[test]
    fn coinbase_reward_is_noted() {
        let t = tx(vec![Vin { prevout: None }], vec![vout(W, 625_000_000)], 0);
        let r = to_record(&t, W).unwrap();
        assert_eq!(r.direction, Direction::In);
        assert!(r.note.contains("코인베이스"));
    }
}
