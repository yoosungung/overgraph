# ROADMAP.md

수행 계획·순서·미결정 항목. 일정(일/주) 추정은 두지 않는다 — 마일스톤과 의존성으로만 나눈다. 계약 본문은 [ARCHITECTURE.md](ARCHITECTURE.md).

## 목표

타깃 RDB를 원본으로 두고, `table → view → ontology` 매핑 위에서 읽기 Cypher를 실행한다. 멀티홉은 타깃 밖 CSC 세대로 가속하고, 속성 수화만 타깃 SELECT로 한다. 매핑은 임베디드 SQLite 카탈로그와 HTTP `/api/meta`로 관리하고, 인덱스 빌드는 ETL 도구가 담당한다.

출하 목표는 HydraDB 그래프 엔진과 같은 **상품 운영 수준**이다. 공식 Neo4j 드라이버, 인증·TLS, 예산·취소, readiness·metrics, CI·컨테이너·단일 레플리카 배포, 운영 런북을 갖춘다. 저장 원본을 SlateDB·객체 저장소로 바꾸거나 쓰기 경로를 여는 것은 목표가 아니다.

## 재료

| 출처 | 가져올 설계 | 가져오지 않을 것 |
|------|-------------|------------------|
| `references/hydradb/` | 읽기 Cypher 부분집합, 불변 세대 후 `current` 게시, compact CSC 탐색(reachability), 인덱스는 가속기 | SlateDB 원본, WAL overlay, 객체 저장소 리스, graph-node 쓰기, 분산 배치 |
| `references/hydradb/crates/pg-graph-csr/` | 정/역방향 인접 구조, `edge_ordinal` 병렬 배열, 빌드 검사(중복 노드·엣지 키, 끊긴 끝점) | 질의 시점 임시 CSR만으로 멀티홉을 끝내는 구조 |
| `references/hydradb/crates/pg-hydradb/` | (대조) 기존 테이블 등록 | `hydradb.*` 복사 테이블, 트리거, Cypher 없는 SQL 함수 표면 |
| `references/hydradb/crates/bolt-server/` | (대조) `boltr` 서버 프레임워크(MIT/Apache-2.0) 활용, 단일 문장 `BEGIN`/`COMMIT` 제약 설계 | ELv2 `hydradb-bolt-server` 소스 코드 |
| `references/sql-mcp/` | `table`/`view` JSON, identity view, `name`/`physical_ident`, 타깃 SELECT only, 전체 연결 검증, 임베디드 SQLite 카탈로그 + HTTP `/api/meta`·`/api/databases` | cube·metric·segment, 시맨틱 SQL 컴파일, `permission_filters`/`role`, `CROSS JOIN` 폴백, `minus`/`EXCEPT`, libSQL, 시맨틱 SQL MCP, FTS/임베딩 검색 |
| `references/sql-mcp/` 작성 표면 (M9) | 물리 카탈로그 `?schema=` · 컬럼 sample, `sample_limit`, Host allowlist, 에러 DSN 마스킹, `GET /api/meta?kind=` 허용 목록, 등록 스킬(`table → view → node\|edge`) | cube/metric UI, MCP Resources, `GET /ui` 매핑 편집기(미결정) |
| `references/hydradb/` 0.6 상품 표면 (M8–M12) | Hydra가 광고하는 읽기 방언(`UNION`/`UNION ALL`, `OPTIONAL MATCH`, bounded 가변 길이, 집계), 토큰 인증, TLS, `/healthz`·`/readyz`·`/metrics` 분리, 예산 초과는 실패, 질의 취소, 구조화 로그, 컨테이너·배포 런북 | SlateDB, WAL overlay, 객체 저장소 CAS, GraphBLAS/GDS를 출하 전제로 두지 않음, `algo.*` 경로 프로시저, 분산 프록시, Hydra `labels()`/`properties()` 인트로스펙트 Cypher 복제, 쓰기 Cypher |
| `references/sql-mcp/` 출하 (M11) | CI, release 바이너리, Dockerfile, `deploy/SETUP.md`, `deploy/k8s/base/`, replicas 1 | semantic-ui 빌드 선행, MCP stdio, 멀티 레플리카 emptyDir |

`references/hydradb/`는 ELv2다. **코드 재사용 없음. 설계 참고만.** Bolt 프로토콜·세션 서버 프레임워크는 crates.io `boltr 0.3.1`(MIT/Apache-2.0)을 사용한다. 로컬 스냅샷은 HydraDB `0.6.0`(2026-12-14)과 sql-mcp(2026-12)다.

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
- D11: 2026-12-30 레퍼런스 재분석. HydraDB 0.6.0·sql-mcp 현재 트리와 공개 문서를 다시 대조했다. M1–M7이 이미 가져온 재료는 유지한다. 상품 출하 기준을 반영한 남은 일은 M8–M12다.
- D12: 그래프 스키마 발견의 정본은 매핑 카탈로그(`mapping.json` · HTTP `/api/meta`)다. Hydra/Neo4j 인트로스펙트 Cypher(`labels()`, `properties()`, `CALL db.*`, 노드·관계 객체 `RETURN`)는 복제하지 않는다.
- D13: `*1..n` 시맨틱은 D6 reachability를 유지한다. HydraDB experimental·Neo4j의 trail(경로 다중도)과 사이클·다중 경로에서 결과가 다를 수 있음을 소비자에게 고정한다.
- D14: 출하 목표는 HydraDB 그래프 엔진 수준의 상품 운영이다. 공식 Bolt 드라이버, 인증, TLS, 예산, readiness/metrics, CI, 컨테이너, 단일 레플리카 배포를 포함한다. 원본은 계속 타깃 RDB다.
- D15: 루프백 개발은 평문·선택적 no-auth를 허용한다. 루프백이 아닌 listen은 토큰 인증을 요구하고, 배포 기본은 TLS다. Bolt 비밀번호 필드에 토큰을 넣는다(Hydra·Neo4j 드라이버 관례).
- D16: Bolt TLS는 현재 고정 버전 `boltr 0.3.1`의 `tls` feature(`tokio-rustls`)로 연다. `boltr` 0.5 업그레이드는 MSRV가 1.94를 넘기 전에는 하지 않는다.
- D17: 공개 질의의 첫 표면은 Bolt다. 드라이버를 못 쓰는 클라이언트를 위한 HTTP 질의 API(`POST` JSON, 선택 NDJSON)는 Bolt 상품 운영(M10) 다음 M12에 둔다. 관리 HTTP와 포트를 나눈다.
- D18: M11 배포 전에 M8 결과 정확성과 M8.5 프로덕션 하드닝을 출하 Gate로 둔다. M8은 Cell DW 타입, `collect()` 리스트, 파서 쓰기 거절을 닫는다. M8.5는 세대 캐시, 배치 수화, 누락 행 drop, 진짜 스트리밍, 게시 fsync, PG 스냅샷 빌드를 닫는다.
- D19: 토큰은 admin과 query로 나눈다. `/api/meta` 쓰기와 column sample은 admin이다. `table.scope_filter`/`default_filter`는 신뢰된 SQL 조각이므로 질의 토큰으로 매핑을 바꾸지 않는다. 각 역할은 로테이션용 복수 토큰을 동시에 허용한다.
- D20: 기본 K8s는 카탈로그·인덱스 RWO 볼륨을 서버와 인덱서가 같은 노드에서 연다. 인덱서 기본 실행은 서버와 같은 노드의 Job이며, required `podAffinity`(`topologyKey: kubernetes.io/hostname`)로 고정한다. 상시 sidecar는 기본이 아니다. PVC AccessMode는 `ReadWriteOnce`다. `ReadWriteOncePod`는 같은 노드의 인덱서 Job을 막으므로 쓰지 않는다. 서버 Deployment는 `strategy.type: Recreate`다. 기본 `RollingUpdate`는 RWO에서 새 Pod가 먼저 떠 Multi-Attach 교착이 난다. RWX/NFS에 SQLite WAL과 `flock`을 두지 않는다. 인덱서가 관리 HTTP로 매핑을 받고 세대를 객체 저장소에 올리는 분리는 멀티 레플리카와 함께 M11 이후로 둔다.
- D21: `/readyz`는 카탈로그와 `default_target`(없으면 구성된 타깃)의 풀·게시 세대를 본다. 다른 타깃의 일시 장애로 Pod 전체를 Service에서 내리지 않는다. probe는 백그라운드 검사 결과를 본다.
- D22: `/health`·`/readyz`는 토큰 없이 받는다. `/metrics`도 토큰 없이 받되 클러스터 내부에서만 연다. 관리 HTTP가 Ingress로 공개되면 `/health`·`/readyz`·`/metrics`는 공개하지 않는 ops listen으로 옮긴다. `/api/*`와 질의 HTTP는 토큰을 요구한다. kubelet probe와 Prometheus 스크래퍼가 관리 토큰을 갖지 않게 한다.
- 레퍼런스 재분석 산출: 반영/비반영은 이 파일 재료 표, 계약은 ARCHITECTURE, 이후 내부 형태는 각 crate `DESIGN.md`의 **이후** 절.
- 2026-12-30 솔루션 아키텍트 검토 반영: MVP 구현 갭은 M8·M8.5, 토큰 분리·ROUTE advertise·probe 비인증·같은 노드 RWO·Day-2 rollback/백업은 M9–M11. 객체 저장소 세대 게시와 PG CancelRequest는 미결정.
- 2026-12-30 방향 확정: K8s 인덱서는 같은 노드 Job + `podAffinity`(D20). sidecar와 HTTP 카탈로그 분리는 첫 출하 기본이 아니다. `/metrics`는 내부 전용(D22). M8·M8.5는 M11 이전 Gate(D18).
- 2026-12-30 2차 점검 반영: Deployment `Recreate`와 PVC `ReadWriteOnce`, 매핑 타입 기준 파라미터 coerce, advertise fail-fast, `boltr 0.3.1`은 실행 중 같은 연결 `RESET`을 읽지 않음.

## 남은 일

### M0 — 문서·계약

- [x] [ARCHITECTURE.md](ARCHITECTURE.md) 계약·매핑·세대·질의 형태
- [x] 이 ROADMAP
- [x] D1–D22 결정 기록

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

### M8 — 상품 읽기 Cypher

HydraDB가 광고하는 읽기 방언과 loom Hydra 대체가 요구하는 읽기를 맞추고, 현재 평가기가 깨뜨리는 결과 타입을 고친다. 쓰기는 계속 거절한다.

M11 이전 출하 Gate다. 성공: `UNION`/`UNION ALL`, `count(DISTINCT)`, `min`/`max`, `CONTAINS`/`ENDS WITH`가 고정 세대에서 기대 행을 반환한다. `created_at` 같은 식별자가 있는 읽기 질의는 거절되지 않는다. Decimal·날짜·UUID는 문자열로 뭉개지지 않고, `collect()`는 리스트를 반환한다. Bolt 문자열 UUID·Decimal 파라미터는 매핑 컬럼 타입으로 coerce되어 Postgres 비교가 실패하지 않는다. 스키마 발견은 매핑 카탈로그다. `*1..n`은 reachability다.

- [x] D12: 스키마 발견은 `/api/meta`·세대 `mapping.json`. Hydra 인트로스펙트 Cypher 비채택
- [x] `UNION` / `UNION ALL`: 읽기만, 팔 열 이름 동일, 혼합·중첩 거절
- [x] 집계 `count(DISTINCT)`, `min`, `max`. Hydra legacy에 없어도 상품·loom fragment가 요구한다
- [x] `WHERE` `CONTAINS`, `ENDS WITH`
- [x] 쓰기 거절은 파서만 한다. `reject_writes`의 부분 문자열 검사는 제거한다
- [x] 평가 값은 Decimal·Date·Timestamp·Timestamptz·Uuid·List를 보존한다. `collect()`는 리스트다. Bolt 문자열 파라미터는 내용만으로 Decimal/UUID로 바꾸지 않는다
- [x] 바인딩 후 매핑 `table.columns[].type`으로, 해당 컬럼과 비교·수화되는 문자열 파라미터만 Uuid·Decimal·Date·Timestamp·Timestamptz로 coerce한다. Postgres `uuid = text`를 내지 않는다
- [x] `WITH DISTINCT`·`DISTINCT`·암시적 그룹은 값 동등 비교와 해시 그룹으로 한다. `HashMap` Debug 문자열 비교를 쓰지 않는다
- [ ] 쉼표로 이은 `MATCH` 패턴은 이후. M8 성공 조건 아님
- [x] D13: reachability와 Hydra/Neo4j trail 차이를 ARCHITECTURE에 기록. 소비자 어댑터 전제는 착수 때 맞춘다
- [x] 쓰기 Cypher·WAL overlay·`hydradb.*` 복사 테이블은 계속 거절

### M8.5 — 엔진·인덱서 프로덕션 하드닝

M11 배포 전 출하 Gate다. DESIGN에 적혀 있으나 MVP가 생략한 질의·빌드 경로를 계약과 맞춘다.

성공: 같은 세대를 질의마다 다시 읽지 않고, 1-hop 결과 수화가 키 배치 SELECT이며, 타깃에서 사라진 키는 결과에서 빠진다. 인덱서는 view를 행 단위로 읽고, Postgres 빌드는 한 스냅샷을 본다. 이전 세대로 `current`를 되돌릴 수 있다.

- [x] D18: `GenerationStore`가 타깃별 `Arc<PinnedGeneration>`을 캐시하고 `current` 변경을 감지한다. 질의마다 전체 파일 체크섬·재로드·역방향 재전치를 하지 않는다
- [x] 엔진은 고유 키를 모아 `hydrate_by_keys` 청크로 수화한다. 키만 반환하고 잔여 필터가 없으면 타깃 수화를 생략한다
- [x] 구세대 키가 타깃에서 없으면 해당 결과 행을 제외하고 경고·카운터를 남긴다. 빈 속성 맵의 유령 행을 내지 않는다
- [x] Postgres 단일 키 수화 `= ANY($1)`는 Int·String뿐 아니라 Uuid·Decimal·Date·Timestamp·Timestamptz도 받는다
- [x] `stream_view_columns`는 `fetch()`로 행을 흘린다. `fetch_all()`로 전체를 올린 뒤 stream으로 감싸지 않는다
- [x] 인덱서 노드 키는 정렬된 한 벌만 유지한다. `seen`·`keys`·`keys.clone()`·`HashMap`으로 같은 키를 복제하지 않는다
- [x] `mapping.json`과 세대 디렉터리까지 `fsync`한 뒤 `current`를 바꾼다. `keys/*`·`.csc`는 현재도 파일 `sync_all`을 한다
- [x] Postgres 빌드는 한 연결에서 `REPEATABLE READ READ ONLY` 트랜잭션으로 노드·엣지 view를 읽는다. SQLite 빌드는 한 읽기 연결의 스냅샷을 쓴다
- [x] `overgraph-indexer list-generations` · `rollback --target <id> --generation <id>`
- [x] 세대 id는 `YYYYMMDDTHHMMSSZ`와 짧은 고유 접미사를 쓴다. millis 단독 id는 쓰지 않는다
- [x] 질의 예산에 스캔 엣지·중간 행을 추가한다. 초과 시 실패
- [x] 타깃 풀 `acquire_timeout`을 설정으로 노출한다. sqlx 기본 30초를 질의 timeout과 맞춘다
- [x] 세대 로드 시 역방향 eager 전치는 설정 옵션이다. 기본은 첫 역방향 질의의 `OnceLock`을 유지해도 된다

### M9 — 매핑 작성 카탈로그 (sql-mcp 작성 표면)

성공: 작성자가 물리 스키마·컬럼 샘플을 HTTP로 보고 `table → view → node|edge`를 등록할 수 있다. 타깃 DSN은 응답·로그에 없다. sample은 끌 수 있다.

- [x] `GET /api/databases/{id}/tables?schema=` · describe에 `schema` 분리. Postgres는 `schema.table` 합성 이름에 의존하지 않음
- [x] Postgres 테이블 목록은 `pg_catalog`·`information_schema`를 기본 제외한다
- [x] `GET /api/databases/{id}/tables/{table}/columns/{column}/sample?schema=&limit=` 및 설정 `sample_limit`. `sample_enabled`로 끌 수 있고, 켜져 있으면 admin 토큰만 호출한다
- [x] `GET /api/meta?kind=` 허용 kind만. 그 외 `validation`
- [x] HTTP·타깃 오류 메시지에서 DSN/비밀번호 마스킹. 목록 응답은 계속 시크릿 비노출
- [x] HTTP 관리 리스너 Host allowlist(기본 loopback, 추가 호스트는 설정/환경 변수)
- [x] 저장소 `skills/`에 매핑 작성·등록 절차. MCP 서버·질의 MCP는 두지 않음
- [x] SQLite 타깃 `table.schema == "main"`을 연결 검증에서도 거절(현재는 컴파일 `qualify_table`만 강제)

### M10 — 상품 운영 런타임

성공: 루프백이 아닌 배포에서 토큰 없이 Bolt/관리 HTTP에 붙지 못하고, TLS를 켠 공식 드라이버가 advertise 주소로 질의하며, `/readyz`가 준비 상태를 구분하고, 예산 초과는 실패하며, timeout과 다른 세션·`/health`가 CPU 질의에 막히지 않는다. `boltr 0.3.1`에서 같은 연결의 실행 중 `RESET`과 연결 종료는 `execute`가 끝난 뒤에야 읽힌다.

- [x] D15·D19: query/admin 토큰. 파일 또는 환경 변수. 로그·에러에 토큰을 넣지 않음. 루프백만 개발용 no-auth 허용. 역할마다 복수 토큰
- [x] D16: Bolt TLS(`boltr` `tls` feature). 인증서·키 경로 설정. 평문 `bolt://`는 루프백 개발만
- [x] 관리 HTTP TLS(인증서 설정 시). Host allowlist와 함께
- [x] `OVERGRAPH_BOLT_ADVERTISE_ADDR`는 클라이언트가 재접속할 `host:port`다. bind 주소 `0.0.0.0`을 ROUTE에 넣지 않는다. Bolt listen이 루프백이 아니고 advertise가 비어 있으면 `Config::load`에서 기동을 거절한다
- [x] D22: `GET /health`·`GET /readyz`는 비인증. `/metrics`는 비인증·클러스터 내부 전용. 관리 HTTP가 공개되면 ops listen을 분리한다. `/api/*`는 토큰. `/metrics`는 Prometheus, 히스토그램 단위는 이름에
- [x] D21: `/readyz` 정책과 백그라운드 준비 검사. 종료 중이면 실패
- [x] 엔진 탐색·평가 CPU 구간은 `spawn_blocking`으로 넘기거나 주기적으로 yield한다. timeout 시 취소 플래그를 세우고 CPU 루프가 본다. 이미 실행 중인 Postgres SELECT의 상한은 `statement_timeout`이다. 예산 초과는 절단 성공이 아니라 실패
- [x] `boltr 0.3.1` `message_loop`는 `execute().await`가 끝난 뒤에 다음 프레임을 읽는다. 같은 연결에서 실행 중 `RESET`·연결 종료로 질의를 끊는 것은 M10 성공 조건이 아니다. `execute`가 끝난 뒤 `PULL` 중의 `RESET`은 세션을 정리한다. `interrupt`는 `boltr` 0.5.1에 있고 rust-version 1.100이라 D16을 유지한다
- [x] SIGTERM 시 신규 수락 중단, 진행 중 질의는 상한 시간 안에 끝낸 뒤 종료
- [x] 구조화 로그(`tracing`). 질의 텍스트·파라미터 기본 비기록. 느린 질의는 기간·target·generation만
- [x] 동시 질의 상한. 타깃 풀 대기·`acquire_timeout`·Bolt `max_sessions`를 설정으로 노출
- [x] `/metrics`에 `index_memory_bytes`·`generation_age_seconds`를 둔다

### M11 — 출하 패키지와 배포

성공: CI가 워크스페이스 테스트와 라이선스·권고 검사를 통과시키고, 컨테이너로 서버·인덱서를 띄우며, 단일 레플리카 k8s에서 readiness probe가 동작한다. 빈 `deploy/` stub은 만들지 않고, 이 마일스톤에서 실제 파일과 함께 만든다. M8과 M8.5가 끝나기 전에는 시작하지 않는다.

- [x] `.github/workflows/ci.yml`: `cargo fmt --all --check`, clippy, `cargo test --workspace`, `cargo deny check`, `cargo audit`. Postgres는 서비스 컨테이너. 허용 라이선스에 ELv2를 넣지 않는다
- [x] Dockerfile: 런타임 이미지에 `overgraph-server`와 `overgraph-indexer`. non-root
- [x] `deploy/SETUP.md`: 시크릿은 env/Secret, 카탈로그·인덱스 볼륨, PVC는 `ReadWriteOnce`(`ReadWriteOncePod` 아님), Deployment `Recreate`, `pool_max` × 레플리카 ≤ 타깃 `max_connections`, ETL 후 인덱서, advertise 주소, catalog `VACUUM INTO` 백업, 세대 rollback
- [x] D20: `deploy/k8s/base/`: replicas 1, PVC `ReadWriteOnce`, 서버 Deployment `strategy.type: Recreate`, 인덱서 Job + required `podAffinity`(같은 hostname). `ReadWriteOncePod`와 기본 `RollingUpdate`는 쓰지 않는다. 서버 Pod sidecar로 인덱서를 상시 두지 않는다. readiness `/readyz`, Bolt·관리·ops 포트 분리. Bolt advertise는 Service DNS. `/metrics`는 Ingress에 올리지 않는다
- [x] 카탈로그 SQLite는 서버 rw + 인덱서 RO, 같은 호스트. `PRAGMA user_version` 마이그레이션. 멀티 레플리카는 카탈로그 저장을 옮기기 전에는 하지 않음
- [x] README에 컨테이너 quickstart 링크. 계약 본문은 ARCHITECTURE로만 연결

### M12 — HTTP 질의 API와 탐색 성능

성공: 드라이버 없는 클라이언트가 인증된 HTTP로 같은 읽기 Cypher를 보내고, 양끝 고정 1-hop이 존재 검사로 끝난다. GraphBLAS C 의존은 이 마일스톤의 출하 조건이 아니다. 스캔 엣지·중간 행 예산은 M8.5에서 먼저 넣는다.

- [x] D17: `POST /v1/graphs/{target}/query` JSON. 선택 `Accept: application/x-ndjson`. 토큰은 query Bearer
- [x] HTTP 질의 취소. 진행 중 query id만
- [x] 플래너: 양끝 고정 1-hop은 존재 검사(expand-into). 시작점 선택은 키·선택적 속성 푸시다운 유지
- [ ] GraphBLAS·속성 CSC 인덱스·증분 CSC는 M12 이후. 인덱서는 계속 전체 재빌드

## 미결정

- Hydra 대체 시 그래프 쓰기 정본 위치 (PG 테이블 vs Overgraph 쓰기 저장소). 상품 읽기 출하와 분리한다
- 매핑 작성 UI(`GET /ui`)를 둘지. 두면 sql-mcp semantic-ui의 table/view 캔버스만 보고, cube/metric/role 화면은 가져오지 않음
- OTLP export와 실패 질의 외부 싱크. M10 metrics 이후
- 인덱서 관리 HTTP 매핑 스냅샷과 세대 객체 저장소 게시. 멀티 레플리카 읽기와 같이 M11 이후
- Postgres `CancelRequest`로 실행 중 SELECT를 즉시 끊을지. M10 기본 상한은 `statement_timeout`이다
- `boltr` 0.5 `interrupt`로 같은 연결 실행 중 `RESET`을 받을지. rust-version 1.100이라 MSRV 1.94에서는 올리지 않는다
