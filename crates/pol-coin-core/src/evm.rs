//! EVM 어댑터 — Etherscan V2 멀티체인 조회 결과를 체인 중립 레코드로 변환

use alloy_chains::Chain;
use alloy_primitives::{
    Address,
    utils::{format_ether, format_units},
};
use chrono::{DateTime, Utc};
use foundry_block_explorers::{
    Client,
    account::{
        ERC20TokenTransferEvent, InternalTransaction, InternalTxQueryOption, NormalTransaction,
        TokenQueryOption, TxListParams,
    },
};
use crate::provider::{ChainAdapter, Error};
use crate::record::{Direction, TransferRecord};

pub struct EvmAdapter {
    client: Client,
    chain: Chain,
}

/// Etherscan 무료 플랜 호출 제한(3/s) 대응 — 연속 호출 사이 간격
async fn pace() {
    tokio::time::sleep(std::time::Duration::from_millis(350)).await;
}

impl EvmAdapter {
    pub fn new(chain: Chain, api_key: String) -> Result<Self, Error> {
        Ok(Self {
            client: Client::new(chain, api_key)?,
            chain,
        })
    }
}

impl EvmAdapter {
    /// 타임스탬프 → 블록 범위. 해석 실패 시 전체 범위로 폴백 (안전한 상위집합)
    async fn block_range(&self, from_ts: i64, to_ts: i64) -> (u64, u64) {
        let block_at = |ts: i64, closest: &'static str| async move {
            self.client
                .get_block_by_timestamp(ts.max(0) as u64, closest)
                .await
                .ok()
                .and_then(|b| b.block_number.as_number())
                .map(|n| n.to::<u64>())
        };
        let start = block_at(from_ts, "after").await.unwrap_or(0);
        pace().await;
        let end = block_at(to_ts - 1, "before").await.unwrap_or(99_999_999);
        (start, end)
    }

    async fn fetch_with(
        &self,
        wallet: &str,
        params: Option<TxListParams>,
    ) -> Result<Vec<TransferRecord>, Error> {
        let address: Address = wallet
            .parse()
            .map_err(|e| format!("EVM 주소 형식이 아님({wallet}): {e}"))?;

        let normals = self.client.get_transactions(&address, params).await?;
        pace().await;
        let erc20s = self
            .client
            .get_erc20_token_transfer_events(TokenQueryOption::ByAddress(address), params)
            .await?;
        pace().await;
        // 내부 트랜잭션: 컨트랙트를 거친 네이티브 코인 이동(스왑 결과, 거래소 출금 등).
        // 없으면 잔고가 실제와 크게 어긋나므로 반드시 포함. 조회 이력 없는 지갑은 빈 목록
        let internals = self
            .client
            .get_internal_transactions(InternalTxQueryOption::ByAddress(address), params)
            .await
            .unwrap_or_default();

        let native = self
            .chain
            .named()
            .and_then(|c| c.native_currency_symbol())
            .unwrap_or("");
        let chain_name = self.chain.to_string();

        // 병합 후 시간 오름차순 안정 정렬 — 같은 시각이면 일반(수수료 행)이 토큰·내부 행보다 앞
        let mut records: Vec<TransferRecord> = normals
            .iter()
            .map(|t| normal_to_record(t, address, native, &chain_name))
            .chain(erc20s.iter().map(|e| erc20_to_record(e, address, &chain_name)))
            .chain(
                internals
                    .iter()
                    .filter(|i| i.is_error == "0" && i.value > alloy_primitives::U256::ZERO)
                    .map(|i| internal_to_record(i, address, native, &chain_name)),
            )
            .collect();
        records.sort_by_key(|r| r.time);
        Ok(records)
    }
}

impl ChainAdapter for EvmAdapter {
    async fn fetch_transfers(&self, wallet: &str) -> Result<Vec<TransferRecord>, Error> {
        self.fetch_with(wallet, None).await
    }

    /// 블록 범위로 창을 서버에 넘겨, 활동 많은 지갑에서 "최초 1만 건" 상한에 창이 잘리는 문제 회피
    async fn fetch_transfers_between(
        &self,
        wallet: &str,
        from_ts: i64,
        to_ts: i64,
    ) -> Result<Vec<TransferRecord>, Error> {
        let (start_block, end_block) = self.block_range(from_ts, to_ts).await;
        pace().await;
        let params = TxListParams { start_block, end_block, ..Default::default() };
        self.fetch_with(wallet, Some(params)).await
    }
}

fn ts_to_time(time_stamp: &str) -> DateTime<Utc> {
    time_stamp
        .parse()
        .ok()
        .and_then(|ts| DateTime::from_timestamp(ts, 0))
        .unwrap_or_default()
}

/// format_ether/format_units 문자열을 f64로 (15유효자리 초과 정밀도 손실은 스펙상 허용)
fn parse_f64(s: String) -> f64 {
    s.parse().unwrap_or(0.0)
}

fn normal_to_record(
    tx: &NormalTransaction,
    wallet: Address,
    native: &str,
    chain_name: &str,
) -> TransferRecord {
    let from = tx.from.value().copied();
    let mut notes = Vec::new();
    if tx.is_error != "0" {
        notes.push("실패");
    }
    if tx.to.is_none() {
        notes.push("컨트랙트 생성");
    }
    TransferRecord {
        time: ts_to_time(&tx.time_stamp),
        direction: if from == Some(wallet) { Direction::Out } else { Direction::In },
        from: from.map(|a| a.to_string()),
        to: tx.to.map(|a| a.to_string()),
        asset: native.to_string(),
        amount: parse_f64(format_ether(tx.value)),
        // 수수료는 트랜잭션을 보낸 쪽이 부담 — 입금 행에 기재하면 잔고가 잘못 깎인다
        fee: (from == Some(wallet))
            .then(|| tx.gas_price.map(|p| parse_f64(format_ether(p * tx.gas_used))))
            .flatten(),
        hash: tx.hash.value().map(|h| h.to_string()).unwrap_or_default(),
        chain: chain_name.to_string(),
        note: notes.join(", "),
        balance: None,
    }
}

/// 내부 트랜잭션(컨트랙트 경유 네이티브 코인 이동) → 레코드.
/// 수수료는 같은 해시의 일반 트랜잭션 행에 이미 있으므로 여기서는 기재하지 않음
fn internal_to_record(
    tx: &InternalTransaction,
    wallet: Address,
    native: &str,
    chain_name: &str,
) -> TransferRecord {
    let to = tx.to.value().copied();
    TransferRecord {
        time: ts_to_time(&tx.time_stamp),
        direction: if tx.from == wallet { Direction::Out } else { Direction::In },
        from: Some(tx.from.to_string()),
        to: to.map(|a| a.to_string()),
        asset: native.to_string(),
        amount: parse_f64(format_ether(tx.value)),
        fee: None,
        hash: tx.hash.to_string(),
        chain: chain_name.to_string(),
        note: "내부 트랜잭션".into(),
        balance: None,
    }
}

fn erc20_to_record(
    ev: &ERC20TokenTransferEvent,
    wallet: Address,
    chain_name: &str,
) -> TransferRecord {
    let decimals: u8 = ev.token_decimal.parse().unwrap_or(18);
    TransferRecord {
        time: ts_to_time(&ev.time_stamp),
        direction: if ev.from == wallet { Direction::Out } else { Direction::In },
        from: Some(ev.from.to_string()),
        to: ev.to.map(|a| a.to_string()),
        asset: ev.token_symbol.clone(),
        amount: format_units(ev.value, decimals)
            .map(parse_f64)
            .unwrap_or(0.0),
        // 수수료는 같은 해시의 일반 트랜잭션 행에 이미 기재 — 중복 방지
        fee: None,
        hash: ev.hash.to_string(),
        chain: chain_name.to_string(),
        note: format!("ERC-20({})", ev.contract_address),
        balance: None,
    }
}
