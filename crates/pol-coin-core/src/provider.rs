//! 체인 어댑터 trait — 체인별 조회 구현이 체인 중립 레코드를 생산한다

use crate::record::TransferRecord;

pub type Error = Box<dyn std::error::Error>;

/// 체인 어댑터. 구현체는 지갑 주소 형식 검증과 조회를 수행하고,
/// 전체 전송 내역을 시간 오름차순 중립 레코드로 반환한다.
/// 날짜 필터·타겟 선택·xlsx 출력은 호출 측(체인 공통 로직)의 몫
#[allow(async_fn_in_trait)]
pub trait ChainAdapter {
    async fn fetch_transfers(&self, wallet: &str) -> Result<Vec<TransferRecord>, Error>;
}
