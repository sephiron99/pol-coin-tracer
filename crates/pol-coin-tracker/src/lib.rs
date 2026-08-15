//! 자금 흐름 추적 workflow — CLI와 GUI가 함께 사용하는 실행 API

pub mod trace;

use std::path::PathBuf;

use chrono::{NaiveDate, Utc};
use pol_coin_core::{
    provider::{Error, detect_chain, make_adapter},
    settings::{Settings, day_start_utc},
    value_usd::PriceBook,
    xlsx,
};
use trace::{TraceParams, trace};

/// 자금 흐름 추적에 필요한 입력. CLI 인자와 GUI 입력을 같은 형태로 정규화한다.
pub struct TrackerOptions {
    pub api_key: Option<String>,
    pub wallet: String,
    pub asset: String,
    pub tx: Option<String>,
    pub chain: Option<String>,
    pub from: NaiveDate,
    pub to: Option<NaiveDate>,
    pub depth: u32,
    pub max_children: usize,
    pub max_wallets: usize,
    pub output: Option<PathBuf>,
}

/// 자금 추적 실행 결과. 호출자는 메시지를 콘솔이나 GUI 출력 영역에 표시한다.
pub struct TrackerReport {
    pub messages: Vec<String>,
    pub output: PathBuf,
    pub row_count: usize,
}

impl std::fmt::Display for TrackerReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.messages.join("\n"))
    }
}

pub async fn run(options: TrackerOptions) -> Result<TrackerReport, Error> {
    let tz = Settings::load("setting.toml")?.timezone;
    let today = Utc::now().with_timezone(&tz).date_naive();
    let to = options.to.unwrap_or(today);
    if options.from > to {
        return Err(format!("--from({})이 --to({to})보다 늦습니다", options.from).into());
    }
    let from_ts =
        day_start_utc(options.from, &tz).ok_or("--from 날짜를 시각으로 변환할 수 없습니다")?;
    let to_ts = to
        .succ_opt()
        .and_then(|next| day_start_utc(next, &tz))
        .ok_or("--to 날짜를 시각으로 변환할 수 없습니다")?;

    let mut messages = Vec::new();
    let chain_arg = match &options.chain {
        Some(chain) => chain.clone(),
        None => {
            let detected = detect_chain(&options.wallet);
            messages.push(format!("체인 미지정 — 주소 형식으로 {detected} 추정"));
            detected.to_string()
        }
    };
    let adapter = make_adapter(&chain_arg, options.api_key.clone())?;
    let params = TraceParams {
        asset: options.asset.clone(),
        root_tx: options.tx.clone(),
        from_ts,
        to_ts,
        max_depth: options.depth,
        max_children: options.max_children,
        max_wallets: options.max_wallets,
    };
    let rows = trace(&adapter, &options.wallet, &params).await?;

    let max_depth_seen = rows
        .iter()
        .map(|(id, _)| id.split('-').count())
        .max()
        .unwrap_or(0);
    messages.push(format!(
        "{} {}건 추적 (트리 깊이 {}/{}, 기간 {}~{to})",
        options.asset,
        rows.len(),
        max_depth_seen,
        options.depth,
        options.from
    ));

    let output = options.output.unwrap_or_else(|| {
        let head = options.wallet.get(..10).unwrap_or(&options.wallet);
        format!("track_{head}_{}.xlsx", options.asset).into()
    });
    let refs: Vec<&pol_coin_core::record::TransferRecord> =
        rows.iter().map(|(_, record)| record).collect();
    let prices = PriceBook::for_records(&refs).await;
    let chain_name = refs
        .first()
        .map(|record| record.chain.clone())
        .unwrap_or(chain_arg);
    xlsx::write_trace(
        &output,
        &options.wallet,
        &options.asset,
        &chain_name,
        &rows,
        tz,
        &prices,
    )?;
    messages.push(format!("{}건을 {}에 저장", rows.len(), output.display()));

    Ok(TrackerReport {
        row_count: rows.len(),
        output,
        messages,
    })
}
