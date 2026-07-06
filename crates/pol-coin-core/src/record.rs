//! 체인 중립 전송 레코드 — 모든 체인 어댑터의 공통 출력 형식

use chrono::{DateTime, Utc};

/// 기준지갑 관점의 방향
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// 입금
    In,
    /// 출금
    Out,
}

/// 같은 트랜잭션 해시 안에서 순유출 자산과 순유입 자산이 함께 있으면 스왑으로 보고
/// 그 해시의 모든 행 비고 앞에 "스왑(A→B)"를 덧붙인다.
/// 판정은 수량이 있는 행만 자산별로 합산(수수료 전용 행 제외)하므로,
/// 같은 자산의 일부 환불(더스트 반환)이 섞여도 순액 기준으로 올바르게 분류된다
pub fn annotate_swaps(records: &mut [TransferRecord]) {
    use std::collections::HashMap;

    // 해시 → [(자산, 순액: 입금+/출금−)] — 자산 등장 순서 보존
    let mut groups: HashMap<String, Vec<(String, f64)>> = HashMap::new();
    for r in records.iter() {
        if r.hash.is_empty() || r.amount <= 0.0 {
            continue;
        }
        let signed = match r.direction {
            Direction::In => r.amount,
            Direction::Out => -r.amount,
        };
        let assets = groups.entry(r.hash.clone()).or_default();
        match assets.iter_mut().find(|(a, _)| *a == r.asset) {
            Some((_, net)) => *net += signed,
            None => assets.push((r.asset.clone(), signed)),
        }
    }

    let labels: HashMap<String, String> = groups
        .into_iter()
        .filter_map(|(hash, assets)| {
            let outs: Vec<_> = assets.iter().filter(|(_, n)| *n < 0.0).map(|(a, _)| a.clone()).collect();
            let ins: Vec<_> = assets.iter().filter(|(_, n)| *n > 0.0).map(|(a, _)| a.clone()).collect();
            (!outs.is_empty() && !ins.is_empty()).then(|| {
                let label = format!("스왑({}→{})", outs.join(","), ins.join(","));
                (hash, label)
            })
        })
        .collect();

    for r in records.iter_mut() {
        if let Some(label) = labels.get(&r.hash) {
            r.note = if r.note.is_empty() {
                label.clone()
            } else {
                format!("{label}, {}", r.note)
            };
        }
    }
}

/// 체인 중립 전송 레코드. 수량·수수료는 사람이 읽는 단위(f64 근사)
#[derive(Debug, Clone)]
pub struct TransferRecord {
    /// 발생 시각 (내부 UTC 규칙)
    pub time: DateTime<Utc>,
    pub direction: Direction,
    /// 자산이 나간 주소 (코인베이스 등 특수 트랜잭션은 None)
    pub from: Option<String>,
    /// 자산이 들어온 주소 (컨트랙트 생성 등은 None)
    pub to: Option<String>,
    /// 자산 심볼 — 시세 조회 키
    pub asset: String,
    pub amount: f64,
    /// 네이티브 코인 단위 수수료. 기재하지 않는 행(토큰 행, 상대방 부담)은 None
    pub fee: Option<f64>,
    pub hash: String,
    /// 블록체인이름 (xlsx 컬럼)
    pub chain: String,
    /// 비고 (실패, 토큰 컨트랙트 주소 등)
    pub note: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn rec(hash: &str, direction: Direction, asset: &str, amount: f64, note: &str) -> TransferRecord {
        TransferRecord {
            time: Utc::now(),
            direction,
            from: None,
            to: None,
            asset: asset.into(),
            amount,
            fee: None,
            hash: hash.into(),
            chain: "test".into(),
            note: note.into(),
        }
    }

    #[test]
    fn swap_is_labeled_on_all_rows_of_the_hash() {
        let mut records = vec![
            rec("h1", Direction::Out, "ETH", 0.0, ""), // 수수료 전용 행 — 판정 제외, 라벨은 붙음
            rec("h1", Direction::Out, "USDT", 100.0, "ERC-20(0xdac)"),
            rec("h1", Direction::In, "1INCH", 250.0, "ERC-20(0x111)"),
            rec("h2", Direction::In, "ETH", 1.0, ""), // 단순 입금 — 라벨 없음
        ];
        annotate_swaps(&mut records);
        assert_eq!(records[0].note, "스왑(USDT→1INCH)");
        assert_eq!(records[1].note, "스왑(USDT→1INCH), ERC-20(0xdac)");
        assert_eq!(records[2].note, "스왑(USDT→1INCH), ERC-20(0x111)");
        assert_eq!(records[3].note, "");
    }

    #[test]
    fn same_asset_both_directions_is_not_a_swap() {
        let mut records = vec![
            rec("h1", Direction::Out, "ETH", 1.0, ""),
            rec("h1", Direction::In, "ETH", 0.3, ""), // 일부 환불 등
        ];
        annotate_swaps(&mut records);
        assert!(records.iter().all(|r| r.note.is_empty()));
    }

    #[test]
    fn common_assets_are_excluded_from_label() {
        let mut records = vec![
            rec("h1", Direction::Out, "ETH", 1.0, ""),
            rec("h1", Direction::In, "ETH", 0.1, ""),
            rec("h1", Direction::In, "USDC", 3000.0, ""),
        ];
        annotate_swaps(&mut records);
        assert_eq!(records[0].note, "스왑(ETH→USDC)");
    }
}
