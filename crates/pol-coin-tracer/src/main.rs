use alloy_chains::Chain;
use alloy_primitives::{Address, TxHash};
use chrono::{NaiveDate, TimeZone};
use clap::Parser;
use foundry_block_explorers::Client;
use pol_coin_core::settings::Settings;

/// 암호화폐·토큰 거래 추적 CLI
#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Etherscan API 키
    #[arg(short = 'k', long, env = "ETHERSCAN_API_KEY", hide_env_values = true)]
    api_key: String,

    /// 기준지갑 주소
    #[arg(short = 'w', long, env = "WALLET_ADDRESS")]
    wallet: Address,

    /// 타겟 트랜잭션 해시 — 지정하면 해당 트랜잭션만 조회
    #[arg(short = 't', long = "tx")]
    tx: Option<TxHash>,

    /// 조회할 체인 (이름 또는 체인 ID, 예: mainnet, polygon, 137)
    #[arg(short = 'c', long, default_value = "mainnet")]
    chain: Chain,

    /// 조회 시작날짜 (포함; setting.toml의 timezone 기준)
    #[arg(long, value_name = "YYYY-MM-DD")]
    from: Option<NaiveDate>,

    /// 조회 종료날짜 (포함; setting.toml의 timezone 기준)
    #[arg(long, value_name = "YYYY-MM-DD")]
    to: Option<NaiveDate>,
}

/// 해당 타임존의 그 날짜 00:00을 UTC 유닉스 초로 변환
fn day_start_utc<Tz: TimeZone>(date: NaiveDate, tz: &Tz) -> Option<i64> {
    let midnight = date.and_hms_opt(0, 0, 0)?;
    Some(tz.from_local_datetime(&midnight).earliest()?.timestamp())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();

    if let (Some(f), Some(t)) = (cli.from, cli.to) {
        if f > t {
            return Err(format!("--from({f})이 --to({t})보다 늦습니다").into());
        }
    }

    // 날짜(표시 타임존) → 내부 UTC 경계. from은 그 날 00:00부터, to는 그 날 끝까지 포함
    let tz = Settings::load("setting.toml")?.timezone;
    let from_ts = cli
        .from
        .map(|d| day_start_utc(d, &tz).ok_or("--from 날짜를 시각으로 변환할 수 없습니다"))
        .transpose()?;
    let to_ts = cli
        .to
        .map(|d| {
            d.succ_opt()
                .and_then(|next| day_start_utc(next, &tz))
                .ok_or("--to 날짜를 시각으로 변환할 수 없습니다")
        })
        .transpose()?;

    let client = Client::new(cli.chain, cli.api_key)?;

    let txs = client.get_transactions(&cli.wallet, None).await?;
    let txs: Vec<_> = if from_ts.is_some() || to_ts.is_some() {
        txs.into_iter()
            .filter(|t| {
                let Ok(ts) = t.time_stamp.parse::<i64>() else {
                    return false;
                };
                from_ts.is_none_or(|f| ts >= f) && to_ts.is_none_or(|e| ts < e)
            })
            .collect()
    } else {
        txs
    };

    match cli.tx {
        Some(target) => match txs.iter().find(|t| t.hash.value() == Some(&target)) {
            Some(t) => println!("타겟 트랜잭션: {t:#?}"),
            None => println!("기준지갑 내역에 타겟 트랜잭션 {target} 이(가) 없음"),
        },
        None => println!("트랜잭션 {}건", txs.len()),
    }
    Ok(())
}
