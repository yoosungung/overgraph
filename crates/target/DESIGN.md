# target (`overgraph-target`)

타깃 RDB(`sqlx` SQLite / Postgres) 분리 추상, `view → SELECT` 컴파일러, 스트리밍 스캔·청킹 수화·물리 스키마 조회 내부 설계. 컴포넌트 간 계약은 [ARCHITECTURE.md](../../ARCHITECTURE.md).

## 역할 및 의존성

- 내부 의존: `overgraph-mapping`.
- `sqlx::AnyPool`을 쓰지 않고 `SqlitePool`과 `PgPool`을 분리 구현한다.
- 인덱서와 엔진이 같은 크레이트를 쓰되, 무제한 스트리밍 스캔과 상한 있는 수화 조회 경로를 분리한다.

## Commands

```bash
cargo test -p overgraph-target
OVERGRAPH_TEST_PG_URL=postgres://postgres:postgres@127.0.0.1:55432/postgres cargo test -p overgraph-target
cargo test -p overgraph-target --test introspect
cargo test -p overgraph-server --test http
```

## 예정 모듈

| 파일 | 책임 |
|------|------|
| `src/value.rs` | 공통 `TargetValue` enum 및 타입 변환/비교 헬퍼 |
| `src/dialect.rs` | `Dialect`(`Sqlite`, `Postgres`): `quote_ident`, `qualify_table`, placeholder(`?`/`$n`), 청킹 조건 생성 |
| `src/guard.rs` | `sqlparser` 기반 단일 읽기 `SELECT` AST 검사(쓰기/DDL/다중 문장 거절) |
| `src/compile.rs` | `view → SELECT` 컴파일(identity, join Steiner 가지치기, `UNION ALL`, 정적 필터 pushdown) |
| `src/pool.rs` | `enum TargetPool { Sqlite(SqlitePool), Postgres(PgPool) }`, 읽기 전용 연결·풀 상한·`statement_timeout`. `timeout_ms` 0은 문장 제한 없음이고, 연결 획득 상한은 그때 30초다 |
| `src/decode.rs` | SQLite/Postgres 행 디코더 |
| `src/query.rs` | `stream_view_columns`, `hydrate_by_keys`, `select_start_keys`, `introspect_tables`, `introspect_table_columns` |

## 공통 값 타입 (`TargetValue`)

`sqlx`의 `chrono` · `uuid` · `rust_decimal` feature를 켜서 DW 타입을 손실 없이 디코딩한다.

- `Null`
- `Bool(bool)`
- `Int(i64)`
- `Float(f64)`
- `Decimal(Decimal)`
- `String(String)`
- `Date(NaiveDate)`
- `Timestamp(NaiveDateTime)`
- `Timestamptz(DateTime<Utc>)`
- `Uuid(Uuid)`

SQLite 디코더는 선언 타입이 날짜·시각·UUID·NUMERIC일 때만 해당 타입으로 읽고, NUMERIC 실수 값을 Julian datetime으로 해석하지 않는다. 텍스트로 남은 날짜/UUID/DECIMAL은 엔진이 매핑 `table.columns[].type`으로 coerce한다.

## `view → SELECT` 컴파일 (`compile.rs`)

1. **테이블 인라인 뷰**: 각 `table`의 `scope_filter` · `default_filter`를 `(expr)`로 AND 결합해 파생 서브쿼리로 감싼다.
2. **식별자 인용**: `Dialect::qualify_table`이 Postgres는 `"schema"."table"`, SQLite는 `schema == "main"` 검증 후 `"table"`을 출력한다.
3. **`join` view**: 요청된 view 컬럼 집합에서 필요한 source alias를 추려 Steiner 근사로 불필요한 테이블을 가지치기한다(외부 조인 존재 시 `sources[0]` 루트 유지). 연결 그래프는 M1에서 이미 검증되므로 `CROSS JOIN` 폴백을 두지 않는다.
4. **`union` view**: 모든 branch를 정렬된 요청 컬럼 순서로 `UNION ALL`한다.
5. **별칭 정규화**: 모든 출력 컬럼은 논리 view 컬럼 이름으로 `AS "col"` 별칭을 붙인다.
6. **최종 가드**: 생성된 SQL을 `guard.rs`로 재검증한 뒤에만 실행한다. 호출자 자유 물리 SQL 입력 경로는 없다.

## 실행 경로 분리 (`query.rs`)

| 메서드 | 호출자 | 동작 |
|--------|--------|------|
| `stream_view_columns` | `indexer` | 상한 없이 `sqlx::query(...).fetch(...)`로 `BoxStream<Result<Vec<TargetValue>>>`를 반환한다. 인덱서 빌드는 `BuildScan` 연결에서 같은 `fetch`를 쓴다 |
| `hydrate_by_keys` | `engine` | 키 배열을 방언별 청킹해 조회. 단일 키는 SQLite `IN (?, ...)`(변수 수 상한 기준 분할) / Postgres `= ANY($1)`. Postgres 배열 타입은 키 `TargetValue`를 따르며 Int·String·Uuid·Decimal·Date·Timestamp·Timestamptz를 받는다. 복합 키는 청크 `IN` 또는 `VALUES` 조인. `max_rows`·타임아웃 적용 |
| `select_start_keys` | `engine` | 단일 변수 AND 푸시다운 조건을 바인드 파라미터로 적용해 시작 노드 키 목록 반환(`max_rows`·타임아웃 적용). Postgres는 바인드 타입이 컬럼 타입과 같아야 한다. 문자열 Uuid를 text로 묶으면 `uuid = text`가 난다 |
| `introspect` | `server` HTTP | SQLite `sqlite_master` table/view, Postgres `pg_class` table/view/matview와 `pg_attribute` 컬럼 조회. 현재 Postgres 목록은 시스템 스키마를 빼지 않는다 |

## 풀 · 빌드 스냅샷

- 풀에 `acquire_timeout`을 설정한다. 기본값은 질의 timeout과 같다.
- `TargetPool::ping`은 `SELECT 1`로 풀 연결을 확인한다. `/readyz` 백그라운드 검사가 쓴다.
- Postgres 인덱서 스캔은 한 연결에서 `BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY`를 연다. SQLite는 한 읽기 연결의 `BEGIN` 스냅샷을 쓴다.
- 실행 중 SELECT 취소의 정본 상한은 기존 `statement_timeout`이다.

## 물리 카탈로그

- `introspect_tables_in`/`introspect_table_columns_in`에 선택 `schema` 필터. Postgres 목록은 `{schema, name}`을 분리하고 `pg_catalog`·`information_schema`를 기본 제외한다.
- `sample_column(schema, table, column, limit)`: 읽기 전용, 식별자 인용, NULL 제외, `limit` 상한. 호출자 자유 SQL 없음. `sample_enabled`가 꺼져 있으면 서버가 호출하지 않는다.

## 테스트 전략

동일한 통합 테스트 스위트를 임시 SQLite 파일(기본 실행)과 Postgres(`OVERGRAPH_TEST_PG_URL` 설정 시) 양쪽에서 돌려 읽기 전용 강제, DW 타입 디코딩, `join`/`UNION ALL` 컴파일, 청킹 수화(정수·텍스트 단일 키), 복합 키 수화를 M2부터 함께 검증한다.
