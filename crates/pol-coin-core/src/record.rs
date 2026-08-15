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
            let outs: Vec<_> = assets
                .iter()
                .filter(|(_, n)| *n < 0.0)
                .map(|(a, _)| a.clone())
                .collect();
            let ins: Vec<_> = assets
                .iter()
                .filter(|(_, n)| *n > 0.0)
                .map(|(a, _)| a.clone())
                .collect();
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
    /// 이 거래 직후 기준지갑의 해당 자산 잔고. `annotate_balances`가 채움 (어댑터는 None)
    pub balance: Option<f64>,
}

/// 기준지갑의 자산별 잔고를 시간순 누적으로 계산해 각 행에 기록.
/// 레코드는 시간 오름차순이어야 하고, **조회 창 이전 이력까지 포함**해야 값이 실제 잔고와 맞는다.
/// 수수료는 그 체인의 네이티브 코인에서 차감한다 (토큰 행의 수수료가 토큰 잔고를 깎지 않도록)
pub fn annotate_balances(records: &mut [TransferRecord]) {
    use std::collections::HashMap;

    // 자산 → (잔고, 지금까지 본 최대 규모 — f64 오차 정리 기준)
    let mut balances: HashMap<String, (f64, f64)> = HashMap::new();
    for r in records.iter_mut() {
        // 수수료는 네이티브 코인 잔고에서 차감 (레코드의 자산과 다를 수 있음)
        if let Some(fee) = r.fee {
            if let Some(native) = crate::provider::native_symbol(&r.chain) {
                let e = balances.entry(native).or_insert((0.0, 0.0));
                e.0 -= fee;
                e.1 = e.1.max(e.0.abs());
            }
        }
        let delta = match r.direction {
            Direction::In => r.amount,
            Direction::Out => -r.amount,
        };
        let e = balances.entry(r.asset.clone()).or_insert((0.0, 0.0));
        e.0 += delta;
        e.1 = e.1.max(e.0.abs()).max(r.amount.abs());
        r.balance = Some(clean_balance(e.0, e.1));
    }
}

/// 온체인 "현재 잔고"(anchors)를 닻으로 삼아 뒤에서 앞으로 역산해 각 행에 잔고를 기록.
/// 조회 상한으로 과거 이력이 잘린 지갑용 — 마지막 행 직후 잔고 = 현재 온체인 잔고가 되도록
/// 각 행을 취소하며 거슬러 올라간다 (은행 명세서를 기말 잔액에서 역산하는 것과 같은 원리).
/// anchors에 없는 자산의 행은 기존 값(전방 누적)을 유지하되, 그 행의 수수료는 네이티브
/// 코인 역산에 반영한다 (토큰 행의 수수료도 네이티브에서 빠져나가므로)
pub fn annotate_balances_anchored(
    records: &mut [TransferRecord],
    anchors: &std::collections::HashMap<String, f64>,
) {
    use std::collections::HashMap;

    let mut balances: HashMap<String, (f64, f64)> = anchors
        .iter()
        .map(|(asset, v)| (asset.clone(), (*v, v.abs())))
        .collect();
    for r in records.iter_mut().rev() {
        // 이 행 "직후" 잔고 = 현재 역산 상태
        if let Some(e) = balances.get_mut(&r.asset) {
            e.1 = e.1.max(e.0.abs()).max(r.amount.abs());
            r.balance = Some(clean_balance(e.0, e.1));
            let delta = match r.direction {
                Direction::In => r.amount,
                Direction::Out => -r.amount,
            };
            e.0 -= delta; // 이 행의 이동을 취소 → 직전 행 직후 잔고
        }
        // 수수료 취소: 네이티브 코인에 환원 (전방 누적의 차감을 되돌리는 순서 그대로)
        if let Some(fee) = r.fee {
            if let Some(native) = crate::provider::native_symbol(&r.chain) {
                if let Some(e) = balances.get_mut(&native) {
                    e.0 += fee;
                    e.1 = e.1.max(e.0.abs());
                }
            }
        }
    }
}

/// f64 누적 오차 정리. 오차는 다뤄온 금액의 규모에 비례해 커지므로(상대오차 ≈1e-16)
/// 그 규모 기준으로 유효자리를 잘라낸다 — 정확히 소진된 잔고가 -1.2e-11처럼 보이는 것을 막는다
fn clean_balance(v: f64, scale: f64) -> f64 {
    let eps = (scale * 1e-12).max(1e-15);
    if v.abs() < eps {
        return 0.0;
    }
    (v / eps).round() * eps
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn rec(
        hash: &str,
        direction: Direction,
        asset: &str,
        amount: f64,
        note: &str,
    ) -> TransferRecord {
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
            balance: None,
        }
    }

    #[test]
    fn anchored_balances_walk_backward_from_onchain() {
        // tron 체인(네이티브 TRX): 이력이 잘려 앞부분이 없는 상황을 가정
        let mut records = vec![
            TransferRecord {
                chain: "tron".into(),
                fee: Some(1.0),
                ..rec("h1", Direction::Out, "TRX", 10.0, "")
            },
            TransferRecord {
                chain: "tron".into(),
                fee: Some(2.0),
                ..rec("h2", Direction::Out, "USDT", 50.0, "")
            },
            TransferRecord {
                chain: "tron".into(),
                ..rec("h3", Direction::In, "TRX", 5.0, "")
            },
        ];
        // 온체인 현재 잔고: TRX 100, USDT 30
        let anchors = std::collections::HashMap::from([
            ("TRX".to_string(), 100.0),
            ("USDT".to_string(), 30.0),
        ]);
        annotate_balances_anchored(&mut records, &anchors);
        // 마지막 행(h3) 직후 = 닻 그대로
        assert_eq!(records[2].balance, Some(100.0));
        // h3 취소(입금 5) → h2 직후 TRX = 95. h2는 USDT 행: USDT 직후 30, 수수료 2는 TRX에 환원
        assert_eq!(records[1].balance, Some(30.0));
        // h2 취소 후 TRX = 95 + 2(수수료 환원) = 97 → h1 직후 TRX = 97
        assert_eq!(records[0].balance, Some(97.0));
        // 닻에 없는 자산은 잔고를 건드리지 않음
        let mut partial = vec![rec("h4", Direction::In, "ETH", 1.0, "")];
        annotate_balances_anchored(&mut partial, &std::collections::HashMap::new());
        assert_eq!(partial[0].balance, None);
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

    /// 잔고 테스트용 — 체인·수수료를 지정할 수 있는 레코드
    fn rec_fee(
        chain: &str,
        direction: Direction,
        asset: &str,
        amount: f64,
        fee: Option<f64>,
    ) -> TransferRecord {
        TransferRecord {
            chain: chain.into(),
            fee,
            ..rec("h", direction, asset, amount, "")
        }
    }

    #[test]
    fn exhausted_balance_is_exactly_zero() {
        // 받은 만큼 그대로 내보내면 f64 오차 없이 0으로 보여야 함
        let mut records = vec![
            rec_fee("bitcoin", Direction::In, "BTC", 0.08378158, None),
            rec_fee(
                "bitcoin",
                Direction::Out,
                "BTC",
                0.08377874,
                Some(0.00000284),
            ),
        ];
        annotate_balances(&mut records);
        assert_eq!(records[1].balance, Some(0.0));
    }

    #[test]
    fn large_amounts_dont_leave_negative_dust() {
        // 6자리 규모 USDT를 여러 번 주고받아 소진 — 오차가 음수로 남으면 안 됨
        let mut records = vec![
            rec_fee("mainnet", Direction::In, "USDT", 7796.0, None),
            rec_fee("mainnet", Direction::In, "USDT", 61747.062, None),
            rec_fee("mainnet", Direction::In, "USDT", 180000.0, None),
            rec_fee("mainnet", Direction::Out, "USDT", 100000.0, None),
            rec_fee("mainnet", Direction::Out, "USDT", 149543.062, None),
        ];
        annotate_balances(&mut records);
        assert_eq!(records[4].balance, Some(0.0));
    }

    #[test]
    fn balances_accumulate_per_asset() {
        let mut records = vec![
            rec_fee("mainnet", Direction::In, "ETH", 2.0, None),
            rec_fee("mainnet", Direction::In, "USDT", 100.0, None),
            rec_fee("mainnet", Direction::Out, "USDT", 30.0, None),
            rec_fee("mainnet", Direction::Out, "ETH", 0.5, None),
        ];
        annotate_balances(&mut records);
        assert_eq!(records[0].balance, Some(2.0));
        assert_eq!(records[1].balance, Some(100.0)); // 자산별로 독립 누적
        assert_eq!(records[2].balance, Some(70.0));
        assert_eq!(records[3].balance, Some(1.5));
    }

    #[test]
    fn fee_is_deducted_from_native_coin_not_the_token() {
        // ETH 10 보유 상태에서 USDT 토큰 전송(수수료는 같은 해시의 네이티브 행에 기재)
        let mut records = vec![
            rec_fee("mainnet", Direction::In, "ETH", 10.0, None),
            rec_fee("mainnet", Direction::Out, "ETH", 0.0, Some(0.01)), // 수수료 전용 행
            rec_fee("mainnet", Direction::Out, "USDT", 50.0, None),
        ];
        annotate_balances(&mut records);
        assert_eq!(records[1].balance, Some(9.99)); // ETH에서 수수료 차감
        assert_eq!(records[2].balance, Some(-50.0)); // USDT 잔고는 수수료 영향 없음
    }

    #[test]
    fn fee_on_token_row_still_hits_native_balance() {
        // XRP: 수수료가 IOU 행에 붙어도 XRP 잔고에서 차감돼야 함
        let mut records = vec![
            rec_fee("xrp", Direction::In, "XRP", 100.0, None),
            rec_fee("xrp", Direction::In, "USD", 5.0, Some(0.000012)),
        ];
        annotate_balances(&mut records);
        assert_eq!(records[1].balance, Some(5.0)); // IOU 잔고는 그대로
        // 다음 XRP 행이 있었다면 100 - 0.000012에서 이어짐
        let mut more = records.clone();
        more.push(rec_fee("xrp", Direction::Out, "XRP", 10.0, None));
        annotate_balances(&mut more);
        assert!((more[2].balance.unwrap() - 89.999988).abs() < 1e-9);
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
