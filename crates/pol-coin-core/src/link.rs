use chrono::{DateTime, Utc};

use crate::value;

/// 추적에 유의미한 단위의 연결. 스왑은 제외. 주로 계정단위가 될 듯
trait Link {
    fn summary() -> Summary;
    fn src() -> impl Node;
    fn dest() -> impl Node;
    fn time() -> DateTime<Utc>;
    fn transfers() -> Vec<impl Transfer>;
}

/// 추적에 유의미한 단위의 개체. 주로 계정이 될 듯
trait Node {
    fn provider() -> impl Provider;
    fn suspect() -> impl User;
}

/// Link의 재료가 되는 전송, 변환의 단위, 스왑도 포함
trait Transfer {
    fn coin_kind() -> value::CoinKind;
    fn value() -> value::ValueOnTime;
    fn value_raw() -> value::CoinValue;
    fn value_krw() -> value::KrwOnTime;
}

trait Provider {}
trait User {}

struct Summary;
