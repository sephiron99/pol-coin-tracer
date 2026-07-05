mod record;
mod xlsx;

use alloy_chains::Chain;
use alloy_primitives::{Address, TxHash};
use chrono::{NaiveDate, TimeZone, Utc};
use clap::Parser;
use foundry_block_explorers::{Client, account::TokenQueryOption};
use pol_coin_core::{settings::Settings, value_usd::PriceBook};
use record::Record;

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

    /// 조회 시작날짜 (포함; setting.toml의 timezone 기준. 기본: 실행일)
    #[arg(long, value_name = "YYYY-MM-DD")]
    from: Option<NaiveDate>,

    /// 조회 종료날짜 (포함; setting.toml의 timezone 기준. 기본: 실행일)
    #[arg(long, value_name = "YYYY-MM-DD")]
    to: Option<NaiveDate>,

    /// 조회 결과를 저장할 xlsx 파일 경로 (기본: <지갑앞8자>_<시작일>_<종료일>.xlsx)
    #[arg(short = 'o', long, value_name = "FILE")]
    output: Option<std::path::PathBuf>,
}

/// 해당 타임존의 그 날짜 00:00을 UTC 유닉스 초로 변환
fn day_start_utc<Tz: TimeZone>(date: NaiveDate, tz: &Tz) -> Option<i64> {
    let midnight = date.and_hms_opt(0, 0, 0)?;
    Some(tz.from_local_datetime(&midnight).earliest()?.timestamp())
}

/// KRW가치 계산용 시세 테이블 조회. 실패해도 내보내기는 계속하고 KRW만 빈 칸으로 둠
async fn fetch_prices(selected: &[&Record], chain: Chain) -> PriceBook {
    let native = chain
        .named()
        .and_then(|c| c.native_currency_symbol())
        .unwrap_or("");
    let mut symbols = std::collections::BTreeSet::new();
    for r in selected {
        match r {
            Record::Normal(_) if !native.is_empty() => {
                symbols.insert(native.to_string());
            }
            Record::Erc20(e) => {
                symbols.insert(e.token_symbol.clone());
            }
            _ => {}
        }
    }

    let times: Vec<i64> = selected.iter().filter_map(|r| r.timestamp()).collect();
    let (Some(&min), Some(&max)) = (times.iter().min(), times.iter().max()) else {
        return PriceBook::default();
    };
    let to_date = |ts| chrono::DateTime::from_timestamp(ts, 0).map(|dt| dt.date_naive());
    let (Some(from), Some(to)) = (to_date(min), to_date(max)) else {
        return PriceBook::default();
    };

    let symbols: Vec<String> = symbols.into_iter().collect();
    match PriceBook::fetch(&symbols, from, to).await {
        Ok(prices) => prices,
        Err(e) => {
            eprintln!("경고: 시세 조회 실패({e}) — KRW가치는 빈 칸으로 둠");
            PriceBook::default()
        }
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();

    // 날짜(표시 타임존) → 내부 UTC 경계. from은 그 날 00:00부터, to는 그 날 끝까지 포함.
    // 둘 다 생략하면 실행 당일 하루만 조회
    let tz = Settings::load("setting.toml")?.timezone;
    let today = Utc::now().with_timezone(&tz).date_naive();
    let from = cli.from.unwrap_or(today);
    let to = cli.to.unwrap_or(today);
    if from > to {
        return Err(format!("--from({from})이 --to({to})보다 늦습니다").into());
    }
    let from_ts = day_start_utc(from, &tz).ok_or("--from 날짜를 시각으로 변환할 수 없습니다")?;
    let to_ts = to
        .succ_opt()
        .and_then(|next| day_start_utc(next, &tz))
        .ok_or("--to 날짜를 시각으로 변환할 수 없습니다")?;

    let client = Client::new(cli.chain, cli.api_key)?;

    let normals = client.get_transactions(&cli.wallet, None).await?;
    let erc20s = client
        .get_erc20_token_transfer_events(TokenQueryOption::ByAddress(cli.wallet), None)
        .await?;

    // 일반 트랜잭션과 ERC-20 전송을 시간순으로 병합.
    // 같은 시각이면 안정 정렬 덕분에 일반 트랜잭션(수수료 행)이 토큰 전송보다 앞에 옴
    let mut records: Vec<Record> = normals
        .into_iter()
        .map(Record::Normal)
        .chain(erc20s.into_iter().map(Record::Erc20))
        .collect();
    records.sort_by_key(|r| r.timestamp().unwrap_or(i64::MIN));

    records.retain(|r| {
        let Some(ts) = r.timestamp() else { return false };
        ts >= from_ts && ts < to_ts
    });

    // 최종 대상: 타겟 트랜잭션이 지정되면 그 해시의 레코드들만(일반+토큰 전송), 아니면 전체
    let selected: Vec<_> = match cli.tx {
        Some(target) => records.iter().filter(|r| r.hash() == Some(target)).collect(),
        None => records.iter().collect(),
    };

    match cli.tx {
        Some(target) if selected.is_empty() => {
            println!("기준지갑 내역에 타겟 트랜잭션 {target} 이(가) 없음")
        }
        Some(_) => {
            for r in &selected {
                println!("타겟 트랜잭션: {r:#?}");
            }
        }
        None => {
            let erc20 = selected
                .iter()
                .filter(|r| matches!(r, Record::Erc20(_)))
                .count();
            println!(
                "총 {}건 (일반 트랜잭션 {}건, ERC-20 전송 {}건)",
                selected.len(),
                selected.len() - erc20,
                erc20
            );
        }
    }

    // xlsx는 항상 저장. 경로를 지정하지 않으면 지갑·조회기간으로 파일명 자동 생성
    let path = cli.output.unwrap_or_else(|| {
        let wallet = cli.wallet.to_string();
        format!("{}_{from}_{to}.xlsx", &wallet[..10]).into()
    });
    let prices = fetch_prices(&selected, cli.chain).await;
    xlsx::write(&path, &selected, cli.wallet, cli.chain, tz, &prices)?;
    println!("{}건을 {}에 저장", selected.len(), path.display());
    Ok(())
}
