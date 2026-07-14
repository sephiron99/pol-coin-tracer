# pol-coin-tracer Overview
(저장소 이름은 pol-coin-tracer, 크레이트는 `pol-coin-core` + 바이너리 `pol-coin-ledger`(거래내역)·`pol-coin-tracker`(자금추적))
* 모든 종류의 암호화폐와 토큰들을 추적하여 은행 계좌 거래내역과 비슷한 형태의 row and column 데이터로 정리하는 라이브러리
* 한글 프로젝트 — 문서와 코드 주석은 한글 우선

# 빌드/실행
Rust cargo workspace (edition 2024).

* 실행환경: Windows와 리눅스 — 크로스 플랫폼으로 동작해야 하므로 플랫폼 종속 API·경로 처리 사용 금지

* 빌드: `cargo build`
* 테스트: `cargo test`
* 실행: `cargo run -p pol-coin-ledger`(거래내역 조회) / `cargo run -p pol-coin-tracker`(자금 흐름 추적)

**현재 상태 (2026-07): 초기 프로토타입.** 워크스페이스 전체 빌드 성공. 온체인 조회는 ethers-rs(유지보수 종료) 대신 **alloy 스택**을 사용: `foundry-block-explorers`(Etherscan V2 멀티체인 API) + `alloy-chains` + `tokio`.

**규칙: API 키·지갑 주소는 소스에 하드코딩하지 말 것.** 환경변수로 주입할 것 (예: `Client::new_from_env`).

**시간 처리 규칙: 내부는 전부 UTC(`DateTime<Utc>`)로 처리하고, 출력·표시할 때만 타임존 변환.** 표시 타임존은 `setting.toml`의 `timezone`(IANA 이름, 예: `"Asia/Seoul"`)으로 사용자가 지정하며, 파일이나 항목이 없으면 기본값 KST.

# 구조
* `crates/pol-coin-core` — 핵심 도메인 라이브러리
  * `link.rs` — `Link`/`Node`/`Transfer` trait: 추적에 유의미한 단위(계정 간 연결)와 그 재료가 되는 전송·스왑 단위
  * `value.rs` — `CoinKind`, 시점별 가치 (`ValueOnTime`(USD, 내부 계산용), `KrwOnTime`, `CoinValue`)
  * `settings.rs` — `setting.toml` 로더 (`timezone` 설정, 기본 KST) + `day_start_utc`(표시 타임존 날짜 → UTC 초)
  * `value_usd.rs` — `PriceBook`: 일별 USD 시세(Binance 공개 일봉, USDT 마켓 근사 — 키 불필요)와 USD/KRW 환율(Frankfurter/ECB) 조회, KRW 환산. UTC 날짜 기준 일 단위 종가 근사. `for_records`: 레코드 목록에 필요한 시세만 일괄 조회(실패 시 경고 후 빈 테이블)
  * `record.rs` — 체인 중립 `TransferRecord`/`Direction`: 모든 체인 어댑터의 공통 출력 형식. `annotate_swaps`: 같은 해시 안에 순유출·순유입 자산이 공존하면 모든 행 비고에 `스왑(A→B)` 표기 (자산별 순액 기준이라 더스트 환불에 안전, 수수료 전용 행은 판정 제외)
  * `provider.rs` — `ChainAdapter` trait: 지갑 주소 → 중립 레코드 목록(시간 오름차순). 어댑터가 방향(입금/출금)까지 판정해 반환. `detect_chain`(주소 형식→체인 추정)·`AnyAdapter`(enum 정적 디스패치)·`make_adapter`(체인 이름→어댑터, EVM 키 필수 검사) — 두 바이너리 공용. `fetch_transfers_between(from_ts, to_ts)`: 구간 조회 — 기본 구현은 전체 조회 위임(호출측 시각 필터 필요), EVM은 블록 범위로 오버라이드
  * `evm.rs` — EVM 어댑터: Etherscan V2 멀티체인(일반 트랜잭션+ERC-20 통합, 같은 시각이면 수수료 행이 토큰 행보다 앞). 구간 조회는 `getblocknobytime`으로 타임스탬프→블록 범위 변환 — 대량 활동 지갑에서 "최초 1만 건" 상한에 조회 창이 잘리는 문제 방지. 무료 플랜 호출 제한(3/s) 대응 호출 간 페이싱 350ms
  * `xlsx.rs` — xlsx 출력(rust_xlsxwriter): `write`(거래내역 — 일련번호 숫자)·`write_trace`(자금추적 트리 — 일련번호 계층 텍스트) + '설명서' 시트. 주소·tx hash 셀에는 체인 탐색기 하이퍼링크(EVM은 alloy-chains의 etherscan_urls, bitcoin=mempool.space, solana=Solscan, xrp=XRPSCAN) — 표시값은 주소/해시 그대로라 재가공 규칙 불변
  * `bitcoin.rs` — 비트코인 어댑터: mempool.space Esplora API(키 불필요), UTXO 입출력을 지갑 기준 합산해 트랜잭션당 순유입/순유출 한 행, 출금 행에 수수료 분리. 페이지네이션 상한 1000건
  * `solana.rs` — 솔라나 어댑터: 공식 JSON-RPC(키 불필요, `SOLANA_RPC_URL`로 교체 가능). SOL은 pre/post 잔액 델타(수수료 지불자면 분리), SPL 토큰은 mint별 델타. 심볼은 주요 mint(USDC/USDT/wSOL)만 내장 매핑, 그 외 mint 축약 표기·KRW 빈 칸. 상대방 주소 미기재(명령어 파싱 없이 특정 곤란), 상한 200건
  * `xrp.rs` — XRP Ledger 어댑터: 공개 JSON-RPC xrplcluster.com(키 불필요, `XRPL_RPC_URL`로 교체 가능), `account_tx` 마커 페이지네이션(상한 1000건). Payment는 `delivered_amount`(부분지불 안전) 기준, IOU는 통화코드(hex면 ASCII 복원)+발행자 비고. 그 외 유형(OfferCreate 등)은 메타 잔액 변화(AffectedNodes: AccountRoot=XRP, RippleState=IOU)로 실이동 추적 — 남의 트랜잭션이 지갑 오퍼를 체결한 수동 체결도 기록되며, 변화 없으면(미체결 오퍼·TrustSet 등)·실패면 개시자 수수료 행만. 시각은 리플 에포크(2000-01-01)를 유닉스로 변환
  * `tx.rs` — 미구현, `lib.rs`에 미등록
* `crates/pol-coin-ledger` — CLI 바이너리 (거래내역 조회 — 은행 거래내역 형태의 원장 출력). core 어댑터로 조회하고 필터·시세·xlsx는 중립 레코드만 소비. clap 기반 옵션: `--api-key`(env: `ETHERSCAN_API_KEY` — EVM 필수, bitcoin 불필요), `--wallet`(env: `WALLET_ADDRESS`, 체인 형식의 주소 문자열), `--tx`(타겟 트랜잭션 해시, 선택), `--chain`(EVM 이름/체인 ID, bitcoin, solana, xrp. 생략 시 지갑 주소 형식으로 추정: `1…`/`3…`/`bc1…`→bitcoin, `r…` 25~35자→xrp, Base58 36~44자→solana, 그 외→mainnet. 실검증(2026-07): mainnet·polygon·arbitrum은 무료 API 플랜에서 동작하나 BSC·Base·Optimism은 유료 플랜 전용. 폴리곤 네이티브 심볼 POL은 Binance 상장(2024-09) 이전 날짜의 시세가 비므로 MATIC 별칭 폴백이 향후 과제), `--from`/`--to`(조회 날짜 범위 `YYYY-MM-DD`, 양끝 포함, `setting.toml` 타임존 기준으로 해석해 내부 UTC로 변환; 기본값은 실행일 — 생략 시 실행 당일 1일만 조회), `--output`(xlsx 저장 경로 — xlsx는 항상 저장되며 미지정 시 `<지갑앞8자>_<시작일>_<종료일>.xlsx` 자동 생성. 시트 2장: '거래내역'(17컬럼 스펙) + '설명서'(컬럼·규칙 설명). 지갑명의자는 빈 칸, KRW가치는 `PriceBook` 일별 시세로 자동 계산 — 시세 없는 토큰(미상장·스캠)은 빈 칸)
* `crates/pol-coin-tracker` — CLI 바이너리 (자금 흐름 추적). 특정 가상자산이 루트 지갑에서 분산되는 경로를 BFS로 추적해 트리를 '자금추적' 시트에 기록 (`src/trace.rs`). 일련번호는 계층 텍스트: 루트 0, 직후자식 1·2·3…, 1의 자식 1-1·1-2… (셀 형식 규칙의 명시적 예외). clap 옵션: `--asset`(자산 심볼, 필수), `--from`(필수)/`--to`(기본 실행일), `--tx`(루트 유출을 특정 해시로 한정), `--depth`(기본 5), `--max-children`(노드당 자식 상한, 금액 상위 순 — 기본 10, 초과분은 마지막 자식 비고에 "외 N건 생략"), `--max-wallets`(총 조회 지갑 상한, 기본 100), `-o`(기본 `trace_<지갑앞8자>_<자산>.xlsx`); `--wallet`/`--chain`/`--api-key`는 ledger와 동일. 추적 규칙: 각 노드는 자산 수신 시각 이후의 유출만 자식으로, 자산 동일성은 심볼+토큰 식별자(비고의 ERC-20/SPL/IOU — 스캠 심볼 위조 방지), 실패 전송 제외, 방문 지갑 재유입은 행만 기록하고 확장 안 함(비고 "기추적 지갑", 순환 방지), 지갑당 구간 조회(`fetch_transfers_between` — 수신시각~종료일) 1회+300ms 간격

# features
* 모든 암호화폐와 이더리움 같은 네트워크의 토큰들도 모두 지원해야 함
* 토큰 스왑을 거래내역의 일종으로 변환해서 치환
* 거래비용(수수료)은 각 레코드의 Fee 컬럼에 표시
* 가격은 트랜잭션 당시 USD 기준으로 조회하되, 출력(xlsx)에는 KRW 환산 가치만 표시
* 최종적으로 기준지갑에 들어오고 나간 자산만 요약(Net Flow)
* 여러 지갑으로 나갔으면 각각을 레코드로 기록

# 결과물 xlsx 예시

| 일련번호 | 종류(입금 or 출금) | 기준지갑주소 | 지갑명의자 | 보낸지갑주소 | 보낸지갑명의자 | 받은지갑주소 | 받은지갑명의자 | 거래날짜 | 거래시간 | 코인/토큰종류 | 수량 | KRW가치 | 블록체인이름 | Fee | tx hash | 비고 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|

기재 규칙: 보낸·받은 양쪽 지갑주소·명의자는 항상 기재. 종류=출금이면 보낸지갑주소·명의자에, 종류=입금이면 받은지갑주소·명의자에 기준지갑의 정보가 들어간다.

데이터 셀 형식(재가공 편의): 일련번호·수량·KRW가치·Fee는 숫자 셀, 나머지는 텍스트 셀. 값이 없으면 빈 셀 — 한 컬럼에 형식을 섞지 않는다. 예외: tracker의 '자금추적' 시트 일련번호는 계층 번호(0, 1, 1-1…)라 텍스트 셀.
