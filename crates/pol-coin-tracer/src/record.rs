//! 조회 결과 레코드: 일반 트랜잭션과 ERC-20 토큰 전송을 하나의 목록으로 통합

use alloy_primitives::TxHash;
use foundry_block_explorers::account::{ERC20TokenTransferEvent, NormalTransaction};

#[derive(Debug)]
pub enum Record {
    Normal(NormalTransaction),
    Erc20(ERC20TokenTransferEvent),
}

impl Record {
    /// 발생 시각 (UTC 유닉스 초). 파싱 불가면 None
    pub fn timestamp(&self) -> Option<i64> {
        let ts = match self {
            Record::Normal(t) => &t.time_stamp,
            Record::Erc20(e) => &e.time_stamp,
        };
        ts.parse().ok()
    }

    /// 트랜잭션 해시. 제네시스 트랜잭션만 None
    pub fn hash(&self) -> Option<TxHash> {
        match self {
            Record::Normal(t) => t.hash.value().copied(),
            Record::Erc20(e) => Some(e.hash),
        }
    }
}
