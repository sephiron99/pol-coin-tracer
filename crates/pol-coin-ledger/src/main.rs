use chrono::NaiveDate;
use clap::Parser;
use pol_coin_ledger::{LedgerOptions, run};

/// 지갑 거래내역 조회 CLI — 은행 거래내역 형태의 xlsx 원장 출력
#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Etherscan API 키 (EVM 체인 필수, bitcoin·solana·xrp는 불필요)
    #[arg(short = 'k', long, env = "ETHERSCAN_API_KEY", hide_env_values = true)]
    api_key: Option<String>,

    /// 기준지갑 주소 (지정한 체인의 주소 형식)
    #[arg(short = 'w', long, env = "WALLET_ADDRESS")]
    wallet: String,

    /// 타겟 트랜잭션 해시 — 지정하면 해당 트랜잭션만 조회
    #[arg(short = 't', long = "tx")]
    tx: Option<String>,

    /// 조회할 체인: EVM 이름/체인 ID(mainnet, polygon, 137 …), bitcoin, solana, xrp.
    /// 생략 시 주소 형식으로 추정 (0x…→mainnet, 1…/3…/bc1…→bitcoin, r…→xrp, base58 36자 이상→solana)
    #[arg(short = 'c', long)]
    chain: Option<String>,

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

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let report = run(LedgerOptions {
        api_key: cli.api_key,
        wallet: cli.wallet,
        tx: cli.tx,
        chain: cli.chain,
        from: cli.from,
        to: cli.to,
        output: cli.output,
    })
    .await?;
    println!("{report}");
    Ok(())
}
