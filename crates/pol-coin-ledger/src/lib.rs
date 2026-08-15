//! 거래내역 조회 workflow — CLI와 GUI가 함께 사용하는 실행 API

use std::path::PathBuf;

use chrono::{NaiveDate, Utc};
use pol_coin_core::{
    provider::{ChainAdapter, Error, detect_chain, make_adapter},
    record::{
        Direction, TransferRecord, annotate_balances, annotate_balances_anchored, annotate_swaps,
    },
    settings::{Settings, day_start_utc},
    value_usd::PriceBook,
    xlsx,
};

/// 거래내역 조회에 필요한 입력. CLI 인자와 GUI 입력을 같은 형태로 정규화한다.
pub struct LedgerOptions {
    pub api_key: Option<String>,
    pub wallet: String,
    pub tx: Option<String>,
    pub chain: Option<String>,
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
    pub output: Option<PathBuf>,
}

/// 거래내역 실행 결과. 호출자는 메시지를 콘솔이나 GUI 출력 영역에 표시한다.
pub struct LedgerReport {
    pub messages: Vec<String>,
    pub output: PathBuf,
    pub record_count: usize,
}

impl std::fmt::Display for LedgerReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.messages.join("\n"))
    }
}

pub async fn run(options: LedgerOptions) -> Result<LedgerReport, Error> {
    let tz = Settings::load("setting.toml")?.timezone;
    let today = Utc::now().with_timezone(&tz).date_naive();
    let from = options.from.unwrap_or(today);
    let to = options.to.unwrap_or(today);
    if from > to {
        return Err(format!("--from({from})이 --to({to})보다 늦습니다").into());
    }
    let from_ts = day_start_utc(from, &tz).ok_or("--from 날짜를 시각으로 변환할 수 없습니다")?;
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

    // 잔고는 누적값이라 조회 창 이전 이력까지 받아 계산한 뒤 표시만 창으로 자른다.
    let mut records = adapter
        .fetch_transfers_between(&options.wallet, 0, to_ts)
        .await?;
    annotate_swaps(&mut records);
    annotate_balances(&mut records);
    if records.iter().any(|r| r.balance.is_some_and(|b| b < 0.0)) {
        let anchors = adapter
            .fetch_current_balances(&options.wallet)
            .await
            .unwrap_or_default();
        if anchors.is_empty() {
            messages.push(
                "경고: 잔고가 음수인 행이 있습니다 — 이력 일부가 누락됐을 수 있습니다\
                 (EVM 내부 트랜잭션 미반영, 또는 조회 상한 초과)"
                    .into(),
            );
        } else {
            annotate_balances_anchored(&mut records, &anchors);
            messages.push(
                "잔고를 온체인 현재 잔고 기준으로 역산해 보정했습니다(과거 이력 잘림) — \
                 조회 종료일 이후의 거래는 반영되지 않아 오차가 있을 수 있습니다"
                    .into(),
            );
        }
    }
    records.retain(|r| {
        let ts = r.time.timestamp();
        ts >= from_ts && ts < to_ts
    });

    let selected: Vec<&TransferRecord> = match &options.tx {
        Some(target) => records
            .iter()
            .filter(|r| r.hash.eq_ignore_ascii_case(target))
            .collect(),
        None => records.iter().collect(),
    };

    match &options.tx {
        Some(target) if selected.is_empty() => messages.push(format!(
            "기준지갑 내역에 타겟 트랜잭션 {target} 이(가) 없음 (조회기간 {from}~{to})"
        )),
        Some(_) => {
            messages.extend(selected.iter().map(|r| format!("타겟 트랜잭션: {r:#?}")));
        }
        None => {
            let incoming = selected
                .iter()
                .filter(|r| r.direction == Direction::In)
                .count();
            messages.push(format!(
                "총 {}건 (입금 {}건, 출금 {}건) — 조회기간 {from}~{to}",
                selected.len(),
                incoming,
                selected.len() - incoming
            ));
        }
    }

    let output = options.output.unwrap_or_else(|| {
        let head = options.wallet.get(..10).unwrap_or(&options.wallet);
        format!("{head}_{from}_{to}.xlsx").into()
    });
    let prices = PriceBook::for_records(&selected).await;
    xlsx::write(&output, &selected, tz, &prices)?;
    messages.push(format!(
        "{}건을 {}에 저장",
        selected.len(),
        output.display()
    ));

    Ok(LedgerReport {
        record_count: selected.len(),
        output,
        messages,
    })
}
