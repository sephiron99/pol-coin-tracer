# pol-coin-tracer

암호화폐 멀티체인(EVM·비트코인·솔라나·XRP) 지갑의 거래내역을 **은행 계좌 거래내역 형태의 XLSX**(원화 환산 가치·잔고 포함)로 정리하고, 특정 자산이 지갑에서 분산되는 **자금 흐름을 트리로 추적**하는 Rust 도구 모음입니다.

## 구성

| 크레이트 | 종류 | 역할 |
|---|---|---|
| `pol-coin-core` | 라이브러리 | 체인 어댑터, 중립 레코드, 시세 조회, XLSX 출력 |
| `pol-coin-ledger` | CLI | 거래내역 조회 → '거래내역' 시트 출력 |
| `pol-coin-tracker` | CLI | 자산 분산 경로 BFS 추적 → '자금추적' 시트 출력 |
| `pol-coin-analyzer` | GUI (Windows 전용) | 거래내역·자금추적 기능을 내장한 단독 실행 파일 |

## 지원 체인

| 체인 | 데이터 소스 | API 키 |
|---|---|---|
| EVM (Ethereum·Polygon·Arbitrum 등) | Etherscan V2 멀티체인 API | 필요 (`ETHERSCAN_API_KEY`) |
| Bitcoin | mempool.space Esplora | 불필요 |
| Solana | 공식 JSON-RPC (`SOLANA_RPC_URL`로 교체 가능) | 불필요 |
| XRP Ledger | xrplcluster.com (`XRPL_RPC_URL`로 교체 가능) | 불필요 |
| Tron (TRX·TRC-20) | TronGrid v1 (`TRONGRID_API_KEY`로 쿼터 상향 가능) | 불필요 |
| TON (텔레그램, Jetton 포함) | toncenter v3 (`TONCENTER_API_KEY`로 쿼터 상향 가능) | 불필요 |

- EVM은 일반 트랜잭션 + ERC-20 + **내부 트랜잭션**을 통합해 잔고가 온체인 실제 값과 일치합니다.
- XRP는 모든 트랜잭션 유형을 메타(AffectedNodes) 잔액 변화로 기록해 교차통화 결제·부분지불도 정확합니다.
- Tron은 네이티브 TRX + TRC-20 + 내부 트랜잭션을 통합해 컨트랙트 지갑(수수료 대납형)의 유출까지 잡습니다. TRC-10 수량과 스테이킹·보팅 보상은 기록하지 않습니다.
- TON은 EQ…/UQ…/raw 주소를 모두 받고(주소 처리는 [tonlib-rs](https://github.com/ston-fi/tonlib-rs)의 `tonlib-core`), 수신 트랜잭션의 소액 수수료도 기재해 잔고를 맞춥니다. 스토리지 임대료는 기록되지 않아 잔고가 미세하게 어긋날 수 있습니다.
- Etherscan 무료 플랜 실검증(2026-07): mainnet·polygon·arbitrum 동작, BSC·Base·Optimism은 유료 플랜 전용. 호출 제한(3회/초)은 자동 페이싱으로 대응합니다.

## 빌드

Rust cargo workspace(edition 2024)입니다.

```sh
cargo build          # ledger·tracker (리눅스/Windows)
cargo test
```

GUI(`pol-coin-analyzer`)는 Windows 전용(WinSafe)으로 `i686-pc-windows-msvc` 타겟이 크레이트에 고정돼 있습니다:

```sh
cd crates/pol-coin-analyzer && cargo build --release   # --target 불필요
```

배포할 때는 생성된 `pol-coin-analyzer.exe`만 있으면 되며 `pol-coin-ledger.exe`, `pol-coin-tracker.exe`, Visual C++ 재배포 패키지는 필요하지 않습니다. WSL에서 MSVC 링크가 필요하면 [msvc-wsl-rust](https://github.com/strickczq/msvc-wsl-rust) 링커를 워크스페이스 루트 `.cargo/config.toml`에 설정하세요. 리눅스에서는 GUI가 안내문 스텁으로 컴파일되어 워크스페이스 빌드·테스트가 유지됩니다.

## 사용법

### 거래내역 조회 (pol-coin-ledger)

```sh
# EVM (Ethereum mainnet) — API 키는 환경변수 권장
export ETHERSCAN_API_KEY=<발급받은 키>
cargo run -p pol-coin-ledger -- -w 0xYourWallet... --from 2024-01-01 --to 2024-12-31

# 비트코인 (키 불필요, 체인은 주소 형식으로 자동 추정)
cargo run -p pol-coin-ledger -- -w bc1qYourWallet... --from 2024-01-01
```

| 옵션 | 설명 |
|---|---|
| `-w, --wallet` | 지갑 주소 (env: `WALLET_ADDRESS`) |
| `-c, --chain` | EVM 이름/체인 ID, `bitcoin`, `solana`, `xrp`, `tron`, `ton`. 생략 시 주소 형식으로 추정 |
| `-k, --api-key` | Etherscan API 키 — EVM만 필수 (env: `ETHERSCAN_API_KEY`) |
| `--from`, `--to` | 조회 날짜 `YYYY-MM-DD` (양끝 포함, 표시 타임존 기준). 기본값: 실행 당일 |
| `-t, --tx` | 특정 트랜잭션 해시만 조회 |
| `-o, --output` | XLSX 저장 경로. 기본 `<지갑앞10자>_<시작일>_<종료일>.xlsx` |

잔고 계산을 위해 조회 시작일 이전 이력까지 내려받아 누적한 뒤 표시만 기간으로 자릅니다. 조회 상한으로 과거 이력이 잘리는 대량 활동 지갑(거래소 등)은 온체인 현재 잔고를 닻으로 삼아 뒤에서 역산해 잔고를 보정합니다(Tron·TON 지원).

### 자금 흐름 추적 (pol-coin-tracker)

루트 지갑에서 특정 자산이 어느 지갑으로 퍼져나갔는지 BFS로 추적해 트리를 기록합니다.

```sh
cargo run -p pol-coin-tracker -- -w 0xYourWallet... -a USDT --from 2024-01-01 --depth 5
```

| 옵션 | 설명 |
|---|---|
| `-a, --asset` | 추적할 자산 심볼 (필수) |
| `--from` | 추적 시작일 (필수) / `--to` 기본 실행일 |
| `-t, --tx` | 루트 유출을 특정 해시로 한정 |
| `--depth` | 추적 깊이 (기본 5) |
| `--max-children` | 노드당 자식 상한, 금액 상위 순 (기본 10, 초과분은 "외 N건 생략") |
| `--max-wallets` | 총 조회 지갑 상한 (기본 100) |
| `-o` | 기본 `track_<지갑앞10자>_<자산>.xlsx` |

자산 동일성은 심볼+토큰 식별자(ERC-20 컨트랙트/SPL mint/IOU 발행자)로 판정해 스캠 토큰의 심볼 위조를 걸러내고, 이미 방문한 지갑 재유입은 행만 기록해 순환을 방지합니다. 일련번호는 계층 텍스트(루트 `0`, 자식 `1`·`2`…, `1`의 자식 `1-1`…)입니다.

### GUI (pol-coin-analyzer)

Windows에서 거래내역과 자금추적 workflow를 한 실행 파일 안에서 실행합니다. 별도의 CLI 경로나 실행 파일을 지정할 필요가 없습니다. 시작일·종료일은 Windows Date and Time Picker의 펼침형 월간 달력에서 선택하며, 체크를 해제하면 날짜를 생략합니다. 각 탭의 `폴더 열기` 버튼은 출력 XLSX가 저장되는 디렉터리를 Windows 탐색기로 엽니다. 날짜 이외의 입력칸은 히스토리 콤보박스(최근 10개, ↓키로 드롭다운)이고, 히스토리는 `%APPDATA%\pol-coin-analyzer\history.tsv`에 저장됩니다(API 키는 보안상 세션 내에서만 유지).

## 출력 XLSX

'거래내역'(또는 '자금추적') 시트와 컬럼·규칙을 설명하는 '설명서' 시트가 함께 저장됩니다.

| 일련번호 | 종류 | 지갑명의자 | 보낸지갑주소 | 보낸지갑명의자 | 받은지갑주소 | 받은지갑명의자 | 거래날짜 | 거래시간 | 코인/토큰종류 | 수량 | KRW가치 | 잔고 | 블록체인이름 | Fee | tx hash | 비고 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|

- **종류**: 입금/출금. 출금이면 보낸지갑에, 입금이면 받은지갑에 기준지갑 정보가 들어갑니다.
- **잔고**: 해당 거래 직후 기준지갑의 자산별 잔고 (수수료는 네이티브 코인에서 차감). ledger만 계산합니다.
- **KRW가치**: 거래 시점 USD 시세(Binance 공개 일봉) × USD/KRW 환율(Frankfurter/ECB)로 자동 환산 — API 키 불필요. 시세 없는 토큰(미상장·스캠)은 빈 칸.
- **스왑**: 같은 해시에서 이종 자산이 순유출·순유입되면 비고에 `스왑(A→B)` 자동 표기.
- 주소·tx hash 셀에는 체인 탐색기(Etherscan·mempool.space·Solscan·XRPSCAN·OKLink) 하이퍼링크가 걸립니다. 표시값은 원문 그대로라 재가공에 지장 없습니다.
- 셀 형식: 일련번호·수량·KRW가치·잔고·Fee는 숫자 셀, 나머지는 텍스트 셀 — 재가공하기 쉽도록 한 컬럼에 형식을 섞지 않습니다.

## 설정

`setting.toml`(선택)로 표시 타임존을 지정합니다. 내부 처리는 전부 UTC이며 출력할 때만 변환합니다.

```toml
timezone = "Asia/Seoul"   # IANA 이름, 파일이 없으면 기본 KST
```

## 개발 문서

- [`TEST.md`](TEST.md) — 실제 블록 탐색기 거래와 XLSX를 비교하는 수동 검증 계획
- [`WALLET_INFO.md`](WALLET_INFO.md) — 공개 지갑정보 worksheet 추가 설계 계획

## 주의

- **API 키와 지갑 주소를 소스에 하드코딩하지 마세요.** 환경변수나 CLI 옵션으로 주입하세요.
- 조회 상한: Bitcoin·XRP 1,000건, Solana 200건, Tron·TON 엔드포인트당 1,000건. EVM은 구간을 블록 범위로 변환해 대량 활동 지갑도 조회 창이 잘리지 않으며, Tron·TON도 `--from`/`--to` 구간을 서버에서 잘라 조회합니다.
- Polygon 네이티브 심볼 POL은 Binance 상장(2024-09) 이전 날짜의 시세가 비어 있습니다(MATIC 별칭 폴백은 향후 과제).
