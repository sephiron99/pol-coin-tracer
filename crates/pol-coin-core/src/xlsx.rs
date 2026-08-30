//! 조회 결과를 CLAUDE.md 결과물 스펙(17컬럼)의 xlsx 파일로 출력
//!
//! 진입점 두 개: `write`(거래내역 — 일련번호 숫자 1..n), `write_trace`(자금추적 트리 —
//! 일련번호가 계층 텍스트 "0", "1", "1-1" …로, 셀 형식 규칙의 명시적 예외)

use std::path::Path;

use chrono_tz::Tz;
use rust_xlsxwriter::{Format, Url, Workbook, Worksheet, XlsxError};

use crate::record::{Direction, TransferRecord};
use crate::value_usd::PriceBook;

/// 헤더 (CLAUDE.md 결과물 xlsx 예시와 동일 순서).
/// 기준지갑 정보는 기재 규칙에 따라 보낸/받은지갑 컬럼에 들어간다 (별도 컬럼 없음)
const HEADERS: [&str; 17] = [
    "일련번호",
    "종류(입금 or 출금)",
    "지갑명의자",
    "보낸지갑주소",
    "보낸지갑명의자",
    "받은지갑주소",
    "받은지갑명의자",
    "거래날짜",
    "거래시간",
    "코인/토큰종류",
    "수량",
    "KRW가치",
    "잔고",
    "블록체인이름",
    "Fee",
    "tx hash",
    "비고",
];

fn write_headers(sheet: &mut Worksheet) -> Result<(), XlsxError> {
    let bold = Format::new().set_bold();
    for (col, h) in HEADERS.iter().enumerate() {
        sheet.write_with_format(0, col as u16, *h, &bold)?;
    }
    Ok(())
}

/// 체인 이름 → (주소 페이지 URL 접두, tx 페이지 URL 접두). 모르는 체인은 None
fn explorer_prefixes(chain: &str) -> Option<(String, String)> {
    match chain {
        "bitcoin" => Some((
            "https://mempool.space/address/".into(),
            "https://mempool.space/tx/".into(),
        )),
        "solana" => Some((
            "https://solscan.io/account/".into(),
            "https://solscan.io/tx/".into(),
        )),
        "xrp" => Some((
            "https://xrpscan.com/account/".into(),
            "https://xrpscan.com/tx/".into(),
        )),
        "ton" => Some((
            "https://tonviewer.com/".into(),
            "https://tonviewer.com/transaction/".into(),
        )),
        // Tronscan은 `#` 해시 라우팅이라 Excel이 조각을 문서 내 위치로 해석해 링크가 깨짐 → OKLink
        "tron" => Some((
            "https://www.oklink.com/tron/address/".into(),
            "https://www.oklink.com/tron/tx/".into(),
        )),
        evm => {
            let chain: alloy_chains::Chain = evm.parse().ok()?;
            let (_, base) = chain.named()?.etherscan_urls()?;
            Some((format!("{base}/address/"), format!("{base}/tx/")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::explorer_prefixes;

    #[test]
    fn explorer_prefixes_per_chain() {
        let addr = |c: &str| explorer_prefixes(c).map(|(a, _)| a);
        let tx = |c: &str| explorer_prefixes(c).map(|(_, t)| t);
        assert_eq!(
            addr("mainnet").as_deref(),
            Some("https://etherscan.io/address/")
        );
        assert_eq!(
            tx("polygon").as_deref(),
            Some("https://polygonscan.com/tx/")
        );
        // Excel은 `#` 이후를 문서 내 위치로 해석하므로 탐색기 URL에 조각(#)이 있으면 안 된다
        for chain in ["mainnet", "bitcoin", "solana", "xrp", "tron", "ton"] {
            let (a, t) = explorer_prefixes(chain).unwrap();
            assert!(!a.contains('#') && !t.contains('#'), "{chain} URL에 # 포함");
        }
        assert_eq!(
            addr("bitcoin").as_deref(),
            Some("https://mempool.space/address/")
        );
        assert_eq!(
            addr("solana").as_deref(),
            Some("https://solscan.io/account/")
        );
        assert_eq!(tx("xrp").as_deref(), Some("https://xrpscan.com/tx/"));
        assert_eq!(explorer_prefixes("알수없는체인"), None);
    }
}

/// 값은 그대로 표시하면서 탐색기 링크를 거는 텍스트 셀. 접두가 없으면 일반 텍스트 셀
fn write_linked(
    sheet: &mut Worksheet,
    row: u32,
    col: u16,
    text: &str,
    prefix: Option<&str>,
) -> Result<(), XlsxError> {
    if text.is_empty() {
        return Ok(());
    }
    match prefix {
        Some(p) => {
            sheet.write_url(row, col, Url::new(format!("{p}{text}")).set_text(text))?;
        }
        None => {
            sheet.write(row, col, text)?;
        }
    }
    Ok(())
}

/// 일련번호(0번 컬럼)를 제외한 16개 컬럼 기록.
/// 셀 형식 규칙: 수량·KRW가치·Fee는 숫자 셀, 나머지는 텍스트 셀, 값 없으면 빈 셀.
/// 지갑명의자는 아직 데이터 소스가 없어 빈 칸
fn write_record_cells(
    sheet: &mut Worksheet,
    row: u32,
    r: &TransferRecord,
    tz: Tz,
    prices: &PriceBook,
    krw_fmt: &Format,
) -> Result<(), XlsxError> {
    let local = r.time.with_timezone(&tz);
    let kind = match r.direction {
        Direction::In => "입금",
        Direction::Out => "출금",
    };
    // 주소·해시 셀에는 체인 탐색기 링크 (표시값은 그대로)
    let urls = explorer_prefixes(&r.chain);
    let addr_prefix = urls.as_ref().map(|(a, _)| a.as_str());
    let tx_prefix = urls.as_ref().map(|(_, t)| t.as_str());

    sheet.write(row, 1, kind)?;
    // 2·4·6: 지갑명의자 컬럼들 — 빈 칸
    if let Some(from) = &r.from {
        write_linked(sheet, row, 3, from, addr_prefix)?;
    }
    if let Some(to) = &r.to {
        write_linked(sheet, row, 5, to, addr_prefix)?;
    }
    sheet.write(row, 7, local.format("%Y-%m-%d").to_string())?;
    sheet.write(row, 8, local.format("%H:%M:%S").to_string())?;
    sheet.write(row, 9, r.asset.as_str())?;
    sheet.write_number(row, 10, r.amount)?;
    // KRW가치 = 수량 × 그 UTC 날짜의 USD 시세 × USD/KRW 환율. 시세 없으면 빈 셀
    if let Some(krw) = prices.krw_value(&r.asset, r.time.date_naive(), r.amount) {
        sheet.write_number_with_format(row, 11, krw.round(), krw_fmt)?;
    }
    // 잔고: 그 거래 직후 기준지갑의 해당 자산 잔고 (ledger만 계산, tracker는 빈 셀)
    if let Some(balance) = r.balance {
        sheet.write_number(row, 12, balance)?;
    }
    sheet.write(row, 13, r.chain.as_str())?;
    if let Some(fee) = r.fee {
        sheet.write_number(row, 14, fee)?;
    }
    write_linked(sheet, row, 15, &r.hash, tx_prefix)?;
    if !r.note.is_empty() {
        sheet.write(row, 16, r.note.as_str())?;
    }
    Ok(())
}

/// 거래내역 시트: 일련번호는 숫자 셀 1..n
pub fn write(
    path: &Path,
    records: &[&TransferRecord],
    tz: Tz,
    prices: &PriceBook,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet().set_name("거래내역")?;
    write_headers(sheet)?;
    let krw_fmt = Format::new().set_num_format("#,##0");

    for (i, r) in records.iter().enumerate() {
        let row = (i + 1) as u32;
        sheet.write(row, 0, row)?; // 일련번호는 숫자 셀
        write_record_cells(sheet, row, r, tz, prices, &krw_fmt)?;
    }

    write_manual(&mut workbook)?;
    workbook.save(path)?;
    Ok(())
}

/// 자금추적 트리 시트: 일련번호가 계층 텍스트("0", "1", "1-1" …).
/// 첫 행(0)은 추적 루트 식별용 — 루트 지갑을 보낸지갑주소 컬럼에 기재
pub fn write_trace(
    path: &Path,
    root_wallet: &str,
    asset: &str,
    chain: &str,
    rows: &[(String, TransferRecord)],
    tz: Tz,
    prices: &PriceBook,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet().set_name("자금추적")?;
    write_headers(sheet)?;
    let krw_fmt = Format::new().set_num_format("#,##0");

    // 루트 행: 추적 시작점 식별 (수량·시각 등은 빈 칸)
    sheet.write(1, 0, "0")?;
    let root_addr_prefix = explorer_prefixes(chain);
    write_linked(
        sheet,
        1,
        3,
        root_wallet,
        root_addr_prefix.as_ref().map(|(a, _)| a.as_str()),
    )?;
    sheet.write(1, 9, asset)?;
    sheet.write(1, 13, chain)?;
    sheet.write(1, 16, "추적 루트")?;

    for (i, (id, r)) in rows.iter().enumerate() {
        let row = (i + 2) as u32; // 헤더 + 루트 행 다음부터
        sheet.write(row, 0, id.as_str())?; // 계층 일련번호는 텍스트 셀
        write_record_cells(sheet, row, r, tz, prices, &krw_fmt)?;
    }

    write_manual(&mut workbook)?;
    workbook.save(path)?;
    Ok(())
}

/// '설명서' 시트: 컬럼 의미·기재 규칙·시세 산정 방식
fn write_manual(workbook: &mut Workbook) -> Result<(), XlsxError> {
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
        (
            "자금추적 시트",
            "특정 자산이 루트 지갑에서 나가 분산되는 경로의 트리. 각 행은 부모지갑→자식지갑 전송 하나이며 \
             일련번호가 계층 구조를 나타냄 (루트 0, 직후자식 1·2·3…, 1의 자식 1-1·1-2…)",
        ),
        ("", ""),
        ("컬럼 설명", ""),
        (
            "일련번호",
            "거래내역: 행 번호(숫자). 자금추적: 계층 번호(텍스트) — 셀 형식 규칙의 예외",
        ),
        (
            "종류(입금 or 출금)",
            "기준지갑이 보낸 쪽이면 출금, 받은 쪽이면 입금",
        ),
        (
            "지갑명의자",
            "기준지갑 명의자 — 아직 데이터 소스가 없어 빈 칸",
        ),
        (
            "보낸지갑주소/명의자",
            "자산을 보낸(나간) 지갑. 종류=출금이면 기준지갑의 정보가 들어감",
        ),
        (
            "받은지갑주소/명의자",
            "자산을 받은(들어온) 지갑. 종류=입금이면 기준지갑의 정보가 들어감. \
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
        (
            "수량",
            "코인/토큰 단위 수량 (숫자, f64 근사 — 15유효자리 초과분은 반올림)",
        ),
        (
            "KRW가치",
            "수량 × 거래일(UTC) USD 종가 × 당일 USD/KRW 환율 (숫자). 시세 없는 토큰(미상장·스캠)은 빈 칸",
        ),
        (
            "잔고",
            "그 거래 직후 기준지갑의 해당 자산 잔고 (숫자). 조회 시작일 이전 이력까지 누적해 계산하며 \
             수수료는 네이티브 코인에서 차감. 거래내역 시트에만 기재하고 자금추적 시트는 빈 칸. \
             주의: EVM은 내부 트랜잭션(컨트랙트 경유 네이티브 코인 이동)을 아직 반영하지 않아 \
             네이티브 코인 잔고가 실제와 다를 수 있음",
        ),
        (
            "블록체인이름",
            "조회한 체인. mainnet은 Ethereum Mainnet을 의미함 (예: mainnet, polygon, bitcoin)",
        ),
        (
            "Fee",
            "트랜잭션 수수료, 네이티브 코인 단위 (숫자). EVM 토큰 행은 같은 해시의 일반 행에 이미 있어 빈 칸, \
             비트코인은 지갑이 부담한 출금 행에만 기재",
        ),
        (
            "tx hash",
            "트랜잭션 해시. 주소·해시 셀에는 체인 탐색기(Etherscan류·mempool.space·Solscan·XRPSCAN) \
             링크가 걸려 있어 클릭하면 실제 온체인 데이터를 확인할 수 있음",
        ),
        (
            "비고",
            "스왑(A→B): 같은 해시 안에 순유출·순유입 자산이 공존하면 자동 표기 / 실패 / 컨트랙트 생성 / \
             토큰 식별자: ERC-20(컨트랙트)·SPL(민트)·IOU(발행자) / 코인베이스·수신처 수(비트코인) / \
             유형(XRP의 Payment 외 트랜잭션) / 자금추적: 외 N건 생략·기추적 지갑",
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
            "일련번호·수량·KRW가치·잔고·Fee는 숫자 셀, 나머지는 텍스트 셀. 값이 없으면 빈 셀 — 한 컬럼에 \
             형식을 섞지 않음. 예외: 자금추적 시트의 일련번호는 계층 번호라 텍스트 셀",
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
