//! 조회 결과를 CLAUDE.md 결과물 스펙(17컬럼)의 xlsx 파일로 출력

use std::path::Path;

use chrono_tz::Tz;
use pol_coin_core::record::{Direction, TransferRecord};
use pol_coin_core::value_usd::PriceBook;
use rust_xlsxwriter::{Format, Workbook};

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

/// 레코드 목록을 xlsx로 저장.
/// 셀 형식 규칙: 일련번호·수량·KRW가치·Fee는 숫자 셀, 나머지는 텍스트 셀, 값 없으면 빈 셀.
/// 지갑명의자는 아직 데이터 소스가 없어 빈 칸
pub fn write(
    path: &Path,
    records: &[&TransferRecord],
    wallet: &str,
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

    for (i, r) in records.iter().enumerate() {
        let row = (i + 1) as u32;
        let local = r.time.with_timezone(&tz);
        let kind = match r.direction {
            Direction::In => "입금",
            Direction::Out => "출금",
        };

        sheet.write(row, 0, row)?; // 일련번호는 숫자 셀
        sheet.write(row, 1, kind)?;
        sheet.write(row, 2, wallet)?;
        // 3·5·7: 지갑명의자 컬럼들 — 빈 칸
        if let Some(from) = &r.from {
            sheet.write(row, 4, from.as_str())?;
        }
        if let Some(to) = &r.to {
            sheet.write(row, 6, to.as_str())?;
        }
        sheet.write(row, 8, local.format("%Y-%m-%d").to_string())?;
        sheet.write(row, 9, local.format("%H:%M:%S").to_string())?;
        sheet.write(row, 10, r.asset.as_str())?;
        sheet.write_number(row, 11, r.amount)?;
        // KRW가치 = 수량 × 그 UTC 날짜의 USD 시세 × USD/KRW 환율. 시세 없으면 빈 셀
        if let Some(krw) = prices.krw_value(&r.asset, r.time.date_naive(), r.amount) {
            sheet.write_number_with_format(row, 12, krw.round(), &krw_fmt)?;
        }
        sheet.write(row, 13, r.chain.as_str())?;
        if let Some(fee) = r.fee {
            sheet.write_number(row, 14, fee)?;
        }
        sheet.write(row, 15, r.hash.as_str())?;
        if !r.note.is_empty() {
            sheet.write(row, 16, r.note.as_str())?;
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
            "기준지갑의 전송 내역을 시간순으로 정리. EVM 체인은 일반 트랜잭션과 ERC-20 토큰 전송을 병합하며 \
             한 트랜잭션에서 여러 전송이 일어나면(스왑 등) 같은 tx hash의 행이 여러 개 생긴다. \
             비트코인은 트랜잭션별 순유입/순유출을 한 행으로 기록",
        ),
        ("", ""),
        ("컬럼 설명", ""),
        ("일련번호", "행 번호 (숫자)"),
        ("종류(입금 or 출금)", "기준지갑이 보낸 쪽이면 출금, 받은 쪽이면 입금"),
        ("기준지갑주소", "조회 대상 지갑 주소"),
        ("지갑명의자", "기준지갑 명의자 — 아직 데이터 소스가 없어 빈 칸"),
        ("출금한지갑주소/명의자", "자산이 나간 지갑. 종류=출금이면 기준지갑의 정보가 들어감"),
        (
            "입금한지갑주소/명의자",
            "자산이 들어온 지갑. 종류=입금이면 기준지갑의 정보가 들어감. \
             비트코인은 수신처가 여럿일 수 있어 첫 주소만 기재하고 비고에 수신처 수를 남김",
        ),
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
        ("블록체인이름", "조회한 체인 (예: mainnet, polygon, bitcoin)"),
        (
            "Fee",
            "트랜잭션 수수료, 네이티브 코인 단위 (숫자). EVM 토큰 행은 같은 해시의 일반 행에 이미 있어 빈 칸, \
             비트코인은 지갑이 부담한 출금 행에만 기재",
        ),
        ("tx hash", "트랜잭션 해시"),
        (
            "비고",
            "스왑(A→B): 같은 해시 안에 순유출·순유입 자산이 공존하면 자동 표기 / 실패 / 컨트랙트 생성 / \
             토큰 식별자: ERC-20(컨트랙트)·SPL(민트)·IOU(발행자) / 코인베이스·수신처 수(비트코인) / \
             유형(XRP의 Payment 외 트랜잭션)",
        ),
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
