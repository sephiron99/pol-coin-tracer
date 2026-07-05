//! 조회 결과를 CLAUDE.md 결과물 스펙(17컬럼)의 xlsx 파일로 출력

use std::path::Path;

use alloy_chains::Chain;
use alloy_primitives::{
    Address,
    utils::{format_ether, format_units},
};
use chrono::{DateTime, TimeZone, Utc};
use chrono_tz::Tz;
use pol_coin_core::value_usd::PriceBook;
use rust_xlsxwriter::{Format, Workbook};

use crate::record::Record;

/// 헤더 (CLAUDE.md 결과물 xlsx 예시와 동일 순서)
const HEADERS: [&str; 17] = [
    "일련번호",
    "종류(입금 or 출금)",
    "기준지갑주소",
    "지갑명의자",
    "출금한지갑주소",
    "출금한지갑명의자",
    "입금한지갑주소",
    "입금한지갑명의자",
    "거래날짜",
    "거래시간",
    "코인/토큰종류",
    "수량",
    "KRW가치",
    "블록체인이름",
    "Fee",
    "tx hash",
    "비고",
];

/// wei 표기를 사람이 읽는 코인 단위로. 소수점 뒤 불필요한 0 제거
fn trim_ether(wei_formatted: String) -> String {
    let s = wei_formatted.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() { "0".into() } else { s.into() }
}

/// 내부 UTC 유닉스 초 → 표시 타임존의 (거래날짜, 거래시간)
fn local_date_time(ts_str: &str, tz: Tz) -> (String, String) {
    ts_str
        .parse::<i64>()
        .ok()
        .and_then(|ts| Utc.timestamp_opt(ts, 0).single())
        .map(|dt| {
            let local = dt.with_timezone(&tz);
            (
                local.format("%Y-%m-%d").to_string(),
                local.format("%H:%M:%S").to_string(),
            )
        })
        .unwrap_or_default()
}

/// 레코드 하나 → 일련번호를 제외한 16개 셀.
/// 지갑명의자·KRW가치는 아직 데이터 소스가 없어 빈 칸 (KRW는 가격 조회 구현 후 채움)
fn cells(record: &Record, wallet: Address, coin: &str, chain_name: &str, tz: Tz) -> [String; 16] {
    match record {
        Record::Normal(tx) => {
            let from = tx.from.value().copied();
            let kind = if from == Some(wallet) { "출금" } else { "입금" };
            let (date, time) = local_date_time(&tx.time_stamp, tz);
            let fee = tx
                .gas_price
                .map(|p| trim_ether(format_ether(p * tx.gas_used)))
                .unwrap_or_default();
            let mut notes = Vec::new();
            if tx.is_error != "0" {
                notes.push("실패");
            }
            if tx.to.is_none() {
                notes.push("컨트랙트 생성");
            }
            [
                kind.to_string(),
                wallet.to_string(),
                String::new(), // 지갑명의자
                from.map(|a| a.to_string()).unwrap_or_default(),
                String::new(), // 출금한지갑명의자
                tx.to.map(|a| a.to_string()).unwrap_or_default(),
                String::new(), // 입금한지갑명의자
                date,
                time,
                coin.to_string(),
                trim_ether(format_ether(tx.value)),
                String::new(), // KRW가치
                chain_name.to_string(),
                fee,
                tx.hash.value().map(|h| h.to_string()).unwrap_or_default(),
                notes.join(", "),
            ]
        }
        Record::Erc20(ev) => {
            let kind = if ev.from == wallet { "출금" } else { "입금" };
            let (date, time) = local_date_time(&ev.time_stamp, tz);
            let decimals: u8 = ev.token_decimal.parse().unwrap_or(18);
            let amount = format_units(ev.value, decimals)
                .map(trim_ether)
                .unwrap_or_else(|_| ev.value.to_string());
            [
                kind.to_string(),
                wallet.to_string(),
                String::new(),
                ev.from.to_string(),
                String::new(),
                ev.to.map(|a| a.to_string()).unwrap_or_default(),
                String::new(),
                date,
                time,
                ev.token_symbol.clone(),
                amount,
                String::new(),
                chain_name.to_string(),
                // Fee는 같은 해시의 일반 트랜잭션 행에 이미 기재되므로 중복 방지를 위해 빈 칸
                String::new(),
                ev.hash.to_string(),
                format!("ERC-20({})", ev.contract_address),
            ]
        }
    }
}

/// KRW가치 컬럼의 시트 상 위치 (0-based)
const KRW_COL: u16 = 12;

/// 레코드 목록을 xlsx로 저장. KRW가치는 시세 테이블에서 계산해 숫자 셀로 기재
pub fn write(
    path: &Path,
    records: &[&Record],
    wallet: Address,
    chain: Chain,
    tz: Tz,
    prices: &PriceBook,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet().set_name("거래내역")?;
    let bold = Format::new().set_bold();
    let krw_fmt = Format::new().set_num_format("#,##0");

    for (col, h) in HEADERS.iter().enumerate() {
        sheet.write_with_format(0, col as u16, *h, &bold)?;
    }

    let coin = chain
        .named()
        .and_then(|c| c.native_currency_symbol())
        .unwrap_or("");
    let chain_name = chain.to_string();

    // 재가공 편의를 위해 컬럼별 셀 형식을 단일화: 일련번호·수량·KRW가치·Fee는 숫자 셀,
    // 나머지는 텍스트 셀. 값이 없으면 빈 셀로 남김 (cells() 배열 idx → 시트 col = idx+1)
    const AMOUNT_IDX: usize = 10;
    const FEE_IDX: usize = 13;

    for (i, record) in records.iter().enumerate() {
        let row = (i + 1) as u32;
        sheet.write(row, 0, row)?; // 일련번호는 숫자 셀
        let c = cells(record, wallet, coin, &chain_name, tz);
        for (col, cell) in c.iter().enumerate() {
            if col == AMOUNT_IDX || col == FEE_IDX {
                if let Ok(v) = cell.parse::<f64>() {
                    sheet.write_number(row, (col + 1) as u16, v)?;
                }
            } else {
                sheet.write(row, (col + 1) as u16, cell.as_str())?;
            }
        }

        // KRW가치 = 수량 × 그 UTC 날짜의 USD 시세 × USD/KRW 환율. 시세 없으면 빈 칸 유지
        let symbol = &c[9];
        if let (Ok(amount), Some(ts)) = (c[10].parse::<f64>(), record.timestamp()) {
            if let Some(krw) = DateTime::from_timestamp(ts, 0)
                .and_then(|dt| prices.krw_value(symbol, dt.date_naive(), amount))
            {
                sheet.write_number_with_format(row, KRW_COL, krw.round(), &krw_fmt)?;
            }
        }
    }

    write_manual(&mut workbook)?;
    workbook.save(path)?;
    Ok(())
}

/// '설명서' 시트: 컬럼 의미·기재 규칙·시세 산정 방식
fn write_manual(workbook: &mut Workbook) -> Result<(), rust_xlsxwriter::XlsxError> {
    let sheet = workbook.add_worksheet().set_name("설명서")?;
    let bold = Format::new().set_bold();
    sheet.set_column_width(0, 22)?;
    sheet.set_column_width(1, 110)?;

    // (항목, 설명) — 설명이 비어 있으면 구역 제목으로 취급해 볼드 처리
    let rows: &[(&str, &str)] = &[
        ("개요", ""),
        (
            "거래내역 시트",
            "기준지갑의 일반 트랜잭션과 ERC-20 토큰 전송을 시간순으로 병합한 내역. \
             한 트랜잭션에서 여러 전송이 일어나면(스왑 등) 같은 tx hash의 행이 여러 개 생긴다",
        ),
        ("", ""),
        ("컬럼 설명", ""),
        ("일련번호", "행 번호 (숫자)"),
        ("종류(입금 or 출금)", "기준지갑이 보낸 쪽이면 출금, 받은 쪽이면 입금"),
        ("기준지갑주소", "조회 대상 지갑 주소"),
        ("지갑명의자", "기준지갑 명의자 — 아직 데이터 소스가 없어 빈 칸"),
        ("출금한지갑주소/명의자", "자산이 나간 지갑. 종류=출금이면 기준지갑의 정보가 들어감"),
        ("입금한지갑주소/명의자", "자산이 들어온 지갑. 종류=입금이면 기준지갑의 정보가 들어감"),
        (
            "거래날짜/거래시간",
            "setting.toml의 timezone 기준 표시 (기본 KST). 내부 처리는 UTC",
        ),
        (
            "코인/토큰종류",
            "네이티브 코인 또는 ERC-20 토큰 심볼. 심볼은 위조될 수 있으므로 토큰은 비고의 컨트랙트 주소로 확인",
        ),
        ("수량", "코인/토큰 단위 수량 (숫자, f64 근사 — 15유효자리 초과분은 반올림)"),
        (
            "KRW가치",
            "수량 × 거래일(UTC) USD 종가 × 당일 USD/KRW 환율 (숫자). 시세 없는 토큰(미상장·스캠)은 빈 칸",
        ),
        ("블록체인이름", "조회한 체인 (예: mainnet)"),
        (
            "Fee",
            "가스비 = gas_price × gas_used, 네이티브 코인 단위 (숫자). \
             같은 해시의 ERC-20 행은 중복 집계 방지를 위해 빈 칸",
        ),
        ("tx hash", "트랜잭션 해시"),
        ("비고", "실패 / 컨트랙트 생성 / ERC-20(토큰 컨트랙트 주소)"),
        ("", ""),
        ("산정·형식 규칙", ""),
        (
            "KRW 시세 출처",
            "USD 시세: Binance 공개 일봉 종가(USDT 마켓 근사, USDT는 1 USD로 간주). \
             환율: ECB 고시(Frankfurter), 주말·공휴일은 직전 영업일 환율",
        ),
        (
            "셀 형식",
            "일련번호·수량·KRW가치·Fee는 숫자 셀, 나머지는 텍스트 셀. 값이 없으면 빈 셀 — 한 컬럼에 형식을 섞지 않음",
        ),
    ];
    for (row, (name, desc)) in rows.iter().enumerate() {
        let row = row as u32;
        if desc.is_empty() {
            sheet.write_with_format(row, 0, *name, &bold)?;
        } else {
            sheet.write(row, 0, *name)?;
            sheet.write(row, 1, *desc)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::trim_ether;

    #[test]
    fn trim_ether_removes_trailing_zeros() {
        assert_eq!(trim_ether("0.000700000000000000".into()), "0.0007");
        assert_eq!(trim_ether("5.000000000000000000".into()), "5");
        assert_eq!(trim_ether("0.000000000000000000".into()), "0");
        assert_eq!(trim_ether("1.050000000000000000".into()), "1.05");
    }
}
