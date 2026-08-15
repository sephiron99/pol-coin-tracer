//! 자산 이동 경로 BFS 추적 — 특정 자산이 루트 지갑에서 나가 분산되는 트리를 만든다
//!
//! 각 노드는 "그 지갑이 자산을 받은 시각 이후"의 해당 자산 유출만 자식으로 삼는다.
//! 자산 동일성은 심볼 + 토큰 식별자(비고의 ERC-20/SPL/IOU)로 판정해
//! 심볼을 위조한 스캠 토큰으로의 오추적을 막는다

use std::collections::{HashSet, VecDeque};

use pol_coin_core::{
    provider::{ChainAdapter, Error},
    record::{Direction, TransferRecord},
};

pub struct TraceParams {
    /// 추적할 자산 심볼
    pub asset: String,
    /// 루트 유출을 이 해시의 전송만으로 한정 (선택)
    pub root_tx: Option<String>,
    /// 루트 유출 조회 창 [from_ts, to_ts) — 자식 노드는 수신시각부터 to_ts까지
    pub from_ts: i64,
    pub to_ts: i64,
    /// 최대 추적 깊이 (1이면 루트의 직후자식까지만)
    pub max_depth: u32,
    /// 노드당 자식 상한 (금액 내림차순 상위)
    pub max_children: usize,
    /// 총 조회 지갑 상한 (API 사용량 보호)
    pub max_wallets: usize,
}

/// (계층 일련번호 "1"/"1-2"/…, 전송 레코드)
pub type TraceRow = (String, TransferRecord);

pub async fn trace<A: ChainAdapter>(
    adapter: &A,
    root: &str,
    p: &TraceParams,
) -> Result<Vec<TraceRow>, Error> {
    let mut rows: Vec<TraceRow> = Vec::new();
    let mut visited: HashSet<String> = HashSet::from([root.to_string()]);
    // (지갑, 자산 수신 시각, 계층 ID 접두사, 트리 깊이)
    let mut queue: VecDeque<(String, i64, String, u32)> = VecDeque::new();
    queue.push_back((root.to_string(), p.from_ts, String::new(), 0));

    let mut queried = 0usize;
    // 루트 유출에서 관측된 토큰 식별자 집합 — 이후 세대는 여기에 속해야 추적
    let mut token_ids: Option<HashSet<String>> = None;

    while let Some((wallet, since_ts, prefix, depth)) = queue.pop_front() {
        if queried >= p.max_wallets {
            eprintln!(
                "경고: 조회 지갑 상한({})에 도달 — 남은 노드는 확장하지 않고 저장",
                p.max_wallets
            );
            break;
        }
        if queried > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        }
        queried += 1;
        let records = adapter
            .fetch_transfers_between(&wallet, since_ts, p.to_ts)
            .await?;

        // 후보: 해당 자산의 실제 유출 (실패 제외, 수신주소 존재, 시각 창 안)
        let mut outs: Vec<&TransferRecord> = records
            .iter()
            .filter(|r| {
                r.direction == Direction::Out
                    && r.asset == p.asset
                    && r.amount > 0.0
                    && r.to.is_some()
                    && !r.note.contains("실패")
                    && r.time.timestamp() >= since_ts
                    && r.time.timestamp() < p.to_ts
            })
            .collect();
        if depth == 0 {
            if let Some(tx) = &p.root_tx {
                outs.retain(|r| r.hash.eq_ignore_ascii_case(tx));
            }
        }
        if let Some(ids) = &token_ids {
            outs.retain(|r| ids.contains(&token_id(&r.note)));
        }

        // 금액 내림차순 상위 max_children — 초과분은 마지막 자식 행 비고에 표기
        outs.sort_by(|a, b| {
            b.amount
                .partial_cmp(&a.amount)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let skipped = outs.len().saturating_sub(p.max_children);
        outs.truncate(p.max_children);

        if depth == 0 {
            token_ids = Some(outs.iter().map(|r| token_id(&r.note)).collect());
        }

        for (i, r) in outs.iter().enumerate() {
            let id = if prefix.is_empty() {
                (i + 1).to_string()
            } else {
                format!("{prefix}-{}", i + 1)
            };
            let child = r.to.clone().expect("to 존재는 필터에서 보장");
            let mut rec = (*r).clone();
            if skipped > 0 && i == outs.len() - 1 {
                rec.note = append_note(&rec.note, &format!("외 {skipped}건 생략"));
            }
            if !visited.insert(child.clone()) {
                // 이미 추적한 지갑으로의 재유입 — 행만 기록하고 확장 안 함 (순환 방지)
                rec.note = append_note(&rec.note, "기추적 지갑");
            } else if depth + 1 < p.max_depth {
                queue.push_back((child, r.time.timestamp(), id.clone(), depth + 1));
            }
            rows.push((id, rec));
        }
    }

    // BFS 생성 순서를 트리 읽기 순서(1, 1-1, 1-2, 2 …)로 정렬
    rows.sort_by_key(|(id, _)| {
        id.split('-')
            .map(|n| n.parse::<u32>().unwrap_or(0))
            .collect::<Vec<_>>()
    });
    Ok(rows)
}

/// 비고에서 토큰 식별자(ERC-20(..)/TRC-20(..)/Jetton(..)/SPL(..)/IOU(..)) 추출. 없으면 네이티브 코인(빈 문자열)
fn token_id(note: &str) -> String {
    for prefix in ["ERC-20(", "TRC-20(", "Jetton(", "SPL(", "IOU("] {
        if let Some(start) = note.find(prefix) {
            if let Some(len) = note[start..].find(')') {
                return note[start..=start + len].to_string();
            }
        }
    }
    String::new()
}

fn append_note(note: &str, extra: &str) -> String {
    if note.is_empty() {
        extra.to_string()
    } else {
        format!("{note}, {extra}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::DateTime;
    use std::collections::HashMap;

    struct MockAdapter(HashMap<String, Vec<TransferRecord>>);

    impl ChainAdapter for MockAdapter {
        async fn fetch_transfers(&self, wallet: &str) -> Result<Vec<TransferRecord>, Error> {
            Ok(self.0.get(wallet).cloned().unwrap_or_default())
        }
    }

    fn out(from: &str, to: &str, asset: &str, amount: f64, ts: i64, note: &str) -> TransferRecord {
        TransferRecord {
            time: DateTime::from_timestamp(ts, 0).unwrap(),
            direction: Direction::Out,
            from: Some(from.into()),
            to: Some(to.into()),
            asset: asset.into(),
            amount,
            fee: None,
            hash: format!("{from}-{to}-{ts}"),
            chain: "test".into(),
            note: note.into(),
            balance: None,
        }
    }

    fn params(depth: u32, max_children: usize) -> TraceParams {
        TraceParams {
            asset: "USDT".into(),
            root_tx: None,
            from_ts: 0,
            to_ts: i64::MAX,
            max_depth: depth,
            max_children,
            max_wallets: 100,
        }
    }

    #[tokio::test]
    async fn tree_numbering_depth_cut_and_order() {
        let adapter = MockAdapter(HashMap::from([
            // 루트 A: B로 100(큰 쪽 → 1), C로 50(→ 2)
            (
                "A".into(),
                vec![
                    out("A", "B", "USDT", 100.0, 10, ""),
                    out("A", "C", "USDT", 50.0, 20, ""),
                ],
            ),
            // B: 수신(10) 이후 D로 30 → 1-1
            ("B".into(), vec![out("B", "D", "USDT", 30.0, 30, "")]),
            // D: depth 2 컷 — 조회되지 않아야 함
            ("D".into(), vec![out("D", "E", "USDT", 10.0, 40, "")]),
        ]));
        let rows = trace(&adapter, "A", &params(2, 10)).await.unwrap();
        let ids: Vec<&str> = rows.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["1", "1-1", "2"]); // 깊이 우선 읽기 순서
        assert_eq!(rows[0].1.to.as_deref(), Some("B"));
        assert_eq!(rows[1].1.to.as_deref(), Some("D"));
    }

    #[tokio::test]
    async fn max_children_truncates_and_notes_skipped() {
        let adapter = MockAdapter(HashMap::from([(
            "A".into(),
            vec![
                out("A", "B", "USDT", 300.0, 10, ""),
                out("A", "C", "USDT", 200.0, 11, ""),
                out("A", "D", "USDT", 100.0, 12, ""),
            ],
        )]));
        let rows = trace(&adapter, "A", &params(1, 2)).await.unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].1.amount, 300.0); // 금액 상위 순
        assert!(rows[1].1.note.contains("외 1건 생략"));
    }

    #[tokio::test]
    async fn revisited_wallet_is_recorded_but_not_expanded() {
        let adapter = MockAdapter(HashMap::from([
            ("A".into(), vec![out("A", "B", "USDT", 100.0, 10, "")]),
            // B가 루트 A로 되돌려보냄 — 행은 남고 A는 재확장 안 됨
            ("B".into(), vec![out("B", "A", "USDT", 90.0, 20, "")]),
        ]));
        let rows = trace(&adapter, "A", &params(5, 10)).await.unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows[1].1.note.contains("기추적 지갑"));
    }

    #[tokio::test]
    async fn transfers_before_receipt_are_ignored() {
        let adapter = MockAdapter(HashMap::from([
            ("A".into(), vec![out("A", "B", "USDT", 100.0, 50, "")]),
            // B의 유출이 수신(50)보다 이른 시각(40) — 추적 대상 아님
            ("B".into(), vec![out("B", "C", "USDT", 100.0, 40, "")]),
        ]));
        let rows = trace(&adapter, "A", &params(5, 10)).await.unwrap();
        assert_eq!(rows.len(), 1);
    }

    #[tokio::test]
    async fn root_tx_limits_first_generation() {
        let adapter = MockAdapter(HashMap::from([(
            "A".into(),
            vec![
                out("A", "B", "USDT", 100.0, 10, ""),
                out("A", "C", "USDT", 200.0, 20, ""),
            ],
        )]));
        let mut p = params(1, 10);
        p.root_tx = Some("A-B-10".into()); // out()의 해시 형식
        let rows = trace(&adapter, "A", &p).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].1.to.as_deref(), Some("B"));
    }

    #[tokio::test]
    async fn token_identity_blocks_fake_symbol() {
        let adapter = MockAdapter(HashMap::from([
            (
                "A".into(),
                vec![out("A", "B", "USDT", 100.0, 10, "ERC-20(0x진짜)")],
            ),
            // B의 USDT는 다른 컨트랙트(위조 심볼) — 추적하면 안 됨
            (
                "B".into(),
                vec![out("B", "C", "USDT", 100.0, 20, "ERC-20(0x가짜)")],
            ),
        ]));
        let rows = trace(&adapter, "A", &params(5, 10)).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].1.to.as_deref(), Some("B"));
    }

    #[tokio::test]
    async fn failed_transfers_are_excluded() {
        let adapter = MockAdapter(HashMap::from([(
            "A".into(),
            vec![out("A", "B", "USDT", 100.0, 10, "실패")],
        )]));
        let rows = trace(&adapter, "A", &params(1, 10)).await.unwrap();
        assert!(rows.is_empty());
    }
}
