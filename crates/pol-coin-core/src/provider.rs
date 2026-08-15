//! 체인 어댑터 trait — 체인별 조회 구현이 체인 중립 레코드를 생산한다

use crate::record::TransferRecord;

pub type Error = Box<dyn std::error::Error>;

/// 체인 어댑터. 구현체는 지갑 주소 형식 검증과 조회를 수행하고,
/// 전체 전송 내역을 시간 오름차순 중립 레코드로 반환한다.
/// 날짜 필터·타겟 선택·xlsx 출력은 호출 측(체인 공통 로직)의 몫
#[allow(async_fn_in_trait)]
pub trait ChainAdapter {
    async fn fetch_transfers(&self, wallet: &str) -> Result<Vec<TransferRecord>, Error>;

    /// 시간 창 [from_ts, to_ts)의 내역 조회. 구간 조회를 지원하는 어댑터(EVM — 블록 범위)는
    /// 서버에서 그 구간만 가져와 "최근/최초 N건 상한"에 창이 잘리는 문제를 피한다.
    /// 기본 구현은 전체 조회를 그대로 반환하므로 호출측의 시각 필터가 여전히 필요
    async fn fetch_transfers_between(
        &self,
        wallet: &str,
        _from_ts: i64,
        _to_ts: i64,
    ) -> Result<Vec<TransferRecord>, Error> {
        self.fetch_transfers(wallet).await
    }

    /// 조회 시점의 온체인 현재 잔고 (자산 심볼 → 수량) — 조회 상한으로 이력이 잘린
    /// 지갑의 잔고 역산(`annotate_balances_anchored`)에 쓰는 닻. 기본 구현은 미지원(빈 맵)
    async fn fetch_current_balances(
        &self,
        _wallet: &str,
    ) -> Result<std::collections::HashMap<String, f64>, Error> {
        Ok(std::collections::HashMap::new())
    }
}

/// --chain 미지정 시 주소 형식으로 체인 추정. 형식이 서로 겹치지 않는 규칙만 사용:
/// EVM은 0x+40hex, 비트코인 Base58은 25~35자(1…/3…)·bech32는 bc1…,
/// XRP 클래식 주소는 r 시작 25~35자, Tron은 T 시작 34자, TON은 EQ/UQ 시작 base64url 48자,
/// 솔라나 pubkey는 Base58 36~44자(비트코인·Tron보다 길다)
pub fn detect_chain(wallet: &str) -> &'static str {
    let is_base58 = |s: &str| {
        s.chars()
            .all(|c| c.is_ascii_alphanumeric() && !matches!(c, '0' | 'O' | 'I' | 'l'))
    };
    let btc_legacy = (wallet.starts_with('1') || wallet.starts_with('3'))
        && (25..=35).contains(&wallet.len())
        && is_base58(wallet);
    let btc_bech32 = wallet.starts_with("bc1")
        && (14..=74).contains(&wallet.len())
        && wallet
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    let xrp = wallet.starts_with('r') && (25..=35).contains(&wallet.len()) && is_base58(wallet);
    let tron = wallet.starts_with('T') && wallet.len() == 34 && is_base58(wallet);
    // TON 사용자 친화 주소: EQ/UQ 시작 base64url 48자
    let ton = (wallet.starts_with("EQ") || wallet.starts_with("UQ"))
        && wallet.len() == 48
        && wallet
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    let solana = (36..=44).contains(&wallet.len()) && is_base58(wallet);
    if btc_legacy || btc_bech32 {
        "bitcoin"
    } else if xrp {
        "xrp"
    } else if tron {
        "tron"
    } else if ton {
        "ton"
    } else if solana {
        "solana"
    } else {
        "mainnet"
    }
}

/// 체인의 네이티브 코인 심볼 (수수료가 차감되는 자산). 모르는 체인은 None
pub fn native_symbol(chain: &str) -> Option<String> {
    match chain {
        "bitcoin" => Some("BTC".into()),
        "solana" => Some("SOL".into()),
        "xrp" => Some("XRP".into()),
        "tron" => Some("TRX".into()),
        "ton" => Some("TON".into()),
        evm => {
            let chain: alloy_chains::Chain = evm.parse().ok()?;
            chain.named()?.native_currency_symbol().map(String::from)
        }
    }
}

/// 여섯 어댑터를 하나의 타입으로 — async trait은 dyn 불가라 enum으로 정적 디스패치
pub enum AnyAdapter {
    Evm(crate::evm::EvmAdapter),
    Bitcoin(crate::bitcoin::BitcoinAdapter),
    Solana(crate::solana::SolanaAdapter),
    Xrp(crate::xrp::XrpAdapter),
    Tron(crate::tron::TronAdapter),
    Ton(crate::ton::TonAdapter),
}

impl ChainAdapter for AnyAdapter {
    async fn fetch_transfers(&self, wallet: &str) -> Result<Vec<TransferRecord>, Error> {
        match self {
            AnyAdapter::Evm(a) => a.fetch_transfers(wallet).await,
            AnyAdapter::Bitcoin(a) => a.fetch_transfers(wallet).await,
            AnyAdapter::Solana(a) => a.fetch_transfers(wallet).await,
            AnyAdapter::Xrp(a) => a.fetch_transfers(wallet).await,
            AnyAdapter::Tron(a) => a.fetch_transfers(wallet).await,
            AnyAdapter::Ton(a) => a.fetch_transfers(wallet).await,
        }
    }

    // 기본 구현에 맡기면 내부 어댑터의 구간 조회 오버라이드(EVM·Tron)를 타지 않으므로 명시적으로 위임
    async fn fetch_transfers_between(
        &self,
        wallet: &str,
        from_ts: i64,
        to_ts: i64,
    ) -> Result<Vec<TransferRecord>, Error> {
        match self {
            AnyAdapter::Evm(a) => a.fetch_transfers_between(wallet, from_ts, to_ts).await,
            AnyAdapter::Bitcoin(a) => a.fetch_transfers_between(wallet, from_ts, to_ts).await,
            AnyAdapter::Solana(a) => a.fetch_transfers_between(wallet, from_ts, to_ts).await,
            AnyAdapter::Xrp(a) => a.fetch_transfers_between(wallet, from_ts, to_ts).await,
            AnyAdapter::Tron(a) => a.fetch_transfers_between(wallet, from_ts, to_ts).await,
            AnyAdapter::Ton(a) => a.fetch_transfers_between(wallet, from_ts, to_ts).await,
        }
    }

    async fn fetch_current_balances(
        &self,
        wallet: &str,
    ) -> Result<std::collections::HashMap<String, f64>, Error> {
        match self {
            AnyAdapter::Evm(a) => a.fetch_current_balances(wallet).await,
            AnyAdapter::Bitcoin(a) => a.fetch_current_balances(wallet).await,
            AnyAdapter::Solana(a) => a.fetch_current_balances(wallet).await,
            AnyAdapter::Xrp(a) => a.fetch_current_balances(wallet).await,
            AnyAdapter::Tron(a) => a.fetch_current_balances(wallet).await,
            AnyAdapter::Ton(a) => a.fetch_current_balances(wallet).await,
        }
    }
}

/// 체인 이름/ID → 어댑터. bitcoin·solana·xrp·tron·ton 외에는 EVM(Etherscan V2)으로 해석
pub fn make_adapter(chain: &str, api_key: Option<String>) -> Result<AnyAdapter, Error> {
    match chain.to_ascii_lowercase().as_str() {
        "bitcoin" | "btc" => Ok(AnyAdapter::Bitcoin(crate::bitcoin::BitcoinAdapter::new()?)),
        "solana" | "sol" => Ok(AnyAdapter::Solana(crate::solana::SolanaAdapter::new()?)),
        "xrp" | "xrpl" | "ripple" => Ok(AnyAdapter::Xrp(crate::xrp::XrpAdapter::new()?)),
        "tron" | "trx" => Ok(AnyAdapter::Tron(crate::tron::TronAdapter::new()?)),
        "ton" | "toncoin" => Ok(AnyAdapter::Ton(crate::ton::TonAdapter::new()?)),
        evm => {
            let chain: alloy_chains::Chain =
                evm.parse().map_err(|_| format!("알 수 없는 체인: {evm}"))?;
            let api_key = api_key
                .or_else(|| std::env::var("ETHERSCAN_API_KEY").ok())
                .filter(|key| !key.trim().is_empty())
                .ok_or("EVM 체인 조회에는 --api-key(env: ETHERSCAN_API_KEY)가 필요합니다")?;
            Ok(AnyAdapter::Evm(crate::evm::EvmAdapter::new(
                chain, api_key,
            )?))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::detect_chain;

    #[test]
    fn detect_chain_from_address_format() {
        // EVM 주소 → mainnet
        assert_eq!(
            detect_chain("0x1111111111111111111111111111111111111111"),
            "mainnet"
        );
        // 비트코인: P2SH(3…), legacy(1…), bech32(bc1…)
        assert_eq!(
            detect_chain("35BpUGMm4Cod9dVWwdTJK1A4RDsCE3zTVC"),
            "bitcoin"
        );
        assert_eq!(
            detect_chain("1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa"),
            "bitcoin"
        );
        assert_eq!(
            detect_chain("bc1qrdjhf99fap7cpchhf72393ny6tket5tctp46w2"),
            "bitcoin"
        );
        // 솔라나 pubkey: Base58 36~44자
        assert_eq!(
            detect_chain("EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v"),
            "solana"
        );
        // XRP 클래식 주소: r 시작 Base58 25~35자
        assert_eq!(detect_chain("rN7n7otQDd6FczFgLdSqtcsAUxDkw6fzRH"), "xrp");
        // Tron: T 시작 Base58 34자
        assert_eq!(detect_chain("TNPeeaaFB7K9cmo4uQpcU32zGK8G1NYqeL"), "tron");
        // TON: EQ/UQ 시작 base64url 48자
        assert_eq!(
            detect_chain("EQAYqo4u7VF0fa4DPAebk4g9lBytj2VFny7pzXR0trjtXQaO"),
            "ton"
        );
        assert_eq!(
            detect_chain("UQAYqo4u7VF0fa4DPAebk4g9lBytj2VFny7pzXR0trjtXVtL"),
            "ton"
        );
        // 애매한 입력은 기존 기본값 mainnet 유지
        assert_eq!(detect_chain("hello"), "mainnet");
        assert_eq!(detect_chain("30OIl0000000000000000000000000000"), "mainnet"); // Base58 위반 문자
        // EVM 42자는 솔라나 길이 범위(36~44)에 들지만 '0'이 Base58 위반이라 걸리지 않음
        assert_eq!(
            detect_chain("0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045"),
            "mainnet"
        );
    }
}
