//! EVM 어댑터 — Etherscan V2 멀티체인 조회 결과를 체인 중립 레코드로 변환

use alloy_chains::Chain;
use alloy_primitives::{
    Address,
    utils::{format_ether, format_units},
};
use chrono::{DateTime, Utc};
use foundry_block_explorers::{
    Client,
    account::{ERC20TokenTransferEvent, NormalTransaction, TokenQueryOption},
};
use pol_coin_core::provider::{ChainAdapter, Error};
use pol_coin_core::record::{Direction, TransferRecord};

pub struct EvmAdapter {
    client: Client,
    chain: Chain,
}

impl EvmAdapter {
    pub fn new(chain: Chain, api_key: String) -> Result<Self, Error> {
        Ok(Self {
            client: Client::new(chain, api_key)?,
            chain,
        })
    }
}

impl ChainAdapter for EvmAdapter {
    async fn fetch_transfers(&self, wallet: &str) -> Result<Vec<TransferRecord>, Error> {
        let address: Address = wallet
            .parse()
            .map_err(|e| format!("EVM 주소 형식이 아님({wallet}): {e}"))?;

        let normals = self.client.get_transactions(&address, None).await?;
        let erc20s = self
            .client
            .get_erc20_token_transfer_events(TokenQueryOption::ByAddress(address), None)
            .await?;

        let native = self
            .chain
            .named()
            .and_then(|c| c.native_currency_symbol())
            .unwrap_or("");
        let chain_name = self.chain.to_string();

        // 병합 후 시간 오름차순 안정 정렬 — 같은 시각이면 일반(수수료 행)이 토큰 행보다 앞
        let mut records: Vec<TransferRecord> = normals
            .iter()
            .map(|t| normal_to_record(t, address, native, &chain_name))
            .chain(erc20s.iter().map(|e| erc20_to_record(e, address, &chain_name)))
            .collect();
        records.sort_by_key(|r| r.time);
        Ok(records)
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
        fee: tx.gas_price.map(|p| parse_f64(format_ether(p * tx.gas_used))),
        hash: tx.hash.value().map(|h| h.to_string()).unwrap_or_default(),
        chain: chain_name.to_string(),
        note: notes.join(", "),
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
    }
}
