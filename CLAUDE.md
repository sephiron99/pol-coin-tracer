# pol-coin-tracer Overview
* 모든 종류의 암호화폐와 토큰들을 추적하여 은행 계좌 거래내역과 비슷한 형태의 row and column 데이터로 정리하는 라이브러리
* 한글 프로젝트 — 문서와 코드 주석은 한글 우선

# 빌드/실행
Rust cargo workspace (edition 2024).

* 실행환경: Windows와 리눅스 — 크로스 플랫폼으로 동작해야 하므로 플랫폼 종속 API·경로 처리 사용 금지

* 빌드: `cargo build`
* 테스트: `cargo test`
* 실행: `cargo run -p pol-coin-tracer`

**현재 상태 (2026-07): 초기 프로토타입.** 워크스페이스 전체 빌드 성공. 온체인 조회는 ethers-rs(유지보수 종료) 대신 **alloy 스택**을 사용: `foundry-block-explorers`(Etherscan V2 멀티체인 API) + `alloy-chains` + `tokio`.

**규칙: API 키·지갑 주소는 소스에 하드코딩하지 말 것.** 환경변수로 주입할 것 (예: `Client::new_from_env`).

**시간 처리 규칙: 내부는 전부 UTC(`DateTime<Utc>`)로 처리하고, 출력·표시할 때만 타임존 변환.** 표시 타임존은 `setting.toml`의 `timezone`(IANA 이름, 예: `"Asia/Seoul"`)으로 사용자가 지정하며, 파일이나 항목이 없으면 기본값 KST.

# 구조
* `crates/pol-coin-core` — 핵심 도메인 라이브러리
  * `link.rs` — `Link`/`Node`/`Transfer` trait: 추적에 유의미한 단위(계정 간 연결)와 그 재료가 되는 전송·스왑 단위
  * `value.rs` — `CoinKind`, 시점별 가치 (`ValueOnTime`(USD, 내부 계산용), `KrwOnTime`, `CoinValue`)
  * `settings.rs` — `setting.toml` 로더 (`timezone` 설정, 기본 KST)
  * `value_usd.rs` — `PriceBook`: 일별 USD 시세(Binance 공개 일봉, USDT 마켓 근사 — 키 불필요)와 USD/KRW 환율(Frankfurter/ECB) 조회, KRW 환산. UTC 날짜 기준 일 단위 종가 근사
  * `provider.rs`, `tx.rs` — 미구현, `lib.rs`에 미등록
* `crates/pol-coin-tracer` — CLI 바이너리. Etherscan V2로 지갑의 일반 트랜잭션과 ERC-20 토큰 전송을 통합 조회(시간순 병합, `src/record.rs`의 `Record` enum). clap 기반 옵션: `--api-key`(env: `ETHERSCAN_API_KEY`), `--wallet`(env: `WALLET_ADDRESS`), `--tx`(타겟 트랜잭션 해시, 선택), `--chain`(이름 또는 체인 ID, 기본 mainnet. 실검증(2026-07): mainnet·polygon·arbitrum은 무료 API 플랜에서 동작하나 BSC·Base·Optimism은 유료 플랜 전용. 폴리곤 네이티브 심볼 POL은 Binance 상장(2024-09) 이전 날짜의 시세가 비므로 MATIC 별칭 폴백이 향후 과제), `--from`/`--to`(조회 날짜 범위 `YYYY-MM-DD`, 양끝 포함, `setting.toml` 타임존 기준으로 해석해 내부 UTC로 변환; 기본값은 실행일 — 생략 시 실행 당일 1일만 조회), `--output`(xlsx 저장 경로 — xlsx는 항상 저장되며 미지정 시 `<지갑앞8자>_<시작일>_<종료일>.xlsx` 자동 생성. 시트 2장: '거래내역'(17컬럼 스펙) + '설명서'(컬럼·규칙 설명); `src/xlsx.rs`, rust_xlsxwriter 사용. 지갑명의자는 빈 칸, KRW가치는 `PriceBook` 일별 시세로 자동 계산 — 시세 없는 토큰(미상장·스캠)은 빈 칸)

# features
* 모든 암호화폐와 이더리움 같은 네트워크의 토큰들도 모두 지원해야 함
* 토큰 스왑을 거래내역의 일종으로 변환해서 치환
* 거래비용(수수료)은 각 레코드의 Fee 컬럼에 표시
* 가격은 트랜잭션 당시 USD 기준으로 조회하되, 출력(xlsx)에는 KRW 환산 가치만 표시
* 최종적으로 기준지갑에 들어오고 나간 자산만 요약(Net Flow)
* 여러 지갑으로 나갔으면 각각을 레코드로 기록

# 결과물 xlsx 예시

| 일련번호 | 종류(입금 or 출금) | 기준지갑주소 | 지갑명의자 | 출금한지갑주소 | 출금한지갑명의자 | 입금한지갑주소 | 입금한지갑명의자 | 거래날짜 | 거래시간 | 코인/토큰종류 | 수량 | KRW가치 | 블록체인이름 | Fee | tx hash | 비고 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|

기재 규칙: 출금·입금 양쪽 지갑주소·명의자는 항상 기재. 종류=출금이면 출금한지갑주소·명의자에, 종류=입금이면 입금한지갑주소·명의자에 기준지갑의 정보가 들어간다.

데이터 셀 형식(재가공 편의): 일련번호·수량·KRW가치·Fee는 숫자 셀, 나머지는 텍스트 셀. 값이 없으면 빈 셀 — 한 컬럼에 형식을 섞지 않는다.
