mod trace;

use chrono::{NaiveDate, Utc};
use clap::Parser;
use pol_coin_core::{
    provider::{detect_chain, make_adapter},
    settings::{Settings, day_start_utc},
    value_usd::PriceBook,
    xlsx,
};
use trace::{TraceParams, trace};

/// 특정 자산이 루트 지갑에서 분산되는 경로를 트리로 추적하는 CLI
#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Etherscan API 키 (EVM 체인 필수, bitcoin·solana·xrp는 불필요)
    #[arg(short = 'k', long, env = "ETHERSCAN_API_KEY", hide_env_values = true)]
    api_key: Option<String>,

    /// 추적 루트 지갑 주소
    #[arg(short = 'w', long, env = "WALLET_ADDRESS")]
    wallet: String,

    /// 추적할 자산 심볼 (예: ETH, USDT, BTC)
    #[arg(short = 'a', long)]
    asset: String,

    /// 루트 유출을 이 트랜잭션 해시의 전송만으로 한정
    #[arg(short = 't', long = "tx")]
    tx: Option<String>,

    /// 조회할 체인: EVM 이름/체인 ID, bitcoin, solana, xrp. 생략 시 주소 형식으로 추정
    #[arg(short = 'c', long)]
    chain: Option<String>,

    /// 추적 시작날짜 (포함; setting.toml의 timezone 기준)
    #[arg(long, value_name = "YYYY-MM-DD")]
    from: NaiveDate,

    /// 추적 종료날짜 (포함. 기본: 실행일)
    #[arg(long, value_name = "YYYY-MM-DD")]
    to: Option<NaiveDate>,

    /// 최대 추적 깊이
    #[arg(long, default_value_t = 5)]
    depth: u32,

    /// 노드당 자식 상한 (금액 상위 순, 초과분은 비고에 표기)
    #[arg(long, default_value_t = 10)]
    max_children: usize,

    /// 총 조회 지갑 상한 (API 사용량 보호)
    #[arg(long, default_value_t = 100)]
    max_wallets: usize,

    /// xlsx 저장 경로 (기본: trace_<지갑앞8자>_<자산>.xlsx)
    #[arg(short = 'o', long, value_name = "FILE")]
    output: Option<std::path::PathBuf>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();

    let tz = Settings::load("setting.toml")?.timezone;
    let today = Utc::now().with_timezone(&tz).date_naive();
    let to = cli.to.unwrap_or(today);
    if cli.from > to {
        return Err(format!("--from({})이 --to({to})보다 늦습니다", cli.from).into());
    }
    let from_ts =
        day_start_utc(cli.from, &tz).ok_or("--from 날짜를 시각으로 변환할 수 없습니다")?;
    let to_ts = to
        .succ_opt()
        .and_then(|next| day_start_utc(next, &tz))
        .ok_or("--to 날짜를 시각으로 변환할 수 없습니다")?;

    let chain_arg = match &cli.chain {
        Some(chain) => chain.clone(),
        None => {
            let detected = detect_chain(&cli.wallet);
            eprintln!("체인 미지정 — 주소 형식으로 {detected} 추정");
            detected.to_string()
        }
    };
    let adapter = make_adapter(&chain_arg, cli.api_key.clone())?;

    let params = TraceParams {
        asset: cli.asset.clone(),
        root_tx: cli.tx.clone(),
        from_ts,
        to_ts,
        max_depth: cli.depth,
        max_children: cli.max_children,
        max_wallets: cli.max_wallets,
    };
    let rows = trace(&adapter, &cli.wallet, &params).await?;

    let max_depth_seen = rows.iter().map(|(id, _)| id.split('-').count()).max().unwrap_or(0);
    println!(
        "{} {}건 추적 (트리 깊이 {}/{}, 기간 {}~{to})",
        cli.asset,
        rows.len(),
        max_depth_seen,
        cli.depth,
        cli.from
    );

    let path = cli.output.clone().unwrap_or_else(|| {
        let head = cli.wallet.get(..10).unwrap_or(&cli.wallet);
        format!("track_{head}_{}.xlsx", cli.asset).into()
    });
    let refs: Vec<&pol_coin_core::record::TransferRecord> =
        rows.iter().map(|(_, r)| r).collect();
    let prices = PriceBook::for_records(&refs).await;
    let chain_name = refs
        .first()
        .map(|r| r.chain.clone())
        .unwrap_or(chain_arg);
    xlsx::write_trace(&path, &cli.wallet, &cli.asset, &chain_name, &rows, tz, &prices)?;
    println!("{}건을 {}에 저장", rows.len(), path.display());
    Ok(())
}
