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
