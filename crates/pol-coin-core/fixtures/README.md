# 실제 거래 회귀 fixture

공개 메인넷 API 응답을 수정 없이 저장한 파일이다. 각 어댑터의 단위 테스트가
`include_str!`로 읽어 `TransferRecord`로 재생한다. 비밀이 아닌 공개 체인의 확정
거래 주소와 해시만 담는다.

요청은 어댑터가 실제로 보내는 것과 같은 엔드포인트·정렬·시간 창을 사용했다.
기대값은 어댑터 출력이 아니라 원시 응답 필드에서 따로 계산해 테스트에 적었다.

## EVM — `evm/swap_sntl_eth.*`

한 지갑의 연속 3블록. Uniswap V2 유동성 회수(받은 ETH는 내부 트랜잭션), 실패한
스왑, 성공한 SNTL→ETH 스왑이 차례로 들어 있다.

| 항목 | 값 |
|---|---|
| 출처 | Etherscan V2 (`api.etherscan.io/v2/api`, `chainid=1`), 무료 플랜 키 |
| 수집 시점 | 2026-10-09T07:07:42Z |
| 지갑 관점 | `0x14056023d479d9fb19dc95f50750f6a4bd5b1057` (거래 개시자) |
| 유동성 회수 tx hash | `0x95526cd814fa9dff1446f6188ccd5eed47e1918ef977ddacd240e37936fb42c8` |
| 실패 스왑 tx hash | `0xc06700489a1c4541d8122631e2b9776ebdb4aed9bae3b1b512c5ea9bac22b600` |
| 스왑 tx hash | `0xcaa5d82e2a11f5d749c7be47b666de393311b0bd24044c4f3a4037c329b0fc8a` |
| 블록 범위 | `startblock=26153206`, `endblock=26153208` (2026-10-09T06:57:59Z~) |

공통 파라미터는 `module=account&page=1&offset=10000&sort=asc`다.

- `swap_sntl_eth.txlist.json`: `action=txlist`
- `swap_sntl_eth.tokentx.json`: `action=tokentx`
- `swap_sntl_eth.txlistinternal.json`: `action=txlistinternal`

검증 요점: 수수료(`gasPrice` × `gasUsed`)는 일반 트랜잭션 행에만 한 번, 같은
시각에는 일반 → ERC-20 → 내부 순서, 실패 거래는 수수료와 `실패` 비고만, 내부
트랜잭션으로 받은 ETH가 스왑 판정에 포함되는지, 18자리 정밀도 변환.

## Tron — `tron/swap_usdt_trx.*`

SunSwap V2 라우터로 USDT를 TRX로 스왑한 거래. 받은 TRX가 내부 트랜잭션으로만
들어오는 사례다.

| 항목 | 값 |
|---|---|
| 출처 | TronGrid v1 (`api.trongrid.io`), API 키 없음 |
| 수집 시점 | 2026-10-09T06:56:50Z |
| 지갑 관점 | `TNk5j6cD8BnnCXtjkgpzk6DBeVk2byasaN` (스왑 개시자) |
| tx hash | `5dc7ad1e322853d2d5e481f160908c7039257137a9463c04b83ebb928806b752` |
| 블록 | 86943894, 2026-10-09T00:07:42Z |
| 시간 창 | `min_timestamp=1791504460000`, `max_timestamp=1791504469999` |

- `swap_usdt_trx.transactions.json`:
  `/v1/accounts/{지갑}/transactions?limit=200&order_by=block_timestamp,desc`
- `swap_usdt_trx.trc20.json`:
  `/v1/accounts/{지갑}/transactions/trc20?limit=200&order_by=block_timestamp,desc`

검증 요점: 수수료 19.6265 TRX(`net_fee` 540000 + `energy_fee` 19086500 sun)는
컨트랙트 호출 행에만, 내부 트랜잭션 9건 중 지갑이 받는 248.384745 TRX 1건만 입금,
USDT 83.036565 출금, 세 행 모두 `스왑(USDT→TRX)`.

## TON — `ton/jetton_usdt_out.*`

일반 지갑이 USDT(Jetton)를 보낸 200초 구간. TON 입금 2건, Jetton 지갑으로의 가스
발신, 같은 초에 돌아온 잔여 가스 환급이 함께 들어 있다.

| 항목 | 값 |
|---|---|
| 출처 | toncenter v3 (`toncenter.com/api/v3`), API 키 없음 |
| 수집 시점 | 2026-10-09T06:57:18Z |
| 지갑 관점 | `EQDhTGlAMcMbTPeb7C-eUuK9-UWXGD7rL6Ipf2XYi0UF3EQ9` (USDT 발신자) |
| Jetton 전송 tx hash | `083924217340b6c11a2efd3010ae8e8efcb078470f51d5c5dadf4b1856b5ffb3` |
| 지갑 계정 tx hash | `221a44f2…7c8a`, `71fe7e76…f66b`, `cbf32c19…17c9`, `7cc79306…bf4b` |
| 시간 창 | `start_utime=1791499900`, `end_utime=1791500099` (2026-10-08T22:51:40Z~) |

- `jetton_usdt_out.transactions.json`:
  `/transactions?account={지갑}&sort=desc&limit=100&offset=0`
- `jetton_usdt_out.jetton_transfers.json`:
  `/jetton/transfers?owner_address={지갑}&sort=desc&limit=100&offset=0`
- `jetton_usdt_out.jetton_master.json`:
  `/jetton/masters?address=0:b113a994…1dfe` (USDT 마스터)

검증 요점: 입금 행에도 수신 계정 수수료 기재, 발신 Fee는 `total_fees` 395069 +
`fwd_fee` 80535 nanoton, 같은 초의 발신과 환급 순서, USDT 마스터 응답에 심볼이
없어 내장 매핑을 쓰고 정밀도 6은 응답값 사용. 레코드 합계가 응답의 온체인 잔고
(`account_state_before` 46443964 → `account_state_after` 60384310 nanoton)와
일치하는지도 대조한다.

## fixture 추가 방법

1. 어댑터가 보내는 요청 그대로(정렬, 페이지 크기, 시간 창) 좁은 구간을 조회한다.
2. 응답 본문을 가공 없이 `<체인>/<사례>.<엔드포인트>.json`으로 저장한다.
3. 이 문서에 출처, 체인, 지갑 관점, tx hash, 수집 시점을 적는다.
4. 원시 필드에서 기대값을 계산해 해당 어댑터의 `fixture_*` 테스트를 작성한다.
