# server (`overgraph-server`)

Bolt 질의 리스너(`boltr::server` + 자체 `BoltBackend`), HTTP 관리 API(`/api/meta`, `/api/databases`), HTTP 질의 API 서버 내부 설계. 컴포넌트 간 계약은 [ARCHITECTURE.md](../../ARCHITECTURE.md).

## 역할 및 의존성

- 내부 의존: `overgraph-mapping`, `overgraph-target`, `overgraph-index`, `overgraph-engine`.
- 임베디드 SQLite 카탈로그 DB를 rw 모드로 소유하고, 멀티 타깃 타깃 풀과 세대 인덱스를 공유한다.

## Commands

```bash
cargo test -p overgraph-server
cargo test -p overgraph-server --test m10
cargo test -p overgraph-server --test m12
OVERGRAPH_TEST_PG_URL=postgres://postgres:postgres@127.0.0.1:55432/postgres cargo test -p overgraph-server --test pg_smoke
OVERGRAPH_DART_URL=postgres://... cargo test -p overgraph-server --test dart_e2e
cargo run -p overgraph-server -- --help
cargo run -p overgraph-server -- --config crates/server/examples/config.example.toml
cargo run -p overgraph-server -- --config crates/server/examples/dart/config.toml
```

## 예정 모듈

| 파일 | 책임 |
|------|------|
| `src/cli.rs` | 바이너리 인자 파싱(`--help` exit 0, 인자 오류 exit 2, 기동 실패 힌트) |
| `src/config.rs` | TOML/환경 변수 설정 로드(타깃 DSN은 `url_env`로만 주입, 시크릿 비노출) |
| `src/bolt/server.rs` | `boltr::server::BoltServer` 빌더 조립, `max_sessions`, `handshake_timeout`, `max_unauthenticated_message_size` 설정 |
| `src/bolt/auth.rs` | `boltr::AuthValidator`. Bolt `LOGON` 비밀번호는 query 토큰. 루프백 `allow_no_auth`만 모든 자격 증명 수락 |
| `src/bolt/backend.rs` | `boltr::BoltBackend` 구현(`database`→`target` 해석, 단일 문장 읽기 TX 추적/2번째 `RUN` 거절, `Engine::execute_with_cancel` 연동, 단일 노드 `ROUTE`) |
| `src/bolt/values.rs` | `TargetValue` → `boltr::BoltValue`(PackStream) 변환 |
| `src/http/mod.rs` | `axum` 라우터(`/health`, `/readyz`, `/metrics`, `/api/meta`, `/api/databases`) 및 공통 에러 매핑 |
| `src/http/meta.rs` | `/api/meta` CRUD 핸들러(`CatalogStore` 단일 쓰기 트랜잭션) |
| `src/http/databases.rs` | `/api/databases` 목록 및 물리 테이블/컬럼 조회 핸들러 |
| `src/http/health.rs` | `/health`·`/readyz`·`/metrics` |
| `src/http/query.rs` | `POST /v1/graphs/{target}/query` · NDJSON · 질의 취소. 관리 listen과 포트를 나눈다 |
| `src/ops.rs` | 백그라운드 readiness, 메트릭, 종료 플래그 |

## 설정

| 키 | 의미 |
|----|------|
| `OVERGRAPH_CONFIG` | 타깃 연결 목록 TOML 경로(각 타깃의 DSN은 `url_env` 환경 변수) |
| `OVERGRAPH_CATALOG_PATH` | 임베디드 SQLite 카탈로그 DB 경로 |
| `OVERGRAPH_INDEX_ROOT` | 멀티 타깃 인덱스 루트 디렉터리 |
| `OVERGRAPH_BOLT_LISTEN` | Bolt 바인드 주소(기본 `127.0.0.1:7687`) |
| `OVERGRAPH_HTTP_LISTEN` | HTTP 관리 API 바인드 주소(기본 `127.0.0.1:8080`) |
| `OVERGRAPH_QUERY_LISTEN` | HTTP 질의 API 바인드 주소(기본 `127.0.0.1:8081`) |
| `OVERGRAPH_DEFAULT_TARGET` | Bolt `database` 생략 시 기본 타깃 id |
| `OVERGRAPH_MAX_ROWS` | 질의 결과 행 상한 |
| `OVERGRAPH_MAX_FRONTIER` | 멀티홉 중간 frontier 확장 상한 |
| `OVERGRAPH_MAX_HYDRATE_KEYS` | 수화 고유 키 상한 |
| `OVERGRAPH_MAX_EDGES` | 질의당 스캔 엣지 상한 |
| `OVERGRAPH_MAX_INTERMEDIATE_ROWS` | 질의당 중간 행 상한 |
| `OVERGRAPH_TIMEOUT_MS` | 질의 및 타깃 `statement_timeout` 밀리초 |
| `OVERGRAPH_ACQUIRE_TIMEOUT_MS` | 타깃 풀 연결 획득 상한. 생략 시 `timeout_ms` |
| `OVERGRAPH_EAGER_REVERSE` | 세대 로드 시 역방향 CSC를 미리 전치. 기본 false |
| `OVERGRAPH_BOLT_MAX_CONNS` | Bolt 동시 연결 수 상한 |
| `OVERGRAPH_POOL_MAX` | 타깃별 `sqlx` 커넥션 풀 상한 |
| `OVERGRAPH_QUERY_TOKENS` / `_FILE` | query 토큰. 쉼표 목록 또는 파일 한 줄에 하나 |
| `OVERGRAPH_ADMIN_TOKENS` / `_FILE` | admin 토큰. 매핑 쓰기와 column sample |
| `OVERGRAPH_ALLOW_NO_AUTH` | 루프백 개발 no-auth. 비루프백 listen에서는 거절 |
| `OVERGRAPH_BOLT_ADVERTISE_ADDR` | 클라이언트 재접속 `host:port`. 비루프백 Bolt listen이면 필수 |
| `OVERGRAPH_BOLT_TLS_CERT` / `_KEY` | Bolt TLS PEM. 비루프백이면 필수 |
| `OVERGRAPH_HTTP_TLS_CERT` / `_KEY` | 관리 HTTP TLS PEM. 설정 시에만 TLS |
| `OVERGRAPH_OPS_LISTEN` | `/health`·`/readyz`·`/metrics` 전용 listen. 있으면 관리 listen에서 뺀다 |
| `OVERGRAPH_MAX_CONCURRENT_QUERIES` | 동시 질의 상한 |
| `OVERGRAPH_SHUTDOWN_TIMEOUT_MS` | SIGTERM 이후 진행 질의 대기 상한 |

## Bolt 내부 설계 (`src/bolt/`)

- **프레임워크 및 프로토콜**: `boltr 0.3.1`(MIT/Apache-2.0, MSRV 1.91)의 `BoltServer`가 TCP 리스너, Bolt 5.1–5.4 협상(4.4 거절), PackStream/청크 프레이밍, 연결 상태 머신(`Negotiation`/`Authentication`/`Ready`/`Streaming`/`TxReady`/`TxStreaming`/`Failed`/`Defunct`), `PULL {n}` 청킹, `DISCARD`, `FAILED`→`RESET`→`IGNORED`, `TELEMETRY`, `GOODBYE`, `handshake_timeout`, `max_unauthenticated_message_size`(64 KiB)를 처리한다. HydraDB `bolt-server` 코드는 쓰지 않는다.
- **인증 (`auth.rs`)**: Bolt `LOGON` 비밀번호 필드는 query 토큰이다. admin 토큰도 Bolt 질의에 쓸 수 있다. 토큰은 파일 또는 환경 변수. 역할마다 복수 토큰을 허용해 로테이션한다. 루프백 listen만 `allow_no_auth`로 no-auth를 남긴다. 거절 메시지에 토큰을 넣지 않는다.
- **백엔드 (`backend.rs`)**:
  - `ROUTE`: 단일 노드 라우팅 테이블. advertise 주소는 설정 `OVERGRAPH_BOLT_ADVERTISE_ADDR`(`host:port`)다. 루프백이고 advertise가 없으면 bind된 loopback `host:port`를 쓴다. `0.0.0.0` bind 주소를 광고하지 않는다. `WRITE` 역할은 서버가 쓰기를 받아서가 아니라, 공식 드라이버 `execute_query`가 라우팅 테이블에서 WRITE 엔드포인트를 찾기 때문에 같은 읽기 주소를 내려준다.
  - `database` 파라미터로 `target`을 선택한다(생략 시 `default_target`, 미설정 또는 미등록 타깃이면 실패 응답).
  - Auto-commit 읽기 및 단일 문장 읽기 트랜잭션(Neo4j `execute_query`/`execute_read` 호환): `BEGIN` → `RUN`(1회) → `COMMIT`. 같은 TX 내 두 번째 `RUN`과 쓰기 Cypher 요청은 거절한다.
- **값 변환(`values.rs`)**: 질의 결과 `cell_to_bolt`는 Decimal·Uuid 문자열과 Date/Timestamp/Timestamptz temporal, `collect()` 리스트를 `target_to_bolt`와 같은 규칙으로 보낸다. `bolt_to_target`는 Bolt String을 타깃 String으로 둔다. Bolt 5.1–5.4에는 native UUID가 없어 공식 드라이버가 UUID·Decimal을 문자열로 보낼 수 있다. 그 변환은 서버가 추측하지 않고, 엔진이 매핑 컬럼 `type`을 보고 coerce한다.

## HTTP 관리 API (`src/http/`)

- `GET /health` · `GET /readyz` · `GET /metrics` (ops listen이 있으면 그쪽으로 이동)
- `GET /api/meta?kind=` · `GET /api/meta/{kind}/{name}` · `POST /api/meta` · `PUT /api/meta/{kind}/{name}` · `DELETE /api/meta/{kind}/{name}`
- `GET /api/databases` · `GET /api/databases/{id}/tables?schema=` · `GET /api/databases/{id}/tables/{table}?schema=` · `GET /api/databases/{id}/tables/{table}/columns/{column}/sample?schema=&limit=`
- 에러 응답 JSON은 `{ "code", "message" }`. HTTP 상태: `validation` 400, `unauthorized` 401, `not_found` 404, 내부 오류 500. 로그·에러 응답에는 DSN/비밀번호/토큰을 싣지 않는다.
- **`/api/databases`**: 목록·describe·sample에 `?schema=`. sample은 `SELECT` 한 컬럼, NULL 제외, `limit` 기본값은 설정 `sample_limit`. `sample_enabled` 기본 true. sample과 매핑 쓰기는 admin Bearer. 응답에 물리 SQL·DSN 없음.
- **`/api/meta?kind=`**: `table|view|node|edge` 외에는 400 `validation`. 조회는 query 또는 admin 토큰.
- **Host allowlist**: HTTP 관리 리스너와 질의 리스너. 기본 loopback. 추가 호스트는 TOML/`OVERGRAPH_ALLOWED_HOSTS`. HTTP/1.1 `Host`와 HTTP/2 `:authority`를 모두 보고, 포트는 떼고 비교한다. ops listen에는 kubelet·스크래퍼 Host를 위해 적용하지 않는다.
- **오류 마스킹**: 타깃 연결 실패 메시지를 호출자에게 줄 때 DSN·password 토큰을 가린다. introspect 실패는 일반 `internal error`다.
- **인증·TLS**: query/admin 토큰 파일 또는 환경 변수. 복수 토큰. Bolt는 `boltr` `tls` feature와 PEM 경로. 관리 HTTP도 인증서 설정 시 TLS.
- **advertise**: `OVERGRAPH_BOLT_ADVERTISE_ADDR`. 루프백 개발 기본은 Bolt listen 주소. Bolt listen이 루프백이 아니고 advertise가 없으면 `Config::load`가 실패한다.
- **운영 포트**: `/health`, `/readyz`, `/metrics`는 비인증. `/metrics`는 클러스터 내부 전용이다. 기본은 관리 listen. `OVERGRAPH_OPS_LISTEN`이 있으면 이 셋만 그 주소에 두고 관리 listen에서는 뺀다. `/readyz`는 카탈로그와 default target(없으면 구성된 타깃) 풀·`current` 세대. 준비 확인은 프로세스 수명 동안 `GenerationStore`를 재사용해 `current`가 같으면 세대 파일을 다시 읽지 않는다. 세대 pin은 blocking 풀에서 수행해 `/health`가 막히지 않게 한다. 준비 상태는 기동 시 한 번, 이후 백그라운드에서 갱신한다. 종료 중이면 실패.
- **취소**: timeout은 세션 질의 취소 플래그를 세운다. 엔진 CPU 루프가 플래그를 확인하고 주기적으로 yield한다. Postgres는 `statement_timeout`이 서버 측 상한이다. `boltr 0.3.1`는 `execute().await`가 끝난 뒤에야 다음 메시지를 읽으므로, 같은 연결의 실행 중 `RESET`과 연결 종료는 M10 성공 조건이 아니다.
- **수명**: SIGTERM → `/readyz` 실패 → 신규 수락 중단 → 진행 질의 대기 상한 → 종료.
- **관측**: `tracing`. 토큰·DSN·질의 텍스트·파라미터를 기본 필드에 넣지 않음. 느린 질의는 기간·target·generation만. `/metrics`는 Prometheus, 히스토그램 이름은 `_seconds`. `index_memory_bytes`·`generation_age_seconds`를 둔다.

## HTTP 질의 (`src/http/query.rs`)

- `OVERGRAPH_QUERY_LISTEN` 기본 `127.0.0.1:8081`. 관리 HTTP와 포트를 나눈다.
- `POST /v1/graphs/{target}/query` JSON `{ "query", "parameters"?, "query_id"? }`. 응답 `{ "query_id", "columns", "rows" }` 또는 `{ "code", "message" }`.
- `Accept: application/x-ndjson`이면 실행 전에 `header`를 보내고 `row`/`summary` 또는 `error`로 닫는다.
- `POST /v1/queries/{query_id}/cancel`은 진행 중 query id만 받는다.
- 인증은 query Bearer. admin 토큰도 허용. Bolt와 같은 엔진·세대 pin·예산·timeout 취소를 쓴다.
