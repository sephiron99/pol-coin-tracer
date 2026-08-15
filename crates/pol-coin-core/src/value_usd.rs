//! 트랜잭션 당시 가치 조회: 코인 일별 USD 시세(Binance 공개 일봉) × USD/KRW 환율(Frankfurter, ECB)
//!
//! 날짜는 내부 기준인 UTC 날짜를 쓰고, 일 단위 종가로 근사한다(프로토타입).
//! 시세는 Binance USDT 마켓 종가라 USD 근사치이며, USDT 자체는 1 USD로 간주한다.

use std::collections::HashMap;

use chrono::{DateTime, Days, NaiveDate};
use serde::Deserialize;

type Error = Box<dyn std::error::Error>;

/// (심볼, UTC 날짜)별 USD 시세와 일별 USD/KRW 환율 테이블
#[derive(Default)]
pub struct PriceBook {
    usd: HashMap<(String, NaiveDate), f64>,
    krw_per_usd: HashMap<NaiveDate, f64>,
}

impl PriceBook {
    /// 심볼들의 일별 USD 시세와 USD/KRW 환율을 [from, to] 범위로 한꺼번에 조회.
    /// 시세가 없는 심볼(미상장·스캠 토큰)은 조용히 건너뛰어 해당 값만 비게 된다
    pub async fn fetch(symbols: &[String], from: NaiveDate, to: NaiveDate) -> Result<Self, Error> {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()?;

        let mut book = Self::default();
        for symbol in symbols {
            if let Ok(daily) = fetch_usd_daily(&client, symbol, from, to).await {
                for (date, price) in daily {
                    book.usd.insert((symbol.clone(), date), price);
                }
            }
        }
        // 환율은 영업일에만 고시되므로 범위 시작 직전 일주일을 여유로 포함
        let fx_from = from.checked_sub_days(Days::new(7)).unwrap_or(from);
        book.krw_per_usd = fetch_usd_krw(&client, fx_from, to).await?;
        Ok(book)
    }

    /// 레코드 목록에 필요한 시세만 모아서 조회 (심볼 집합 + 날짜 범위).
    /// 실패해도 호출 측이 계속 진행할 수 있게 경고만 출력하고 빈 테이블 반환
    pub async fn for_records(records: &[&crate::record::TransferRecord]) -> Self {
        let symbols: Vec<String> = records
            .iter()
            .filter(|r| !r.asset.is_empty())
            .map(|r| r.asset.clone())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();

        let dates: Vec<_> = records.iter().map(|r| r.time.date_naive()).collect();
        let (Some(&from), Some(&to)) = (dates.iter().min(), dates.iter().max()) else {
            return Self::default();
        };

        match Self::fetch(&symbols, from, to).await {
            Ok(prices) => prices,
            Err(e) => {
                eprintln!("경고: 시세 조회 실패({e}) — KRW가치는 빈 칸으로 둠");
                Self::default()
            }
        }
    }

    /// 해당 UTC 날짜의 KRW 환산 가치 (수량 × USD 시세 × 환율). 시세가 없으면 None
    pub fn krw_value(&self, symbol: &str, date: NaiveDate, amount: f64) -> Option<f64> {
        let usd = self.usd.get(&(symbol.to_string(), date))?;
        let fx = self.krw_per_usd_on(date)?;
        Some(amount * usd * fx)
    }

    /// 주말·공휴일은 최대 7일 직전 고시 환율로 대체
    fn krw_per_usd_on(&self, date: NaiveDate) -> Option<f64> {
        (0..=7).find_map(|days| {
            date.checked_sub_days(Days::new(days))
                .and_then(|d| self.krw_per_usd.get(&d))
                .copied()
        })
    }
}

/// Binance 공개 일봉(USDT 마켓): 심볼 하나의 일별 USD 근사 종가.
/// 한 요청에 최대 1000일이라 범위가 길면 페이지를 이어 받는다
async fn fetch_usd_daily(
    client: &reqwest::Client,
    symbol: &str,
    from: NaiveDate,
    to: NaiveDate,
) -> Result<HashMap<NaiveDate, f64>, Error> {
    // 시세 소스가 USDT 마켓이므로 USDT는 1 USD로 근사 (디페그 시 오차 있음)
    if symbol.eq_ignore_ascii_case("USDT") {
        let days = 0..=(to - from).num_days().max(0) as u64;
        return Ok(days
            .filter_map(|d| from.checked_add_days(Days::new(d)).map(|date| (date, 1.0)))
            .collect());
    }

    let pair = format!("{}USDT", symbol.to_uppercase());
    let mut start = from
        .and_hms_opt(0, 0, 0)
        .expect("항상 유효한 시각")
        .and_utc()
        .timestamp_millis();
    let end = to
        .and_hms_opt(23, 59, 59)
        .expect("항상 유효한 시각")
        .and_utc()
        .timestamp_millis();

    let mut daily = HashMap::new();
    loop {
        // 미상장 심볼(스캠 토큰 등)은 400 응답 → error_for_status에서 Err
        let rows: Vec<Vec<serde_json::Value>> = client
            .get("https://data-api.binance.vision/api/v3/klines")
            .query(&[
                ("symbol", pair.as_str()),
                ("interval", "1d"),
                ("limit", "1000"),
                ("startTime", &start.to_string()),
                ("endTime", &end.to_string()),
            ])
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let page_len = rows.len();
        for row in rows {
            // 일봉 형식: [openTime(ms), open, high, low, close, ...] — 가격은 문자열
            let open_ms = row.first().and_then(|v| v.as_i64());
            let close = row
                .get(4)
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse::<f64>().ok());
            if let (Some(ms), Some(close)) = (open_ms, close) {
                if let Some(dt) = DateTime::from_timestamp_millis(ms) {
                    daily.insert(dt.date_naive(), close);
                }
                start = start.max(ms + 86_400_000);
            }
        }
        if page_len < 1000 || start > end {
            break;
        }
    }

    if daily.is_empty() {
        return Err(format!("Binance에 {pair} 시세 없음").into());
    }
    Ok(daily)
}

#[derive(Deserialize)]
struct FxResponse {
    rates: HashMap<NaiveDate, HashMap<String, f64>>,
}

/// Frankfurter(ECB): USD→KRW 일별 고시환율. 영업일만 반환됨
async fn fetch_usd_krw(
    client: &reqwest::Client,
    from: NaiveDate,
    to: NaiveDate,
) -> Result<HashMap<NaiveDate, f64>, Error> {
    let resp: FxResponse = client
        .get(format!("https://api.frankfurter.app/{from}..{to}"))
        .query(&[("from", "USD"), ("to", "KRW")])
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok(resp
        .rates
        .into_iter()
        .filter_map(|(date, m)| m.get("KRW").map(|v| (date, *v)))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    #[test]
    fn krw_value_multiplies_price_and_fx() {
        let mut book = PriceBook::default();
        book.usd.insert(("ETH".into(), date("2022-04-27")), 2000.0);
        book.krw_per_usd.insert(date("2022-04-27"), 1250.0);
        assert_eq!(
            book.krw_value("ETH", date("2022-04-27"), 0.5),
            Some(1_250_000.0)
        );
        assert_eq!(book.krw_value("없는심볼", date("2022-04-27"), 1.0), None);
    }

    #[test]
    fn fx_falls_back_to_previous_business_day() {
        let mut book = PriceBook::default();
        book.usd.insert(("ETH".into(), date("2022-05-01")), 2000.0);
        book.krw_per_usd.insert(date("2022-04-29"), 1260.0); // 금요일
        // 5/1(일요일) → 4/29(금) 환율로 대체
        assert_eq!(
            book.krw_value("ETH", date("2022-05-01"), 1.0),
            Some(2_520_000.0)
        );
    }

    #[test]
    fn binance_kline_row_parses() {
        let json = r#"[[1651017600000,"2809.68","2919.87","2794.46","2888.96","488951.24",1651103999999,"1401317315.55",669916,"246670.35","706994610.70","0"]]"#;
        let rows: Vec<Vec<serde_json::Value>> = serde_json::from_str(json).unwrap();
        assert_eq!(rows[0][0].as_i64(), Some(1651017600000));
        assert_eq!(
            rows[0][4].as_str().unwrap().parse::<f64>().unwrap(),
            2888.96
        );
    }

    #[test]
    fn frankfurter_response_parses() {
        let json = r#"{"base":"USD","rates":{"2022-04-27":{"KRW":1265.5}}}"#;
        let resp: FxResponse = serde_json::from_str(json).unwrap();
        assert_eq!(resp.rates[&date("2022-04-27")]["KRW"], 1265.5);
    }
}
