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
* `foundry-block-explorers`(Etherscan V2 멀티체인 API) + `alloy-chains` + `tokio`.

**규칙: API 키·지갑 주소는 소스에 하드코딩하지 말 것.** 환경변수로 주입할 것 (예: `Client::new_from_env`).

**시간 처리 규칙: 내부는 전부 UTC(`DateTime<Utc>`)로 처리하고, 출력·표시할 때만 타임존 변환.** 표시 타임존은 `setting.toml`의 `timezone`(IANA 이름, 예: `"Asia/Seoul"`)으로 사용자가 지정하며, 파일이나 항목이 없으면 기본값 KST.

## Build
Windows 전용(WinSafe)인 GUI는 타겟이 `i686-pc-windows-msvc`다
(`.cargo/config.toml`에 설정됨 → `--target` 불필요).
- `cargo build`: WSL에서는 [msvc-wsl-rust](/mnt/wsl/home/seph/prj/msvc-linker) 링커가 필요
  (`.cargo/config.toml`의 `linker` 경로를 환경에 맞게 수정).
- `cargo check`: 링크를 하지 않으므로 링커 없이 WSL에서 타입 검증 가능.
- **GUI 스모크 테스트 주의**: WSL에서 `timeout N ...exe`로 죽이면 WSL 쪽 브리지만 죽고
  Windows 프로세스는 창 없이 남는다. 이 좀비들이 exe 이미지 섹션을 잡고 있으면 이후
  \\wsl 경로에서의 실행이 즉사(0xC0000005)하거나 창 없이 매달리는 것처럼 보인다 —
  테스트 후 `Get-Process pol-coin-analyzer | Stop-Process -Force`로 정리할 것.

# 구조
* `crates/pol-coin-core` — 핵심 도메인 라이브러리
  * `settings.rs` — `setting.toml` 로더 (`timezone` 설정, 기본 KST) + `day_start_utc`(표시 타임존 날짜 → UTC 초)
  * `value_usd.rs` — `PriceBook`: 일별 USD 시세(Binance 공개 일봉, USDT 마켓 근사 — 키 불필요)와 USD/KRW 환율(Frankfurter/ECB) 조회, KRW 환산. UTC 날짜 기준 일 단위 종가 근사. `for_records`: 레코드 목록에 필요한 시세만 일괄 조회(실패 시 경고 후 빈 테이블)
  * `record.rs` — 체인 중립 `TransferRecord`/`Direction`: 모든 체인 어댑터의 공통 출력 형식. `annotate_swaps`: 같은 해시 안에 순유출·순유입 자산이 공존하면 모든 행 비고에 `스왑(A→B)` 표기 (자산별 순액 기준이라 더스트 환불에 안전, 수수료 전용 행은 판정 제외). `annotate_balances`: 자산별 잔고를 시간순 누적해 각 행에 기록 — 수수료는 네이티브 코인에서 차감(토큰 행에 붙은 수수료도 마찬가지), f64 누적 오차는 금액 규모 기준으로 정리(소진된 잔고가 −1e-11로 보이지 않게)
  * `provider.rs` — `ChainAdapter` trait: 지갑 주소 → 중립 레코드 목록(시간 오름차순). 어댑터가 방향(입금/출금)까지 판정해 반환. `detect_chain`(주소 형식→체인 추정)·`AnyAdapter`(enum 정적 디스패치)·`make_adapter`(체인 이름→어댑터, EVM 키 필수 검사) — 두 바이너리 공용. `fetch_transfers_between(from_ts, to_ts)`: 구간 조회 — 기본 구현은 전체 조회 위임(호출측 시각 필터 필요), EVM은 블록 범위로 오버라이드
  * `evm.rs` — EVM 어댑터: Etherscan V2 멀티체인(일반 트랜잭션+ERC-20+**내부 트랜잭션** 통합, 같은 시각이면 수수료 행이 토큰·내부 행보다 앞). 내부 트랜잭션(컨트랙트 경유 네이티브 코인 이동 — 스왑 결과·거래소 출금)은 잔고 정확성에 필수라 반드시 포함하며 실패(`isError≠0`)·0값은 제외. 수수료는 **보낸 행에만** 기재(입금 행 수수료는 상대방 부담). 구간 조회는 `getblocknobytime`으로 타임스탬프→블록 범위 변환 — 대량 활동 지갑에서 "최초 1만 건" 상한에 조회 창이 잘리는 문제 방지. 무료 플랜 호출 제한(3/s) 대응 호출 간 페이싱 350ms
  * `xlsx.rs` — xlsx 출력(rust_xlsxwriter): `write`(거래내역 — 일련번호 숫자)·`write_trace`(자금추적 트리 — 일련번호 계층 텍스트) + '설명서' 시트. 주소·tx hash 셀에는 체인 탐색기 하이퍼링크(EVM은 alloy-chains의 etherscan_urls, bitcoin=mempool.space, solana=Solscan, xrp=XRPSCAN, tron=OKLink — Tronscan은 `#` 해시 라우팅이라 Excel이 조각을 버려 링크가 깨짐) — 표시값은 주소/해시 그대로라 재가공 규칙 불변
  * `bitcoin.rs` — 비트코인 어댑터: mempool.space Esplora API(키 불필요), UTXO 입출력을 지갑 기준 합산해 트랜잭션당 순유입/순유출 한 행, 출금 행에 수수료 분리. 페이지네이션 상한 1000건
  * `solana.rs` — 솔라나 어댑터: 공식 JSON-RPC(키 불필요, `SOLANA_RPC_URL`로 교체 가능). SOL은 pre/post 잔액 델타(수수료 지불자면 분리), SPL 토큰은 mint별 델타. 심볼은 주요 mint(USDC/USDT/wSOL)만 내장 매핑, 그 외 mint 축약 표기·KRW 빈 칸. 상대방 주소 미기재(명령어 파싱 없이 특정 곤란), 상한 200건
  * `ton.rs` — TON(텔레그램) 어댑터: toncenter v3 공개 인덱서(키 없이 약 1건/초, `TONCENTER_API_KEY`로 상향). 주소 처리(EQ…/UQ…/raw 변환·검증)는 ston-fi tonlib-rs의 순수 Rust `tonlib-core`(TonAddress) 사용 — tonlib-client는 C++ tonlibjson 필요라 배제. 계정 트랜잭션의 in_msg/out_msgs value(나노톤)를 기록하며 **total_fees는 그 트랜잭션의 계정이 부담하므로 입금 행에도 소액 수수료 기재**, 발신 메시지의 fwd_fee도 Fee에 합산(잔고 일치 공식: 입금−출금−total_fees−fwd_fee, 실검증 완료 — EVM·BTC와 다름). **aborted 트랜잭션도 입금액은 유효**해 그대로 기록(미초기화 지갑 첫 송금이 aborted로 표기됨), 바운스 반환은 비고 표기. Jetton(USDT 포함)은 별도 엔드포인트+마스터 메타데이터 조회(런타임 캐시, USDT는 오프체인 URI라 내장 매핑 보완). 구간 조회 start/end_utime 오버라이드(start=0은 느린 전체 스캔이라 생략). 스토리지 임대료는 트랜잭션 없이 차감돼 잔고가 미세하게 어긋날 수 있음. 상한 엔드포인트당 1000건 — 최신부터 내림차순으로 받아 정렬(초과 시 과거가 잘리고 잔고 부정확 경고)
  * `tron.rs` — Tron 어댑터: TronGrid v1 공개 API(키 없이 동작, `TRONGRID_API_KEY`로 쿼터 상향). 네이티브 TRX(TransferContract)+컨트랙트 호출+**내부 트랜잭션**(v1 스키마는 raw 노드와 달리 `from_address`/`to_address`+`data.call_value{"_": sun}` — 컨트랙트 지갑·수수료 대납형 유출은 여기로만 잡힘)+TRC-20(별도 엔드포인트, Base58 주소) 병합. 수수료는 개시자 행에만, 실패 시 수수료 행만(XRP와 동일). hex41↔Base58Check 변환은 bs58+sha2. 구간 조회는 `min/max_timestamp`(ms) 오버라이드. TRC-10은 정밀도 미조회라 수량 미기록(개시 수수료만), 스테이킹·보팅 보상은 미기록이라 활발한 스테이킹 지갑은 잔고가 어긋날 수 있음. 페이지네이션 fingerprint 커서, 엔드포인트당 상한 1000건 — **최신부터 내림차순으로 받아 정렬**(비트코인과 동일: 초과 시 과거가 잘리고 잔고 부정확 경고)
  * `xrp.rs` — XRP Ledger 어댑터: 공개 JSON-RPC xrplcluster.com(키 불필요, `XRPL_RPC_URL`로 교체 가능), `account_tx` 마커 페이지네이션(상한 1000건). **모든 유형을 메타 잔액 변화(AffectedNodes: AccountRoot=XRP, RippleState=IOU)로 기록** — 기준지갑의 실제 자산 이동은 이것이 유일한 진실원이라, Payment의 `delivered_amount`(수취인이 받은 것) 기준으로는 어긋나는 교차통화 결제(XRP를 팔아 IOU를 전달)·부분지불도 정확하다. IOU는 통화코드(hex면 ASCII 복원)+발행자 비고, 상대방 주소는 Payment에서만 특정. 남의 트랜잭션이 지갑 오퍼를 체결한 수동 체결도 기록되며, 잔액 변화가 없으면(미체결 오퍼·TrustSet 등)·실패면 개시자 수수료 행만. 시각은 리플 에포크(2000-01-01)를 유닉스로 변환
* `crates/pol-coin-ledger` — CLI 바이너리 (거래내역 조회 — 은행 거래내역 형태의 원장 출력). core 어댑터로 조회하고 필터·시세·xlsx는 중립 레코드만 소비. clap 기반 옵션:
  * `--wallet`(env: `WALLET_ADDRESS`) — 체인 형식의 지갑 주소 문자열
  * `--api-key`(env: `ETHERSCAN_API_KEY`) — EVM 필수, bitcoin 등은 불필요
  * `--chain` — EVM 이름/체인 ID, bitcoin, solana, xrp, tron. 생략 시 지갑 주소 형식으로 추정(`1…`/`3…`/`bc1…`→bitcoin, `r…` 25~35자→xrp, `T…` 34자→tron, Base58 36~44자→solana, 그 외→mainnet)
  * `--tx` — 타겟 트랜잭션 해시로 한정 (선택)
  * `--from`/`--to` — 조회 날짜 범위 `YYYY-MM-DD`(양끝 포함), `setting.toml` 타임존 기준으로 해석해 내부 UTC로 변환. 기본값은 실행일 — 생략 시 실행 당일 1일만 조회
  * `--output` — xlsx 저장 경로. xlsx는 항상 저장되며 미지정 시 `<지갑앞10자>_<시작일>_<종료일>.xlsx` 자동 생성
  * 출력: 시트 2장 — '거래내역'(17컬럼 스펙) + '설명서'(컬럼·규칙 설명). 지갑명의자는 빈 칸, KRW가치는 `PriceBook` 일별 시세로 자동 계산(시세 없는 미상장·스캠 토큰은 빈 칸)
  * 잔고 계산을 위해 **조회 창 이전 이력까지 받아**(`fetch_transfers_between(0, to_ts)`) 누적한 뒤 표시만 창으로 자름. 음수 잔고가 감지되면(=조회 상한으로 과거 이력 잘림) 어댑터의 `fetch_current_balances`(tron·ton 구현)로 **온체인 현재 잔고를 닻 삼아 뒤에서 역산 보정**(`annotate_balances_anchored`) — 대량 활동 지갑도 창 안의 잔고가 온체인과 일치(실검증: 거래소급 Tron 지갑에서 TRX·USDT 일치). 닻 미지원 체인은 기존 경고 출력
  * 실검증(2026-07): mainnet·polygon·arbitrum은 무료 API 플랜에서 동작하나 BSC·Base·Optimism은 유료 플랜 전용. 폴리곤 네이티브 심볼 POL은 Binance 상장(2024-09) 이전 날짜의 시세가 비므로 MATIC 별칭 폴백이 향후 과제
* `crates/pol-coin-tracker` — CLI 바이너리 (자금 흐름 추적). 특정 가상자산이 루트 지갑에서 분산되는 경로를 BFS로 추적해 트리를 '자금추적' 시트에 기록 (`src/trace.rs`)
  * 일련번호는 계층 텍스트: 루트 0, 직후자식 1·2·3…, 1의 자식 1-1·1-2… (셀 형식 규칙의 명시적 예외)
  * clap 옵션: `--asset`(자산 심볼, 필수), `--from`(필수)/`--to`(기본 실행일), `--tx`(루트 유출을 특정 해시로 한정), `--depth`(기본 5), `--max-children`(노드당 자식 상한, 금액 상위 순 — 기본 10, 초과분은 마지막 자식 비고에 "외 N건 생략"), `--max-wallets`(총 조회 지갑 상한, 기본 100), `-o`(기본 `track_<지갑앞10자>_<자산>.xlsx`); `--wallet`/`--chain`/`--api-key`는 ledger와 동일
  * 추적 규칙: 각 노드는 자산 수신 시각 이후의 유출만 자식으로. 자산 동일성은 심볼+토큰 식별자(비고의 ERC-20/SPL/IOU — 스캠 심볼 위조 방지). 실패 전송은 제외. 방문 지갑 재유입은 행만 기록하고 확장 안 함(비고 "기추적 지갑", 순환 방지)
  * API 사용: 지갑당 구간 조회(`fetch_transfers_between` — 수신시각~종료일) 1회 + 300ms 간격

# features
* 모든 암호화폐와 이더리움 같은 네트워크의 토큰들도 모두 지원해야 함
* 토큰 스왑을 거래내역의 일종으로 변환해서 치환
* 거래비용(수수료)은 각 레코드의 Fee 컬럼에 표시
* 가격은 트랜잭션 당시 USD 기준으로 조회하되, 출력(xlsx)에는 KRW 환산 가치만 표시
* 최종적으로 기준지갑에 들어오고 나간 자산만 요약(Net Flow)
* 여러 지갑으로 나갔으면 각각을 레코드로 기록

# 결과물 xlsx 예시

| 일련번호 | 종류(입금 or 출금) | 지갑명의자 | 보낸지갑주소 | 보낸지갑명의자 | 받은지갑주소 | 받은지갑명의자 | 거래날짜 | 거래시간 | 코인/토큰종류 | 수량 | KRW가치 | 잔고 | 블록체인이름 | Fee | tx hash | 비고 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|

기재 규칙: 보낸·받은 양쪽 지갑주소·명의자는 항상 기재. 종류=출금이면 보낸지갑주소·명의자에, 종류=입금이면 받은지갑주소·명의자에 기준지갑의 정보가 들어간다.

잔고: 그 거래 직후 기준지갑의 해당 자산 잔고 (ledger만 계산 — 조회 시작일 이전 이력까지 누적, 수수료는 네이티브 코인에서 차감. tracker의 '자금추적' 시트는 빈 칸). 실검증(2026-07): mainnet·bitcoin·xrp·tron(TRX·USDT, 컨트랙트 지갑 포함)·ton(TON·jetton)에서 최종 잔고가 온체인 실제 잔고와 일치.

데이터 셀 형식(재가공 편의): 일련번호·수량·KRW가치·잔고·Fee는 숫자 셀, 나머지는 텍스트 셀. 값이 없으면 빈 셀 — 한 컬럼에 형식을 섞지 않는다. 예외: tracker의 '자금추적' 시트 일련번호는 계층 번호(0, 1, 1-1…)라 텍스트 셀.

# GUI:  crates/pol-coin-analyzer
* Windows 전용 GUI (winsafe 0.0.28, `windows_subsystem = "windows"`). 리눅스에서는 안내문 스텁 main만 컴파일되어 workspace 빌드·테스트가 유지됨
* '거래내역 (ledger)'/'자금추적 (tracker)' 두 탭(`gui::Tab`+`TabPage`, `src/app.rs`). 각 탭의 입력 필드(빈 칸은 인자 생략)를 CLI 인자로 변환해 실행파일을 워커 스레드에서 실행(`CREATE_NO_WINDOW`)하고, 실행한 명령줄+표준출력+표준에러를 읽기전용 멀티라인 Edit에 표시(`\n`→`\r\n`, 100KB 초과분 잘라냄). 실행 중에는 실행 버튼 비활성
* 모든 입력칸은 히스토리 콤보박스(`CBS_DROPDOWN`, 필드당 최근 10개): 실행 버튼을 누를 때 값이 히스토리 맨 앞으로 저장되고(`%APPDATA%\pol-coin-analyzer\history.tsv`, 탭문자 구분 `필드id\t값`), **API 키 필드(`*_api`)는 평문 저장을 피해 세션 내 히스토리만**. ↓키로 드롭다운 열기는 콤보 내부 Edit를 `SetWindowSubclass`(comctl32 raw FFI)로 서브클래스해 구현 — winsafe의 user 이벤트는 창당 마지막 등록 1개만 실행되므로 `wm_create` 일괄 부착은 창(메인/탭페이지)별로 1회만 등록할 것. **winsafe는 콤보를 높이 0으로 생성하는데 클래식 콤보(비v6 manifest)는 생성 높이가 곧 펼친 전체 높이라 목록이 보이지 않음** → 생성 후 `SetWindowPos`로 창 높이를 dpi_y(200)으로 늘려 리스트 공간 확보(같은 `wm_create`에서 처리). 기본값 있는 필드(실행파일 경로·깊이·자식/지갑 상한)는 최신 히스토리(없으면 기본값)를 미리 채움
* 실행파일 탐색: 기본값은 GUI와 같은 디렉토리의 `pol-coin-ledger.exe`/`pol-coin-tracker.exe`(없으면 이름만 넣어 PATH 탐색), 상단 경로 필드에서 사용자가 수정 가능. 각 필드 옆 '찾기…' 버튼은 파일 선택 대화상자(*.exe 필터)로 경로 지정 — comdlg32 `GetOpenFileNameW`를 직접 `extern "system"` FFI로 선언해 사용. **winsafe 0.0.28의 COM(IFileOpenDialog 등)은 vtable이 Rust ABI `fn` 포인터라 32비트 타겟(stdcall)에서 첫 호출부터 스택 파괴로 즉사(0xC0000005) — 이 크레이트는 i686이므로 winsafe COM 사용 금지**
* 빌드: 위 **Build** 섹션 참조 — `crates/pol-coin-analyzer/.cargo/config.toml`이 타겟(i686-pc-windows-msvc)과 msvc-wsl-rust 링커를 지정하므로, 크레이트 디렉토리 안에서 `cargo build`(`--target` 불필요). 워크스페이스 루트의 빌드·테스트는 리눅스 타겟 그대로(스텁 main)라 영향 없음
  
