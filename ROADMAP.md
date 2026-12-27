# ROADMAP.md

수행 계획·순서·미결정 항목. 일정(일/주) 추정은 두지 않는다 — 마일스톤과 의존성으로만 나눈다. 계약 본문은 [ARCHITECTURE.md](ARCHITECTURE.md).

## 목표

타깃 RDB를 원본으로 두고, `table → view → ontology` 매핑 위에서 읽기 Cypher를 실행한다. 멀티홉은 타깃 밖 CSC 세대로 가속하고, 속성 수화만 타깃 SELECT로 한다. 매핑은 임베디드 SQLite 카탈로그와 HTTP `/api/meta`로 관리하고, 인덱스 빌드는 ETL 도구가 담당한다.

## 재료

| 출처 | 가져올 설계 | 가져오지 않을 것 |
|------|-------------|------------------|
| `references/hydradb/` | 읽기 Cypher 부분집합, 불변 세대 후 `current` 게시, compact CSC 탐색(reachability), 인덱스는 가속기 | SlateDB 원본, WAL overlay, 객체 저장소 리스, graph-node 쓰기, 분산 배치 |
| `references/hydradb/crates/pg-graph-csr/` | 정/역방향 인접 구조, `edge_ordinal` 병렬 배열, 빌드 검사(중복 노드·엣지 키, 끊긴 끝점) | 질의 시점 임시 CSR만으로 멀티홉을 끝내는 구조 |
| `references/hydradb/crates/pg-hydradb/` | (대조) 기존 테이블 등록 | `hydradb.*` 복사 테이블, 트리거, Cypher 없는 SQL 함수 표면 |
| `references/hydradb/crates/bolt-server/` | (대조) `boltr` 서버 프레임워크(MIT/Apache-2.0) 활용, 단일 문장 `BEGIN`/`COMMIT` 제약 설계 | ELv2 `hydradb-bolt-server` 소스 코드 |
| `references/sql-mcp/` | `table`/`view` JSON, identity view, `name`/`physical_ident`, 타깃 SELECT only, 전체 연결 검증, 임베디드 SQLite 카탈로그 + HTTP `/api/meta`·`/api/databases` | cube·metric·segment, 시맨틱 SQL 컴파일, `permission_filters`/`role`, `CROSS JOIN` 폴백 |

`references/hydradb/`는 ELv2다. **코드 재사용 없음. 설계 참고만.** Bolt 프로토콜·세션 서버 프레임워크는 crates.io `boltr 0.3.1`(MIT/Apache-2.0)을 사용한다.

## 완료

- 제품 방향: RDB 매핑 원본, Cypher, 타깃 밖 CSC, ETL 빌드, 낮 시간 고정, 세대 정보는 RDB 밖.
- 매핑 방향: `sql-mcp`와 같이 view를 두고 ontology를 view에 연결. cube를 온톨로지로 쓰지 않음.
- D1: HydraDB 코드 재사용 없음. 참고만. 구현은 재작성.
- D2: 공개 질의 표면은 Bolt(HTTP는 `/api/meta`·`/api/databases` 관리 전용).
- D3: 구현 언어는 Rust(MSRV 1.94+, `sqlx 0.9.1`·`boltr 0.3.1` 기준).
- D4: 타깃 클라이언트는 `sqlx`. SQLite(test) → Postgres(DW).
- D5: 멀티엣지 허용(`properties` 있는 엣지는 `key` 필수 + CSC `edge_ordinal`) · 디스크엔 정방향만 저장하고 로드 시 `OnceLock`으로 역방향 전치.
- D6: 순수 Rust 수작업 재귀 하강 Cypher 파서(좁은 읽기 EBNF) + `*1..n`은 도달 가능 고유 정점 집합(reachability) 시맨틱.
- D7: 임베디드 SQLite 카탈로그 DB(타입별 정규화 `meta_*` 테이블) + HTTP `/api/meta`·`/api/databases`(`sql-mcp` 방식) · 세대 `mapping.json` 스냅샷으로 런타임 매핑 변경 격리.
- D8: `sqlx` `SqlitePool`/`PgPool` 분리 추상(`sqlx::AnyPool` 금지) · DB 세션 읽기 전용 강제 · 스트리밍 스캔/수화 경로 분리 · M2부터 SQLite+Postgres 공통 테스트 하네스.
- D9: Bolt는 `boltr 0.3.1`(MIT/Apache-2.0, MSRV 1.91)의 `boltr::server`(`BoltBackend`)를 사용해 Bolt 5.1–5.4(`HELLO`+`LOGON`)만 지원(4.4 제외). 첫 범위 인증은 no-auth(드라이버 `LOGON` 자격 증명 무조건 수락). 단일 문장 읽기 `BEGIN`/`COMMIT` + 단일 노드 `ROUTE` 지원.
- D10: Cargo workspace 크레이트 경계(`crates/{mapping,target,index,indexer,engine,server}/`) 및 멀티 타깃 지원(`<index-root>/<target>/...`, `indexer --target <id>`, Bolt `database` → `target`).

## 남은 일

### M0 — 문서·계약

- [x] [ARCHITECTURE.md](ARCHITECTURE.md) 계약·매핑·세대·질의 형태
- [x] 이 ROADMAP
- [x] D1–D10 결정 기록

### M1 — 매핑 카탈로그 (`crates/mapping/`)

성공: 잘못된 그레인·끊긴 조인·관계 타입 중복·target 불일치·속성 엣지 키 누락 JSON이 검증에서 실패하고, 임베디드 SQLite 카탈로그에서 트랜잭션 단위로 CRUD된다.

- [x] `crates/mapping/schema` JSON Schema (`table`, `view`, `node`, `edge`)
- [x] identity view · `many_to_one` 속성 보강 · 멀티엣지(`sales_history` + `key`) 예시
- [x] 강화된 연결 검증: `joins` 시 `relationship` 필수, 조인 단일 연결성(`CROSS JOIN` 거절), `edge.name` 전역 유일, 속성 엣지 `key` 필수, 노드 view `one_to_many` 거절, `table` 정적 필터(`scope_filter`/`default_filter`)만 허용
- [x] 임베디드 SQLite 카탈로그 저장소(타입별 정규화 `meta_*` DDL, 단일 쓰기 트랜잭션, 실패 시 롤백)

### M2 — 타깃 읽기 (`crates/target/`)

성공: 매핑된 view가 물리 SELECT로 펼쳐지고, SQLite와 Postgres 양쪽 공통 테스트에서 읽기 전용 강제·DW 타입 디코딩·스트리밍 스캔·청킹 수화가 통과한다.

- [x] `SqlitePool`/`PgPool` 분리 추상(`sqlx::AnyPool` 금지) 및 DB 세션 읽기 전용 강제(`PRAGMA query_only=ON`, `default_transaction_read_only = on`)
- [x] 공통 `Value` 타입과 DW 타입 디코더(`chrono`/`uuid`/`rust_decimal`: `NUMERIC`, `DATE`, `TIMESTAMP`, `TIMESTAMPTZ`, `UUID`)
- [x] `view → SELECT` 컴파일(identity, join, `UNION ALL`, SQLite `main` 스키마 처리)
- [x] 인덱서용 무제한 스트리밍 스캔과 엔진용 파라미터 바인딩·청킹/복합키 수화 경로 분리
- [x] 쓰기 SQL·자유 물리 SQL 입력 거절
- [x] SQLite + Postgres 공통 통합 테스트 하네스

### M3 — CSC 세대 빌드 (`crates/index/`, `crates/indexer/`)

성공: 예시 그래프(멀티엣지 포함)에서 `<index-root>/<target>/generations/<id>/` 세대 디렉터리(`manifest`, `mapping.json`, 양방향 `keys/`, `edges/`, `.csc`)와 `current`가 원자적으로 생기고, 노드/엣지 키 NULL·중복이나 끊긴 끝점이 있으면 `current`가 그대로다.

- [x] 양방향 `keys/<label>` (`canonical key ↔ dense u32 ordinal`, 복합 키 + 타입 태그)
- [x] 관계 타입별 직사각행렬 CSC(`N_from × N_to`) + `edge_ordinal` + `edges/<rel-type>.keys` 인코딩 및 로드 시 `OnceLock` 역방향 전치
- [x] 노드 키 선적재 → 엣지 스트리밍 변환, 빌드 검증(노드 키 NULL·중복, 엣지 키 NULL·중복, 끊긴 끝점)
- [x] `manifest`(매핑 해시 포함) + `mapping.json` 스냅샷 기록 후 `current` 로컬 FS 원자 교체(`tmp → fsync → rename → dir fsync`) 및 최근 N세대 및 활성 pin 세대 보존 GC
- [x] ETL에서 호출할 빌드 CLI(`--target <id>`, 카탈로그 RO 읽기; 코드가 생기면 `crates/indexer/DESIGN.md` `## Commands`)

### M4 — 1-hop 읽기 Cypher (`crates/engine/`)

성공: `MATCH` 1-hop(정/역방향, 멀티엣지 포함) + `WHERE`/`RETURN`/집계/`ORDER BY`/`SKIP`/`LIMIT`이 고정 세대(`mapping.json`)와 타깃 수화로 기대 행을 반환한다. 쓰기 Cypher와 미지원 구문은 거절한다.

- [x] 순수 Rust 수작업 재귀 하강 읽기 파서(EBNF 고정) · 고정 세대 `mapping.json` 바인딩
- [x] 세대 pin, 정방향/`OnceLock` 역방향 1-hop, `edge_ordinal` 기반 노드·엣지 키 수화(누락 키 drop+경고, 3-valued NULL 일치)
- [x] 단일 변수 `AND` 시작점 푸시다운, 집계(`count`/`sum`/`avg`/`collect`), `DISTINCT`, `ORDER BY`/`SKIP`/`LIMIT`
- [x] 엔진 라이브러리 테스트(Bolt는 M6)

### M5 — 체인 `MATCH` 및 bounded 멀티홉 (`crates/engine/`)

성공: 고정 길이 방향성 체인 `MATCH`가 멀티엣지 카디널리티를 보존해 기대 행을 반환하고, `*1..n`이 compact CSC reachability 탐색 결과와 같으며(`*2..n`/`*k` min 홉 포함), 상한 없는 `*`와 `from != to`의 다중 홉은 거절하고, 중간 frontier/수화 상한이 동작한다.

- [x] 고정 길이 방향성 체인 `MATCH`(예: `(a)-[:R1]->(b)-[:R2]->(c)`) 바인딩·탐색·수화
- [x] 가변 길이 상한 필수(`*1..n`/`*..n`/`*k`/`*0..n`), `from != to` 다중 홉 거절
- [x] compact CSC reachability expand(`hop < min` 홉별 중복 제거, `result_seen`은 결과 중복 제거, `hop < max` 재확장; GraphBLAS(C)는 이후로 미룸)
- [x] 시작 정점 속성 조건 → view SELECT → ordinal
- [x] 중간 frontier 확장 상한 및 수화 키 상한

### M6 — Bolt 표면과 HTTP 관리 API (`crates/server/`)

성공: 공식 Neo4j 드라이버가 `bolt://` 및 `neo4j://`로 읽기 Cypher(`execute_query`/`execute_read` 포함)를 보내고 게시 세대로 답을 받으며, HTTP `/api/meta`로 매핑을 갱신해도 다음 빌드 전까지 진행 중/게시 세대 질의가 흔들리지 않는다.

- [x] `boltr 0.3.1`(`boltr::server` + `BoltBackend`) 기반 Bolt 5.1–5.4 리스너(4.4 제외, no-auth `LOGON` 수락, `ROUTE`, `database` → `target` 라우팅)
- [x] 단일 문장 auto-commit 읽기 + 단일 문장 읽기 트랜잭션(`BEGIN` → `RUN` → `PULL` → `COMMIT`), 쓰기/2번째 문장 거절
- [x] `boltr::server` 상태 머신(`PULL {n}` 청킹, `DISCARD`, `FAILED` → `RESET`) 연동 및 DW 타입 PackStream 변환
- [x] HTTP `/api/meta`(CRUD + 트랜잭션 연결 검증) 및 `/api/databases`
- [x] 행 상한·타임아웃·타깃 RDB 보호(`statement_timeout`, 커넥션 풀 상한)
- [x] Postgres 타깃 공식 Neo4j 드라이버 스모크

### M7 — loom Puppy 대체 (소비자 맞춤)

성공: loom dart `puppy-postgres`를 타깃으로 인덱스를 빌드하고, 임원 1-hop Bolt 질의가 SQL과 같은 행을 반환한다. Cypher는 loom MCP Core IR이 스토어에 보내는 읽기 부분집합을 받는다.

- [x] indexer CLI Postgres 타깃 (`--target-postgres` / `--config`)
- [x] 노드 단독 `MATCH` (관계 없는 엔티티 조회)
- [x] bind용 리스트·맵 파라미터 또는 `UNWIND $bindings`
- [x] 관계 인라인 속성 · `OPTIONAL MATCH` · `WITH` (loom MCP·dart CQ)
- [x] 속성 있는 엣지 key, PG view/materialized view를 table 문서로 등록
- [x] dart puppy-postgres E2E: 임원 1-hop Bolt = SQL, 매핑 `crates/server/examples/dart/`

### M8 — loom Hydra 대체

M7 이후. Hydra Active 그래프를 같은 읽기 엔진으로 조회한다. 쓰기 정본을 PG로 둘지 Overgraph에 쓰기 경로를 둘지는 loom ROADMAP M10 착수 때 정한다.

## 미결정

- Hydra 대체 시 그래프 쓰기 정본 위치 (PG 테이블 vs Overgraph 쓰기 저장소)
