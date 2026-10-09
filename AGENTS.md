# Repository Guidelines

## 프로젝트 개요

`pol-coin-tracer`는 여러 블록체인의 지갑 거래를 체인 중립적인
`TransferRecord`로 변환하고, 은행 거래내역 형태의 XLSX 원장 또는 자금 흐름
추적 트리로 출력하는 한글 Rust 프로젝트다.

- 문서와 코드 주석은 한글을 우선한다.
- Rust edition 2024 Cargo workspace이며 Linux와 Windows에서 동작해야 한다.
- 플랫폼 종속 API와 경로를 공용 코드에 넣지 않는다.
- 사용자 기능과 CLI 사용법은 `README.md`를 기준으로 한다. 이 문서는 에이전트가
  코드를 변경할 때 지켜야 할 구현 규칙과 주의사항을 다룬다.

## 워크스페이스 구조

- `crates/pol-coin-core`: 체인 어댑터, 공통 레코드, 시세, XLSX 출력
- `crates/pol-coin-ledger`: 거래내역 조회 workflow 라이브러리와 CLI
- `crates/pol-coin-tracker`: 자금 흐름 BFS workflow 라이브러리와 CLI
- `crates/pol-coin-analyzer`: 두 workflow를 직접 호출하는 Windows 전용 WinSafe
  GUI. 비 Windows에서는 스텁 `main`만 빌드한다.

핵심 모듈은 다음과 같다.

- `provider.rs`: `ChainAdapter`, `AnyAdapter`, 주소 기반 체인 감지 및 어댑터 생성
- `record.rs`: `TransferRecord`, 스왑 표기, 전방 누적/현재 잔고 기준 역산
- `evm.rs`, `bitcoin.rs`, `solana.rs`, `xrp.rs`, `tron.rs`, `ton.rs`: 체인별 어댑터
- `settings.rs`: 표시 타임존 설정과 날짜 경계 변환
- `value_usd.rs`: Binance 일봉과 Frankfurter 환율 기반 KRW 가치 계산
- `xlsx.rs`: ledger/tracker XLSX와 설명서 시트 생성
- `pol-coin-tracker/src/trace.rs`: 자산 흐름 BFS

관련 설계·검증 문서는 다음과 같다.

- `TEST.md`: 실제 블록 탐색기 거래와 XLSX를 비교하는 수동 검증 계획
- `WALLET_INFO.md`: 공개 지갑정보 worksheet 추가 설계 계획

## 빌드와 검증

워크스페이스 루트에서 다음을 기본 검증으로 사용한다.

```sh
cargo fmt --all --check
cargo check --workspace
cargo test --workspace
```

일반 CLI 실행:

```sh
cargo run -p pol-coin-ledger -- --help
cargo run -p pol-coin-tracker -- --help
```

네트워크 실조회는 API 쿼터와 외부 장애의 영향을 받으므로 기본 테스트에 포함하지
않는다. 실조회가 필요한 경우 사용할 주소, 기간, 체인과 API 비용을 확인하고 최소
범위로 실행한다. API 키나 지갑 주소를 명령 출력, 커밋, 문서 예시에 노출하지 않는다.

### Windows GUI

`pol-coin-analyzer`는 `i686-pc-windows-msvc` 전용이다. 크레이트 디렉터리의
`.cargo/config.toml`이 타겟을 지정하므로 다음처럼 빌드한다.

```sh
cd crates/pol-coin-analyzer
cargo build --release
```

WSL에서는 루트 `.cargo/config.toml`의 `msvc-wsl-rust` 링커 경로가 현재 환경과
맞아야 한다. 루트에서 수행하는 `cargo build`/`cargo test`는 Linux 타겟의 GUI
스텁을 사용한다.

WSL에서 GUI 스모크 테스트를 `timeout`으로 종료하면 Windows 프로세스가 남을 수
있다. 남은 `pol-coin-analyzer.exe`가 실행 파일을 점유하면 이후 실행이
`0xC0000005`로 실패할 수 있으므로 테스트 후 Windows 쪽 프로세스가 종료됐는지
확인한다.

## 핵심 도메인 불변조건

### 시간과 조회 범위

- 내부 시간은 전부 `DateTime<Utc>`로 처리한다.
- 날짜 입력은 `setting.toml`의 IANA 타임존으로 해석한다. 설정이 없거나 파일이
  없으면 `Asia/Seoul`을 사용한다.
- 출력할 때만 표시 타임존으로 변환한다.
- `--from`과 `--to`는 양끝 날짜를 포함한다. 내부 구간은 `[from_ts, to_ts)`다.
- ledger 잔고는 조회 시작일 이전 이력도 필요하다. 전체 이력을 누적한 후 표시
  구간만 잘라야 한다.

### `TransferRecord`

- 모든 어댑터는 시간 오름차순의 체인 중립 레코드를 반환한다.
- `Direction::Out`이면 기준지갑이 `from`, `Direction::In`이면 기준지갑이 `to`다.
- 수량과 수수료는 사람이 읽는 코인 단위다. 원시 wei/satoshi/drop/lamport 등을
  그대로 저장하지 않는다.
- 입금 행에는 원칙적으로 상대방이 부담한 수수료를 기록하지 않는다. TON처럼 기준
  계정 자체가 수신 처리 수수료를 부담하는 체인은 예외다.
- 토큰 행의 수수료도 네이티브 코인 잔고에서 차감한다.
- 같은 해시에서 서로 다른 자산의 순유출과 순유입이 함께 발생하면 모든 관련 행에
  `스왑(A→B)`를 표시한다. 수수료 전용 행과 같은 자산의 더스트 환불은 판정을
  왜곡하면 안 된다.
- 토큰 동일성은 심볼만으로 판단하지 않는다. ERC-20 계약, SPL mint, XRP IOU
  발행자 등 식별자를 함께 사용한다.

### 잔고

- ledger의 `balance`는 해당 거래 직후 기준지갑의 해당 자산 잔고다.
- 기본 계산은 과거부터 시간순으로 누적한다.
- 조회 상한 때문에 과거가 잘려 음수 잔고가 생기면, 지원 어댑터(현재 Tron과 TON)의
  온체인 현재 잔고를 닻으로 뒤에서 역산한다.
- 부동소수점 오차 때문에 완전히 소진된 잔고가 미세한 음수로 보이지 않도록 현재
  규모 기반 정리 규칙을 유지한다.

### XLSX 계약

출력 컬럼 순서와 타입은 외부 재가공 계약이다. 임의로 바꾸지 않는다.

1. 일련번호
2. 종류
3. 지갑명의자
4. 보낸지갑주소
5. 보낸지갑명의자
6. 받은지갑주소
7. 받은지갑명의자
8. 거래날짜
9. 거래시간
10. 코인/토큰종류
11. 수량
12. KRW가치
13. 잔고
14. 블록체인이름
15. Fee
16. tx hash
17. 비고

- ledger의 일련번호, 수량, KRW가치, 잔고, Fee는 숫자 셀이다.
- 나머지는 텍스트 셀이며 값이 없으면 빈 셀로 둔다.
- tracker 일련번호는 `0`, `1`, `1-1` 형태라 텍스트 셀이다.
- 주소와 트랜잭션 해시의 표시값은 원문을 유지하고 탐색기 하이퍼링크만 추가한다.
- 데이터 시트와 `설명서` 시트를 함께 생성한다.

## 체인 어댑터별 주의사항

### EVM

- Etherscan V2의 일반, ERC-20, 내부 트랜잭션을 모두 병합한다.
- Etherscan V2는 `reqwest`로 직접 호출한다. Windows MSVC 교차 빌드에서 C 암호화
  provider를 요구하는 의존성을 다시 추가하지 않는다.
- 내부 트랜잭션은 스왑 결과와 컨트랙트 경유 네이티브 이동에 필수다. 실패 또는
  0값 내부 이동은 제외한다.
- 수수료는 기준지갑이 개시한 일반 트랜잭션 행에 한 번만 기록한다.
- 같은 시각에는 일반/수수료 행이 토큰과 내부 이동보다 먼저 와야 한다.
- 기간을 블록 범위로 변환해 Etherscan 10,000건 상한에 조회 창이 잘리지 않게 한다.
- 무료 플랜 3회/초 제한을 고려한 호출 간 페이싱을 유지한다.

### Bitcoin

- mempool.space Esplora의 UTXO 입력과 출력을 기준지갑 관점에서 합산해 트랜잭션당
  순입금 또는 순출금 한 행으로 만든다.
- 출금은 거스름돈과 수수료를 분리한다. 미확정 거래와 순변화 0은 제외한다.
- 페이지네이션 상한은 1,000건이다.

### Solana

- SOL은 pre/post 잔액 차이에서 수수료를 분리하고, SPL은 소유자별 토큰 잔액
  델타를 mint 단위로 합산한다.
- 주요 mint 외에는 축약 mint를 심볼로 사용하며 KRW 시세가 없을 수 있다.
- 명령어 파싱 없이 상대방을 추측하지 않는다. 조회 상한은 200건이다.

### XRP Ledger

- `AffectedNodes`의 `AccountRoot`와 `RippleState` 잔액 변화가 실제 자산 이동의
  기준이다. `delivered_amount`만으로 계산하지 않는다.
- 교차통화 결제, 부분지불, `OfferCreate`, 타인이 기준지갑의 대기 오퍼를 체결한
  경우도 기록해야 한다.
- XRP 수수료는 트랜잭션 개시자에게만 적용한다. XRP Ledger epoch를 Unix epoch로
  변환한다. 페이지네이션 상한은 1,000건이다.

### Tron

- 네이티브 TRX, TRC-20, 컨트랙트 호출과 내부 TRX 이동을 병합한다.
- TronGrid v1 내부 이동의 `data.call_value["_"]`만 네이티브 TRX로 취급한다.
- 실패한 기준지갑 개시 거래는 수수료 전용 행을 남긴다.
- 주소 변환은 hex41과 Base58Check 양쪽을 검증한다.
- 시간 구간은 밀리초 `min_timestamp`/`max_timestamp`로 넘긴다.
- TRC-10 수량, 스테이킹과 보팅 보상은 현재 미지원이다. 엔드포인트별 상한은
  1,000건이다.

### TON

- 주소는 `tonlib-core`의 `TonAddress`로 friendly/raw 변환과 검증을 한다.
- 계정 트랜잭션의 `in_msg`와 `out_msgs`를 기록하고 계정 부담 `total_fees` 및 필요한
  `fwd_fee`를 잔고 계산에 포함한다.
- aborted 트랜잭션의 입금도 유효할 수 있으므로 버리지 않는다. bounce 반환은
  비고에 표시한다.
- Jetton은 별도 엔드포인트와 마스터 메타데이터로 심볼/정밀도를 얻는다. USDT처럼
  오프체인 메타데이터를 쓰는 주요 토큰의 내장 폴백을 유지한다.
- 스토리지 임대료는 트랜잭션 없이 차감될 수 있어 미세한 잔고 차이가 생길 수 있다.
  엔드포인트별 상한은 1,000건이다.

## Tracker 규칙

- 각 노드는 자산을 수신한 시각 이후의 유출만 자식으로 확장한다.
- 루트의 `--tx`는 첫 세대 유출만 해당 해시로 제한한다.
- 자식은 금액 내림차순으로 고르고 `max_children` 초과분을 마지막 포함 행의 비고에
  표시한다.
- 방문한 지갑으로 재유입되면 행은 기록하되 다시 확장하지 않는다.
- `max_depth`와 `max_wallets`를 지켜 API 사용량과 순환을 제한한다.
- 지갑 조회 사이의 페이싱을 제거하지 않는다.

## GUI 규칙

- GUI는 `pol-coin-ledger`와 `pol-coin-tracker`의 라이브러리 API를 워커 스레드에서
  직접 호출한다. 별도 CLI 실행 파일에 의존하거나 도메인 로직을 GUI에 복제하지
  않는다.
- 배포물은 `pol-coin-analyzer.exe` 하나만으로 거래내역·자금추적 기능이 동작해야
  한다. `crt-static` 설정을 유지해 Visual C++ 재배포 패키지도 요구하지 않는다.
- API 키 콤보 히스토리는 세션 안에서만 유지하고 `%APPDATA%` 파일에 저장하지 않는다.
- WinSafe 0.0.28은 창당 마지막 user event 등록만 실행하므로 `wm_create` 핸들러를
  같은 창에 여러 번 등록하지 않는다.
- WinSafe의 `IsDialogMessage`가 Edit의 `Esc`를 dialog 취소로 처리하지 않도록 Edit
  서브클래스의 `WM_GETDLGCODE`/`Esc` 방어를 유지한다.
- 날짜 입력은 `DTS_SHOWNONE | DTS_SHORTDATECENTURYFORMAT` Date and Time Picker를
  사용한다. 펼침형 월간 달력을 유지하도록 `DTS_UPDOWN`을 추가하지 않는다.
- 클래식 콤보박스는 생성 높이가 드롭다운 전체 높이다. 생성 후 `SetWindowPos`로
  충분한 목록 높이를 확보하는 로직을 유지한다.
- 이 크레이트는 32비트 타겟이다. WinSafe 0.0.28 COM 파일 대화상자는 Rust ABI
  vtable 때문에 스택을 손상시킬 수 있으므로 사용하지 않는다.
- workflow는 워커 스레드의 Tokio 런타임에서 실행하고, 실행 중 버튼 비활성과 출력
  크기 제한을 유지한다.
- `폴더 열기`는 출력 XLSX 경로의 상위 디렉터리를 Windows Shell로 열며, 자동
  파일명을 쓸 때는 현재 작업 디렉터리를 연다.

## 보안과 설정

- API 키, 개인키, 시드 문구, 사용자 지갑 주소를 소스에 하드코딩하거나 커밋하지
  않는다. 환경변수 또는 CLI 인자로 주입한다.
- 지원 환경변수는 `ETHERSCAN_API_KEY`, `WALLET_ADDRESS`, `SOLANA_RPC_URL`,
  `XRPL_RPC_URL`, `TRONGRID_API_KEY`, `TONCENTER_API_KEY`다.
- 테스트 fixture에는 비밀이 아닌 공개 체인의 확정 거래 주소와 해시만 사용할 수
  있다. fixture의 출처, 체인, 지갑 관점, 거래 해시와 수집 시점을 기록한다.

## 테스트 작성 지침

- 파서와 도메인 계산은 네트워크 없는 결정적 단위 테스트로 작성한다.
- 실제 거래 회귀 테스트는 공개 메인넷 API 응답을 JSON fixture로 저장하고, 이를
  `TransferRecord`로 재생한 결과를 검증한다. 생성된 XLSX만 golden input으로 삼지
  않는다.
- fixture는 `crates/pol-coin-core/fixtures/<체인>/`에 원시 응답 그대로 두고, 출처와
  수집 시점은 같은 디렉터리의 `README.md`에 기록한다. 어댑터의 `merge_records`로
  재생하는 `fixture_*` 테스트를 해당 어댑터 모듈에 둔다.
- 기본 테스트에서 실시간 API를 호출하지 않는다. 선택적 live smoke test는 명시적인
  환경변수와 `#[ignore]`를 사용한다.
- 실제 fixture는 최소한 방향, 주소, 자산 식별자, 수량, 수수료, 해시, 시각, 정렬,
  비고를 검증한다. 숫자는 원시 단위 변환에 맞는 작은 허용 오차로 비교한다.
- EVM 내부 이동/스왑, Bitcoin 거스름돈, Solana fee payer와 SPL, XRP 교차통화와
  수동 오퍼 체결, Tron 내부 이동/수수료 대납, TON aborted/bounce/Jetton을 우선
  회귀 사례로 유지한다.
- 버그 수정에는 가능하면 수정 전 실패하고 수정 후 통과하는 회귀 테스트를 추가한다.

## 문서 동기화

사용자에게 보이는 옵션, 지원 체인, 제한 또는 출력 형식이 바뀌면 `README.md`와 이
문서를 함께 갱신한다. 실제 거래 검증 절차가 바뀌면 `TEST.md`, 공개 지갑정보
worksheet 설계가 바뀌면 `WALLET_INFO.md`도 함께 갱신한다. `CLAUDE.md`는 도구
호환용 진입점이며 상세 규칙의 단일 원본은 이 `AGENTS.md`다.
