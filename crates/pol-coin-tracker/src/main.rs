use chrono::NaiveDate;
use clap::Parser;
use pol_coin_tracker::{TrackerOptions, run};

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
    let report = run(TrackerOptions {
        api_key: cli.api_key,
        wallet: cli.wallet,
        asset: cli.asset,
        tx: cli.tx,
        chain: cli.chain,
        from: cli.from,
        to: cli.to,
        depth: cli.depth,
        max_children: cli.max_children,
        max_wallets: cli.max_wallets,
        output: cli.output,
    })
    .await?;
    println!("{report}");
    Ok(())
}
