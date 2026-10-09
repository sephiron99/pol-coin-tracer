//! EVM 어댑터 — Etherscan V2 멀티체인 조회 결과를 체인 중립 레코드로 변환

use crate::provider::{ChainAdapter, Error};
use crate::record::{Direction, TransferRecord};
use alloy_chains::Chain;
use alloy_primitives::{
    Address, U256,
    utils::{format_ether, format_units},
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::Value;

const API_URL: &str = "https://api.etherscan.io/v2/api";

pub struct EvmAdapter {
    client: reqwest::Client,
    chain: Chain,
    api_key: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NormalTransaction {
    time_stamp: String,
    hash: String,
    from: String,
    #[serde(default)]
    to: String,
    value: String,
    gas_price: String,
    gas_used: String,
    is_error: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Erc20Transfer {
    time_stamp: String,
    hash: String,
    from: String,
    #[serde(default)]
    to: String,
    value: String,
    token_symbol: String,
    token_decimal: String,
    contract_address: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InternalTransaction {
    time_stamp: String,
    hash: String,
    from: String,
    #[serde(default)]
    to: String,
    value: String,
    is_error: String,
}

/// Etherscan 무료 플랜 호출 제한(3/s) 대응 — 연속 호출 사이 간격
async fn pace() {
    tokio::time::sleep(std::time::Duration::from_millis(350)).await;
}

impl EvmAdapter {
    pub fn new(chain: Chain, api_key: String) -> Result<Self, Error> {
        Ok(Self {
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()?,
            chain,
            api_key,
        })
    }

    async fn api(&self, params: &[(&str, String)]) -> Result<Value, Error> {
        let mut query = vec![
            ("chainid", self.chain.id().to_string()),
            ("apikey", self.api_key.clone()),
        ];
        query.extend(params.iter().map(|(key, value)| (*key, value.clone())));
        Ok(self
            .client
            .get(API_URL)
            .query(&query)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?)
    }

    async fn account_list<T: serde::de::DeserializeOwned>(
        &self,
        action: &str,
        wallet: &str,
        block_range: Option<(u64, u64)>,
    ) -> Result<Vec<T>, Error> {
        let mut params = vec![
            ("module", "account".into()),
            ("action", action.into()),
            ("address", wallet.into()),
            ("page", "1".into()),
            ("offset", "10000".into()),
            ("sort", "asc".into()),
        ];
        if let Some((start, end)) = block_range {
            params.push(("startblock", start.to_string()));
            params.push(("endblock", end.to_string()));
        }
        let response = self.api(&params).await?;
        match response.get("result") {
            Some(Value::Array(_)) => Ok(serde_json::from_value(response["result"].clone())?),
            Some(Value::String(message))
                if message.to_ascii_lowercase().contains("no transactions") =>
            {
                Ok(Vec::new())
            }
            result => {
                let message = response
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("NOTOK");
                Err(format!("Etherscan V2 {action} 조회 실패: {message} ({result:?})").into())
            }
        }
    }

    /// 타임스탬프 → 블록 범위. 해석 실패 시 전체 범위로 폴백 (안전한 상위집합)
    async fn block_range(&self, from_ts: i64, to_ts: i64) -> (u64, u64) {
        let block_at = |ts: i64, closest: &'static str| async move {
            self.api(&[
                ("module", "block".into()),
                ("action", "getblocknobytime".into()),
                ("timestamp", ts.max(0).to_string()),
                ("closest", closest.into()),
            ])
            .await
            .ok()
            .and_then(|value| value["result"].as_str().and_then(|s| s.parse().ok()))
        };
        let start = block_at(from_ts, "after").await.unwrap_or(0);
        pace().await;
        let end = block_at(to_ts - 1, "before").await.unwrap_or(99_999_999);
        (start, end)
    }

    async fn fetch_with(
        &self,
        wallet: &str,
        block_range: Option<(u64, u64)>,
    ) -> Result<Vec<TransferRecord>, Error> {
        let address: Address = wallet
            .parse()
            .map_err(|e| format!("EVM 주소 형식이 아님({wallet}): {e}"))?;

        let normals: Vec<NormalTransaction> =
            self.account_list("txlist", wallet, block_range).await?;
        pace().await;
        let erc20s: Vec<Erc20Transfer> = self.account_list("tokentx", wallet, block_range).await?;
        pace().await;
        // 내부 트랜잭션: 컨트랙트를 거친 네이티브 코인 이동(스왑 결과, 거래소 출금 등).
        // 없으면 잔고가 실제와 크게 어긋나므로 반드시 포함. 조회 이력 없는 지갑은 빈 목록
        let internals: Vec<InternalTransaction> = self
            .account_list("txlistinternal", wallet, block_range)
            .await
            .unwrap_or_default();

        let native = self
            .chain
            .named()
            .and_then(|c| c.native_currency_symbol())
            .unwrap_or("");
        let chain_name = self.chain.to_string();

        Ok(merge_records(
            &normals,
            &erc20s,
            &internals,
            address,
            native,
            &chain_name,
        ))
    }
}

/// 세 목록(각각 시간 오름차순) → 시간 오름차순 병합 레코드. 실패·0값 내부 이동은 제외
fn merge_records(
    normals: &[NormalTransaction],
    erc20s: &[Erc20Transfer],
    internals: &[InternalTransaction],
    address: Address,
    native: &str,
    chain_name: &str,
) -> Vec<TransferRecord> {
    // 병합 후 시간 오름차순 안정 정렬 — 같은 시각이면 일반(수수료 행)이 토큰·내부 행보다 앞
    let mut records: Vec<TransferRecord> = normals
        .iter()
        .map(|t| normal_to_record(t, address, native, chain_name))
        .chain(
            erc20s
                .iter()
                .map(|e| erc20_to_record(e, address, chain_name)),
        )
        .chain(
            internals
                .iter()
                .filter(|i| i.is_error == "0" && parse_u256(&i.value) > U256::ZERO)
                .map(|i| internal_to_record(i, address, native, chain_name)),
        )
        .collect();
    records.sort_by_key(|r| r.time);
    records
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
        self.fetch_with(wallet, Some((start_block, end_block)))
            .await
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

fn parse_u256(value: &str) -> U256 {
    value.parse().unwrap_or(U256::ZERO)
}

fn parse_address(value: &str) -> Option<Address> {
    (!value.is_empty()).then(|| value.parse().ok()).flatten()
}

fn normal_to_record(
    tx: &NormalTransaction,
    wallet: Address,
    native: &str,
    chain_name: &str,
) -> TransferRecord {
    let from = parse_address(&tx.from);
    let to = parse_address(&tx.to);
    let mut notes = Vec::new();
    if tx.is_error != "0" {
        notes.push("실패");
    }
    if to.is_none() {
        notes.push("컨트랙트 생성");
    }
    TransferRecord {
        time: ts_to_time(&tx.time_stamp),
        direction: if from == Some(wallet) {
            Direction::Out
        } else {
            Direction::In
        },
        from: from.map(|a| a.to_string()),
        to: to.map(|a| a.to_string()),
        asset: native.to_string(),
        amount: parse_f64(format_ether(parse_u256(&tx.value))),
        // 수수료는 트랜잭션을 보낸 쪽이 부담 — 입금 행에 기재하면 잔고가 잘못 깎인다
        fee: (from == Some(wallet))
            .then(|| {
                let gas_price = parse_u256(&tx.gas_price);
                let gas_used = parse_u256(&tx.gas_used);
                (gas_price > U256::ZERO).then(|| parse_f64(format_ether(gas_price * gas_used)))
            })
            .flatten(),
        hash: tx.hash.clone(),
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
    let from = parse_address(&tx.from);
    let to = parse_address(&tx.to);
    TransferRecord {
        time: ts_to_time(&tx.time_stamp),
        direction: if from == Some(wallet) {
            Direction::Out
        } else {
            Direction::In
        },
        from: from.map(|a| a.to_string()),
        to: to.map(|a| a.to_string()),
        asset: native.to_string(),
        amount: parse_f64(format_ether(parse_u256(&tx.value))),
        fee: None,
        hash: tx.hash.clone(),
        chain: chain_name.to_string(),
        note: "내부 트랜잭션".into(),
        balance: None,
    }
}

fn erc20_to_record(ev: &Erc20Transfer, wallet: Address, chain_name: &str) -> TransferRecord {
    let decimals: u8 = ev.token_decimal.parse().unwrap_or(18);
    let from = parse_address(&ev.from);
    let to = parse_address(&ev.to);
    TransferRecord {
        time: ts_to_time(&ev.time_stamp),
        direction: if from == Some(wallet) {
            Direction::Out
        } else {
            Direction::In
        },
        from: from.map(|a| a.to_string()),
        to: to.map(|a| a.to_string()),
        asset: ev.token_symbol.clone(),
        amount: format_units(parse_u256(&ev.value), decimals)
            .map(parse_f64)
            .unwrap_or(0.0),
        // 수수료는 같은 해시의 일반 트랜잭션 행에 이미 기재 — 중복 방지
        fee: None,
        hash: ev.hash.clone(),
        chain: chain_name.to_string(),
        note: format!("ERC-20({})", ev.contract_address),
        balance: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WALLET: &str = "0x1111111111111111111111111111111111111111";
    const OTHER: &str = "0x2222222222222222222222222222222222222222";

    #[test]
    fn etherscan_normal_transaction_preserves_fee_and_direction() {
        let tx: NormalTransaction = serde_json::from_value(serde_json::json!({
            "timeStamp": "1704067200",
            "hash": "0xabc",
            "from": WALLET,
            "to": OTHER,
            "value": "1500000000000000000",
            "gasPrice": "20000000000",
            "gasUsed": "21000",
            "isError": "0"
        }))
        .unwrap();

        let record = normal_to_record(&tx, WALLET.parse().unwrap(), "ETH", "ethereum");
        assert_eq!(record.direction, Direction::Out);
        assert!((record.amount - 1.5).abs() < 1e-12);
        assert!((record.fee.unwrap() - 0.00042).abs() < 1e-12);
        assert_eq!(record.hash, "0xabc");
        assert_eq!(record.time.timestamp(), 1_704_067_200);
    }

    #[test]
    fn etherscan_erc20_transaction_applies_token_decimals() {
        let event: Erc20Transfer = serde_json::from_value(serde_json::json!({
            "timeStamp": "1704067201",
            "hash": "0xdef",
            "from": OTHER,
            "to": WALLET,
            "value": "1234567",
            "tokenSymbol": "USDC",
            "tokenDecimal": "6",
            "contractAddress": "0x3333333333333333333333333333333333333333"
        }))
        .unwrap();

        let record = erc20_to_record(&event, WALLET.parse().unwrap(), "ethereum");
        assert_eq!(record.direction, Direction::In);
        assert!((record.amount - 1.234567).abs() < 1e-12);
        assert_eq!(
            record.note,
            "ERC-20(0x3333333333333333333333333333333333333333)"
        );
        assert_eq!(record.fee, None);
    }

    #[test]
    fn etherscan_internal_transaction_is_native_transfer() {
        let tx: InternalTransaction = serde_json::from_value(serde_json::json!({
            "timeStamp": "1704067202",
            "hash": "0x123",
            "from": OTHER,
            "to": WALLET,
            "value": "250000000000000000",
            "isError": "0"
        }))
        .unwrap();

        let record = internal_to_record(&tx, WALLET.parse().unwrap(), "ETH", "ethereum");
        assert_eq!(record.direction, Direction::In);
        assert!((record.amount - 0.25).abs() < 1e-12);
        assert_eq!(record.note, "내부 트랜잭션");
    }

    // 실제 메인넷 응답 재생 — 출처와 수집 시점은 fixtures/README.md.
    // 연속 3블록: Uniswap V2 유동성 회수(ETH는 내부 트랜잭션) → 실패한 스왑 → SNTL→ETH 스왑
    #[test]
    fn fixture_remove_liquidity_failed_swap_then_swap_to_eth() {
        const FIXTURE_WALLET: &str = "0x14056023d479d9fb19dc95f50750f6a4bd5b1057";
        const ROUTER: &str = "0x7a250d5630b4cf539739df2c5dacb4c659f2488d";
        const PAIR: &str = "0x73a195aa3942110d9a5d5753d4092a4452d61f74";
        const SNTL: &str = "ERC-20(0x0ebf9578aa630e9afc1b17f7b7beebbe884e29cb)";
        const REMOVE: &str = "0x95526cd814fa9dff1446f6188ccd5eed47e1918ef977ddacd240e37936fb42c8";
        const FAILED: &str = "0xc06700489a1c4541d8122631e2b9776ebdb4aed9bae3b1b512c5ea9bac22b600";
        const SWAP: &str = "0xcaa5d82e2a11f5d749c7be47b666de393311b0bd24044c4f3a4037c329b0fc8a";
        // f64 유효자리(약 15자리) 안에서 비교
        let close = |a: f64, b: f64| (a - b).abs() <= 1e-12 * b.abs().max(1.0);
        fn result<T: serde::de::DeserializeOwned>(json: &str) -> Vec<T> {
            serde_json::from_value(serde_json::from_str::<Value>(json).unwrap()["result"].clone())
                .unwrap()
        }

        let normals: Vec<NormalTransaction> =
            result(include_str!("../fixtures/evm/swap_sntl_eth.txlist.json"));
        let erc20s: Vec<Erc20Transfer> =
            result(include_str!("../fixtures/evm/swap_sntl_eth.tokentx.json"));
        let internals: Vec<InternalTransaction> = result(include_str!(
            "../fixtures/evm/swap_sntl_eth.txlistinternal.json"
        ));
        let mut r = merge_records(
            &normals,
            &erc20s,
            &internals,
            FIXTURE_WALLET.parse().unwrap(),
            "ETH",
            "mainnet",
        );
        crate::record::annotate_swaps(&mut r);

        // (방향, 자산, 수량, 수수료, 상대방, 해시, 시각, 비고) — Fee = gasPrice × gasUsed
        let liquidity = "스왑(UNI-V2→SNTL,ETH)";
        let expected = [
            (
                Direction::Out,
                "ETH",
                0.0,
                Some(0.000_676_959_994_644_48),
                ROUTER,
                REMOVE,
                1_791_529_079,
                liquidity.to_string(),
            ),
            (
                Direction::Out,
                "UNI-V2",
                116_189.500_386_222_5,
                None,
                PAIR,
                REMOVE,
                1_791_529_079,
                format!("{liquidity}, ERC-20({PAIR})"),
            ),
            (
                Direction::In,
                "SNTL",
                19_284_228_907.870_16,
                None,
                ROUTER,
                REMOVE,
                1_791_529_079,
                format!("{liquidity}, {SNTL}"),
            ),
            (
                Direction::In,
                "ETH",
                0.700_632_163_500_765,
                None,
                ROUTER,
                REMOVE,
                1_791_529_079,
                format!("{liquidity}, 내부 트랜잭션"),
            ),
            // 실패 거래는 수수료만 — 토큰·내부 행이 없어 스왑으로 묶이지 않는다
            (
                Direction::Out,
                "ETH",
                0.0,
                Some(0.000_015_114_080_134_503),
                ROUTER,
                FAILED,
                1_791_529_091,
                "실패".to_string(),
            ),
            (
                Direction::Out,
                "ETH",
                0.0,
                Some(0.000_013_347_309_444_168),
                ROUTER,
                SWAP,
                1_791_529_103,
                "스왑(SNTL→ETH)".to_string(),
            ),
            (
                Direction::Out,
                "SNTL",
                1_928_422_890.787_016,
                None,
                PAIR,
                SWAP,
                1_791_529_103,
                format!("스왑(SNTL→ETH), {SNTL}"),
            ),
            (
                Direction::In,
                "ETH",
                0.000_057_788_651_726_21,
                None,
                ROUTER,
                SWAP,
                1_791_529_103,
                "스왑(SNTL→ETH), 내부 트랜잭션".to_string(),
            ),
        ];
        assert_eq!(r.len(), expected.len());
        for (x, (direction, asset, amount, fee, counterparty, hash, time, note)) in
            r.iter().zip(expected)
        {
            assert_eq!(x.direction, direction, "{hash} {asset}");
            assert_eq!(x.asset, asset, "{hash}");
            assert!(close(x.amount, amount), "{hash} {asset}: {}", x.amount);
            assert_eq!(x.fee.is_some(), fee.is_some(), "{hash} {asset}");
            assert!(
                close(x.fee.unwrap_or(0.0), fee.unwrap_or(0.0)),
                "{hash} {asset}: {:?}",
                x.fee
            );
            // 표시 주소는 EIP-55 체크섬 표기라 대소문자 무시 비교
            let (own, other) = match direction {
                Direction::In => (&x.to, &x.from),
                Direction::Out => (&x.from, &x.to),
            };
            assert!(own.as_deref().unwrap().eq_ignore_ascii_case(FIXTURE_WALLET));
            assert!(
                other.as_deref().unwrap().eq_ignore_ascii_case(counterparty),
                "{hash} {asset}"
            );
            assert_eq!(x.hash, hash);
            assert_eq!(x.time.timestamp(), time, "{hash} {asset}");
            assert_eq!(x.chain, "mainnet");
            assert_eq!(x.note, note);
        }
    }
}
