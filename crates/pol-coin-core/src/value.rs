use chrono::{DateTime, Utc};

// 계속 추가해 줘야 함. 더 나은 방식을 찾을 필요 있음.
pub enum CoinKind {
    BTC,
    ETH,
    USDT,
    BNB,
    SOL,
    USDC,
    XRP,
    DOGE,
    ETC,
}

trait Conversion {
    fn value_dollar_on(dt: DateTime<Utc>) -> ValueOnTime;
    fn value_krw_on() -> KrwOnTime;
    fn value_raw() -> CoinValue;
}

/// 특정 시점의 USD 가치. 시각은 내부 규칙대로 UTC
pub struct ValueOnTime {
    value: u64,
    time: DateTime<Utc>,
}

/// 특정 시점의 KRW 가치. 시각은 내부 규칙대로 UTC
pub struct KrwOnTime {
    value: u64,
    time: DateTime<Utc>,
}

/// value in raw
pub struct CoinValue {
    value: f64,
    kind: CoinKind,
}
