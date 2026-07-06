mod evm;
mod xlsx;

use chrono::{NaiveDate, TimeZone, Utc};
use clap::Parser;
use pol_coin_core::{
    bitcoin::BitcoinAdapter,
    provider::ChainAdapter,
    record::{Direction, TransferRecord, annotate_swaps},
    settings::Settings,
    solana::SolanaAdapter,
    value_usd::PriceBook,
    xrp::XrpAdapter,
};

/// 암호화폐·토큰 거래 추적 CLI
#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Etherscan API 키 (EVM 체인 필수, bitcoin은 불필요)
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

/// 해당 타임존의 그 날짜 00:00을 UTC 유닉스 초로 변환
fn day_start_utc<Tz: TimeZone>(date: NaiveDate, tz: &Tz) -> Option<i64> {
    let midnight = date.and_hms_opt(0, 0, 0)?;
    Some(tz.from_local_datetime(&midnight).earliest()?.timestamp())
}

/// --chain 미지정 시 주소 형식으로 체인 추정. 형식이 서로 겹치지 않는 규칙만 사용:
/// EVM은 0x+40hex, 비트코인 Base58은 25~35자(1…/3…)·bech32는 bc1…,
/// 솔라나 pubkey는 Base58 36~44자(비트코인보다 길다)
fn detect_chain(wallet: &str) -> &'static str {
    let is_base58 = |s: &str| {
        s.chars()
            .all(|c| c.is_ascii_alphanumeric() && !matches!(c, '0' | 'O' | 'I' | 'l'))
    };
    let btc_legacy = (wallet.starts_with('1') || wallet.starts_with('3'))
        && (25..=35).contains(&wallet.len())
        && is_base58(wallet);
    let btc_bech32 = wallet.starts_with("bc1")
        && (14..=74).contains(&wallet.len())
        && wallet.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    let xrp = wallet.starts_with('r') && (25..=35).contains(&wallet.len()) && is_base58(wallet);
    let solana = (36..=44).contains(&wallet.len()) && is_base58(wallet);
    if btc_legacy || btc_bech32 {
        "bitcoin"
    } else if xrp {
        "xrp"
    } else if solana {
        "solana"
    } else {
        "mainnet"
    }
}

/// 체인 어댑터 선택. bitcoin 외에는 EVM(Etherscan V2)으로 해석
async fn fetch_records(cli: &Cli) -> Result<Vec<TransferRecord>, Box<dyn std::error::Error>> {
    let chain_arg = match &cli.chain {
        Some(chain) => chain.clone(),
        None => {
            let detected = detect_chain(&cli.wallet);
            eprintln!("체인 미지정 — 주소 형식으로 {detected} 추정");
            detected.to_string()
        }
    };

    if matches!(chain_arg.to_ascii_lowercase().as_str(), "bitcoin" | "btc") {
        BitcoinAdapter::new()?.fetch_transfers(&cli.wallet).await
    } else if matches!(chain_arg.to_ascii_lowercase().as_str(), "solana" | "sol") {
        SolanaAdapter::new()?.fetch_transfers(&cli.wallet).await
    } else if matches!(chain_arg.to_ascii_lowercase().as_str(), "xrp" | "xrpl" | "ripple") {
        XrpAdapter::new()?.fetch_transfers(&cli.wallet).await
    } else {
        let chain: alloy_chains::Chain = chain_arg
            .parse()
            .map_err(|_| format!("알 수 없는 체인: {chain_arg}"))?;
        let api_key = cli
            .api_key
            .clone()
            .ok_or("EVM 체인 조회에는 --api-key(env: ETHERSCAN_API_KEY)가 필요합니다")?;
        evm::EvmAdapter::new(chain, api_key)?
            .fetch_transfers(&cli.wallet)
            .await
    }
}

/// KRW가치 계산용 시세 테이블 조회. 실패해도 내보내기는 계속하고 KRW만 빈 칸으로 둠
async fn fetch_prices(selected: &[&TransferRecord]) -> PriceBook {
    let symbols: Vec<String> = selected
        .iter()
        .filter(|r| !r.asset.is_empty())
        .map(|r| r.asset.clone())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();

    let times: Vec<_> = selected.iter().map(|r| r.time.date_naive()).collect();
    let (Some(&from), Some(&to)) = (times.iter().min(), times.iter().max()) else {
        return PriceBook::default();
    };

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

    let mut records = fetch_records(&cli).await?;
    annotate_swaps(&mut records);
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
    let prices = fetch_prices(&selected).await;
    xlsx::write(&path, &selected, &cli.wallet, tz, &prices)?;
    println!("{}건을 {}에 저장", selected.len(), path.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::detect_chain;

    #[test]
    fn detect_chain_from_address_format() {
        // EVM 주소 → mainnet
        assert_eq!(detect_chain("0x1111111111111111111111111111111111111111"), "mainnet");
        // 비트코인: P2SH(3…), legacy(1…), bech32(bc1…)
        assert_eq!(detect_chain("35BpUGMm4Cod9dVWwdTJK1A4RDsCE3zTVC"), "bitcoin");
        assert_eq!(detect_chain("1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa"), "bitcoin");
        assert_eq!(detect_chain("bc1qrdjhf99fap7cpchhf72393ny6tket5tctp46w2"), "bitcoin");
        // 솔라나 pubkey: Base58 36~44자
        assert_eq!(detect_chain("EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v"), "solana");
        // XRP 클래식 주소: r 시작 Base58 25~35자
        assert_eq!(detect_chain("rN7n7otQDd6FczFgLdSqtcsAUxDkw6fzRH"), "xrp");
        // 애매한 입력은 기존 기본값 mainnet 유지
        assert_eq!(detect_chain("hello"), "mainnet");
        assert_eq!(detect_chain("30OIl0000000000000000000000000000"), "mainnet"); // Base58 위반 문자
        // EVM 42자는 솔라나 길이 범위(36~44)에 들지만 '0'이 Base58 위반이라 걸리지 않음
        assert_eq!(detect_chain("0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045"), "mainnet");
    }
}
