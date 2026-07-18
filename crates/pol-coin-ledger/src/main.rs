use chrono::{NaiveDate, Utc};
use clap::Parser;
use pol_coin_core::{
    provider::{ChainAdapter, detect_chain, make_adapter},
    record::{Direction, TransferRecord, annotate_balances, annotate_balances_anchored, annotate_swaps},
    settings::{Settings, day_start_utc},
    value_usd::PriceBook,
    xlsx,
};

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

    let chain_arg = match &cli.chain {
        Some(chain) => chain.clone(),
        None => {
            let detected = detect_chain(&cli.wallet);
            eprintln!("체인 미지정 — 주소 형식으로 {detected} 추정");
            detected.to_string()
        }
    };
    let adapter = make_adapter(&chain_arg, cli.api_key.clone())?;
    // 잔고는 누적값이라 조회 창 이전 이력까지 받아 계산한 뒤, 표시만 창으로 자른다
    let mut records = adapter
        .fetch_transfers_between(&cli.wallet, 0, to_ts)
        .await?;
    annotate_swaps(&mut records);
    annotate_balances(&mut records);
    // 음수 잔고 = 과거 이력 누락 신호(조회 상한 초과 등).
    // 어댑터가 온체인 현재 잔고를 줄 수 있으면(tron·ton) 그걸 닻으로 뒤에서 역산해 보정
    if records.iter().any(|r| r.balance.is_some_and(|b| b < 0.0)) {
        let anchors = adapter
            .fetch_current_balances(&cli.wallet)
            .await
            .unwrap_or_default();
        if anchors.is_empty() {
            eprintln!(
                "경고: 잔고가 음수인 행이 있습니다 — 이력 일부가 누락됐을 수 있습니다\
                 (EVM 내부 트랜잭션 미반영, 또는 조회 상한 초과)"
            );
        } else {
            annotate_balances_anchored(&mut records, &anchors);
            eprintln!(
                "잔고를 온체인 현재 잔고 기준으로 역산해 보정했습니다(과거 이력 잘림) — \
                 조회 종료일 이후의 거래는 반영되지 않아 오차가 있을 수 있습니다"
            );
        }
    }
    records.retain(|r| {
        let ts = r.time.timestamp();
        ts >= from_ts && ts < to_ts
    });

    // 최종 대상: 타겟 트랜잭션이 지정되면 그 해시의 레코드들만(수수료 행+토큰 행), 아니면 전체
    let selected: Vec<&TransferRecord> = match &cli.tx {
        Some(target) => records
            .iter()
            .filter(|r| r.hash.eq_ignore_ascii_case(target))
            .collect(),
        None => records.iter().collect(),
    };

    match &cli.tx {
        Some(target) if selected.is_empty() => {
            println!("기준지갑 내역에 타겟 트랜잭션 {target} 이(가) 없음 (조회기간 {from}~{to})")
        }
        Some(_) => {
            for r in &selected {
                println!("타겟 트랜잭션: {r:#?}");
            }
        }
        None => {
            let incoming = selected
                .iter()
                .filter(|r| r.direction == Direction::In)
                .count();
            println!(
                "총 {}건 (입금 {}건, 출금 {}건) — 조회기간 {from}~{to}",
                selected.len(),
                incoming,
                selected.len() - incoming
            );
        }
    }

    // xlsx는 항상 저장. 경로를 지정하지 않으면 지갑·조회기간으로 파일명 자동 생성
    let path = cli.output.clone().unwrap_or_else(|| {
        let head = cli.wallet.get(..10).unwrap_or(&cli.wallet);
        format!("{head}_{from}_{to}.xlsx").into()
    });
    let prices = PriceBook::for_records(&selected).await;
    xlsx::write(&path, &selected, tz, &prices)?;
    println!("{}건을 {}에 저장", selected.len(), path.display());
    Ok(())
}
