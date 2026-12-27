# server (`overgraph-server`)

Bolt 질의 리스너(`boltr` 와이어 + 자체 세션 루프)와 HTTP 관리 API(`/api/meta`, `/api/databases`) 서버 내부 설계. 컴포넌트 간 계약은 [ARCHITECTURE.md](../../ARCHITECTURE.md).

## 역할 및 의존성

- 내부 의존: `overgraph-mapping`, `overgraph-target`, `overgraph-index`, `overgraph-engine`.
- 임베디드 SQLite 카탈로그 DB를 rw 모드로 소유하고, 멀티 타깃 `TargetRegistry`와 `GenerationStore`를 공유한다.
- 아직 코드가 없으므로 빌드/실행/테스트 명령(`## Commands`)은 M6 첫 코드 도입 시 추가한다.

## 예정 모듈

| 파일 | 책임 |
|------|------|
| `src/cli.rs` | 바이너리 인자 파싱(`--help` exit 0, 인자 오류 exit 2, 기동 실패 힌트) |
| `src/config.rs` | TOML/환경 변수 설정 로드(타깃 DSN은 `url_env`로만 주입, 시크릿 비노출) |
| `src/bolt/listener.rs` | TCP 리스너, 최대 동시 연결 제한, 세션 태스크 스폰 |
| `src/bolt/handshake.rs` | Bolt 버전 협상(5.x, 4.4) 및 핸드셰이크/인증 타임아웃 |
| `src/bolt/session.rs` | 세션 상태 머신 및 `Engine::execute` 연동 |
| `src/bolt/values.rs` | `TargetValue` → PackStream 값 변환 |
| `src/http/mod.rs` | `axum` 라우터(`/health`, `/api/meta`, `/api/databases`) 및 공통 에러 매핑 |
| `src/http/meta.rs` | `/api/meta` CRUD 핸들러(`CatalogStore` 단일 쓰기 트랜잭션) |
| `src/http/databases.rs` | `/api/databases` 목록 및 물리 테이블/컬럼 조회 핸들러 |
| `src/http/health.rs` | `/health` 헬스체크 응답 |

## 설정

| 키 | 의미 |
|----|------|
| `OVERGRAPH_CONFIG` | 타깃 연결 목록 TOML 경로(각 타깃의 DSN은 `url_env` 환경 변수) |
| `OVERGRAPH_CATALOG_PATH` | 임베디드 SQLite 카탈로그 DB 경로 |
| `OVERGRAPH_INDEX_ROOT` | 멀티 타깃 인덱스 루트 디렉터리 |
| `OVERGRAPH_BOLT_LISTEN` | Bolt 바인드 주소(기본 `127.0.0.1:7687`) |
| `OVERGRAPH_HTTP_LISTEN` | HTTP 관리 API 바인드 주소(기본 `127.0.0.1:8080`) |
| `OVERGRAPH_DEFAULT_TARGET` | Bolt `database` 생략 시 기본 타깃 id |
| `OVERGRAPH_MAX_ROWS` | 질의 결과 행 상한 |
| `OVERGRAPH_MAX_FRONTIER` | 멀티홉 중간 frontier 확장 상한 |
| `OVERGRAPH_MAX_HYDRATE_KEYS` | 수화 고유 키 상한 |
| `OVERGRAPH_TIMEOUT_MS` | 질의 및 타깃 `statement_timeout` 밀리초 |
| `OVERGRAPH_BOLT_MAX_CONNS` | Bolt 동시 연결 수 상한 |
| `OVERGRAPH_POOL_MAX` | 타깃별 `sqlx` 커넥션 풀 상한 |

## Bolt 내부 설계 (`src/bolt/`)

- **와이어**: crates.io `boltr`(MIT/Apache-2.0)로 PackStream·메시지 프레이밍을 처리한다. HydraDB `bolt-server` 코드는 쓰지 않는다.
- **핸드셰이크**: Bolt 5.x(`HELLO` + `LOGON`) 및 4.4 협상을 지원하고, 타임아웃을 강제한다.
- **상태 머신**: `READY`, `STREAMING`, `TX_READY`, `TX_STREAMING`, `FAILED`, `DEFUNCT`.
  - `ROUTE`: 단일 노드 라우팅 테이블(`READ`/`ROUTE`) 응답.
  - `database` 파라미터로 `target`을 선택한다(생략 시 `default_target`, 미설정 또는 미등록 타깃이면 실패 응답).
  - Auto-commit: `RUN` → `PULL {n}`(`has_more` 청킹) / `DISCARD`.
  - 단일 문장 읽기 트랜잭션(Neo4j `execute_query`/`execute_read` 호환): `BEGIN` → `RUN`(1회) → `PULL` → `COMMIT`. 두 번째 `RUN`과 쓰기 요청은 거절한다.
  - 에러 발생 시 `FAILED` 상태로 전이하고, `RESET` 수신 전까지 후속 메시지를 `IGNORED`로 응답한다.
  - `GOODBYE`는 연결 종료, `TELEMETRY`는 수락 후 무시(no-op).
- **값 변환(`values.rs`)**: `Decimal`은 정밀도 보존을 위해 문자열로, `Uuid`는 문자열로, `Date`/`Timestamp`/`Timestamptz`는 Bolt temporal(미지원 버전/폴백 시 ISO-8601 문자열)로 직렬화한다.

## HTTP 관리 API (`src/http/`)

- `GET /health`
- `GET /api/meta?kind=` · `GET /api/meta/{kind}/{name}` · `POST /api/meta` · `PUT /api/meta/{kind}/{name}` · `DELETE /api/meta/{kind}/{name}`
- `GET /api/databases` · `GET /api/databases/{id}/tables` · `GET /api/databases/{id}/tables/{table}`
- 에러 응답 JSON은 `{ "code", "message" }`. HTTP 상태: `validation` 400, `not_found` 404, 내부 오류 500. 로그·에러 응답에는 DSN/비밀번호를 싣지 않는다.
