# ARCHITECTURE.md

컴포넌트 *간* 계약과 인터페이스 형태. 내부 구현은 코드가 들어온 폴더의 `DESIGN.md`에 둔다. 등록 JSON 필드 정본은 매핑 스키마(M1에서 `crates/mapping/schema/`에 둔다)다.

## 1. 계약사항 (불변 규칙)

1. **원본은 타깃 RDB.** 노드·엣지·속성의 정본은 DW/마트 등 타깃 RDB의 기존 테이블이다. Overgraph는 그래프를 따로 적재하지 않고, 타깃에 **읽기 SELECT만** 한다. INSERT/UPDATE/DELETE/DDL과 RDB 안 `CREATE VIEW`는 하지 않는다. DB 세션 레벨에서도 읽기 전용을 강제한다(SQLite `read_only`/`PRAGMA query_only=ON`, Postgres `default_transaction_read_only = on`). 매핑은 타깃 RDB 밖 **임베디드 SQLite 카탈로그 DB**에 두고, 인덱스·세대 정보는 타깃 RDB 밖 디렉터리에 둔다.
2. **매핑 계층은 `table → view → ontology`.** `table`은 물리 카탈로그다. `view`는 그레인이 고정된 논리 행집합이다. 단일 물리 테이블도 identity view를 거친다. `ontology`의 노드·엣지는 view 하나에 연결된다. cube·metric 모델은 쓰지 않는다. 물리 식별자와 논리 이름은 분리한다. 매핑 등록·수정은 임베디드 카탈로그 DB 대상 **HTTP `/api/meta`**로 수행하며, 스키마와 전체 연결 검증을 통과할 때만 반영한다(실패 시 변경하지 않음). **그래프 스키마 발견의 정본은 이 매핑이다.** 게시 질의는 세대 `mapping.json`을 보고, 작성·발견은 `/api/meta`와 `/api/databases`를 본다. Hydra/Neo4j식 `labels()`·`properties()`·`CALL db.*`·노드 객체 `RETURN`으로 스키마를 노출하지 않는다.
3. **view 그레인.** 노드 view는 행 하나가 정점 하나이고, 안정된 키가 있으며, 키가 NULL이 아니고 유일해야 한다. 노드 속성 보강은 `many_to_one` 또는 `one_to_one` join만 허용한다. `one_to_many` 연결은 노드 view에 넣지 않고 엣지로 둔다. `joins`가 1개 이상이면 `relationship`이 필수이며, 조인 그래프는 단일 연결 컴포넌트여야 한다(`CROSS JOIN` 폴백 금지). `union`은 `UNION ALL`이다. 정적 선언 외에 **인덱서 빌드 시 노드 키 NOT NULL·유일성(중복 거절)을 런타임 검증**한다. 엣지 view는 행 하나가 관계 하나이고, 양끝 노드 키가 있어야 한다.
4. **인덱스는 가속기.** 희소 압축 인덱스(CSC)는 멀티홉 탐색용이다. 인덱스와 세대 매니페스트·매핑 스냅샷·`current` 포인터는 타깃 RDB **밖** 파일에 둔다. 디스크에는 정방향(직사각행렬 `N_from × N_to`)과 멀티엣지용 `edge_ordinal`을 저장하고, 역방향은 로드 시 `OnceLock`으로 메모리 전치한다. 세대는 불변이며, 세대 안에 빌드 시점 **매핑 해시와 `mapping.json` 스냅샷**을 묶어 낮 중 `/api/meta` 변경이 게시 세대 질의에 영향을 주지 않게 격리한다. 게시는 세대 파일을 쓴 뒤 `current`를 로컬 FS 원자 교체(`tmp → fsync → rename → dir fsync`)한다. 질의는 고정된 한 세대를 본다. GC는 `current`와 최근 N세대뿐 아니라 현재 pin 중인 세대도 보존한다.
5. **낮 시간 읽기 고정.** DW/마트는 야간 ETL로 적재하고 낮에는 데이터가 바뀌지 않는다고 가정한다. 인덱스 빌드는 ETL의 마지막 단계이거나 그 직후다. 낮에 ETL이 돌면 같은 ETL 안에서 인덱스를 다시 빌드한다. 새 세대가 게시되기 전에는 이전 세대로 질의를 계속한다. WAL overlay는 두지 않는다. 권장 운영은 테이블 교체 후 인덱서 실행이며, ETL 중 구세대 수화에서 타깃 행이 누락된 경우 해당 결과 행을 제외하고 경고 로그·메트릭을 남긴다. 속성이 모두 NULL인 유령 행으로 대체하지 않는다. 한 번의 인덱스 빌드는 타깃의 한 스냅샷을 본다.
6. **질의는 읽기 Cypher.** 입력은 읽기 OpenCypher다. `CREATE`/`MERGE`/`SET`/`DELETE`와 타깃 쓰기는 거절한다. 파서는 좁은 읽기 EBNF에 대한 **순수 Rust 수작업 재귀 하강 파서**로 작성한다. 파서가 거절한 구문은 느린 계획으로 우회하지 않는다. `*1..n` 가변 길이는 상한이 필수이며, 시맨틱은 **도달 가능 고유 정점 집합(reachability)**이다. 탐색은 인덱스를 쓰고, 속성 수화는 같은 세대가 가리키는 view SELECT로 타깃에서 읽는다. 공개 **질의** 표면의 첫 계약은 **Bolt**다. 질의 MCP는 두지 않는다. 관리 HTTP는 `/api/meta`·`/api/databases`다. 드라이버 없는 클라이언트를 위한 HTTP 질의 API는 Bolt 운영이 갖춰진 뒤의 상품 표면이며, 같은 엔진·같은 예산·같은 인증을 쓴다.
7. **재료의 쓰임.** Cypher 부분집합·CSC·세대 게시·Bolt 세션의 **설계**는 `references/hydradb/`를, `table`/`view` 매핑·view 컴파일·카탈로그 API의 **설계**는 `references/sql-mcp/`를 본다. HydraDB 코드는 Elastic License 2.0이므로 **참고만** 하고 소스·크레이트·매직 문자열을 복사·링크하지 않는다. 구현은 다시 작성한다. Bolt 프로토콜·세션 계층은 허용 라이선스 크레이트 **`boltr 0.3.1` (MIT/Apache-2.0)**의 서버 프레임워크(`boltr::server`)를 사용하고, 백엔드(`BoltBackend`·단일 문장 읽기 TX 제약)를 자체 작성한다. SlateDB, 객체 저장소 그래프 원본, `pg_hydradb`의 인접 복사 테이블, 쓰기 경로, 분산 리스는 Overgraph의 원본이 아니다.
8. **구현 언어는 Rust(MSRV 1.94+, `sqlx 0.9.1`·`boltr 0.3.1` 기준)다.** 타깃 클라이언트는 **sqlx**다. 테스트 타깃은 SQLite, DW 타깃은 Postgres다. `sqlx::AnyPool`은 쓰지 않고 `SqlitePool`/`PgPool`을 분리 추상한다. 매핑·인덱스 빌드·질의 수화가 같은 타깃 추상을 쓰되, 인덱서용 무제한 스트리밍 스캔과 엔진용 파라미터 바인딩·상한·타임아웃 수화 경로를 분리한다.
9. **상품 운영.** 루프백이 아닌 listen은 토큰 인증을 요구한다. 토큰은 query와 admin으로 나눈다. 매핑 쓰기와 컬럼 sample은 admin이다. 배포 기본은 TLS다. 질의 예산 초과와 준비되지 않은 프로세스는 부분 성공으로 숨기지 않는다. 카탈로그 SQLite writer는 서버 하나다. 카탈로그 WAL과 인덱스 `flock`은 같은 호스트의 로컬 파일시스템에서만 쓴다. 기본 배포 레플리카는 1이고, 인덱서는 그 호스트에서 배치로 실행한다. 서버 볼륨 AccessMode는 `ReadWriteOnce`이고, 서버 교체는 기존 Pod를 내린 뒤 올린다. `/metrics`는 클러스터 내부에만 연다. HydraDB 코드·SlateDB·쓰기 경로를 상품 조건으로 두지 않는다.

정적 필터(`scope_filter`, `default_filter`)는 **`table` 문서에만** 두고 물리 컬럼 이름을 쓴다(`view` 별도 필터 없음). 필터는 신뢰된 SQL 조각이며 새 DSL을 두지 않는다. 공용 CSC와 충돌하는 역할별 행 필터(`permission_filters`, `role`)는 첫 범위에 두지 않는다. 등록 저장 시에는 스키마와 전체 연결 그래프를 검증하고, 질의 직전에는 Cypher가 가리키는 라벨·관계·속성이 고정 세대의 `mapping.json`에 있는지 검사한다. 실패하면 거절한다.

## 2. 컴포넌트

Cargo workspace 크레이트 경계는 단방향 의존을 유지한다.

| 컴포넌트 | 경로 | 책임 |
|----------|------|------|
| 매핑 | `crates/mapping/` (M1) | `table`·`view`·`node`·`edge` JSON Schema · 예시 · 연결 검증 · 임베디드 SQLite 카탈로그 저장소 |
| 타깃 | `crates/target/` (M2) | `sqlx` SQLite/Postgres 분리 추상 · DB 읽기 전용 강제 · DW 타입 디코더 · `view → SELECT` 컴파일 · 스트리밍 스캔 / 수화 조회 |
| 인덱스 포맷 | `crates/index/` (M3) | 세대 `manifest` · `mapping.json` · 양방향 key 테이블 · 직사각 CSC + `edge_ordinal` · 원자 교체 · `OnceLock` 역방향 전치 |
| 인덱서 | `crates/indexer/` (M3) | ETL CLI. 카탈로그 RO 읽기 · 노드/엣지 view 스트리밍 SELECT · 검증 · CSC 세대 빌드·게시 · GC |
| 엔진 | `crates/engine/` (M4) | 수작업 읽기 Cypher 파서 · 바인딩 · 세대 pin · 양방향/멀티홉 CSC 탐색 · 타깃 수화 |
| 서버 | `crates/server/` (M6) | Bolt 질의 리스너(`boltr::server` + 자체 `BoltBackend`) · HTTP `/api/meta`·`/api/databases` · 임베디드 카탈로그 DB 소유 |
| 타깃 DB | 외부 SQLite(test) · Postgres(DW) | `sqlx` SELECT only |
| 인덱스 저장 | 타깃 밖 디렉터리 | 불변 세대 · 양방향 키↔ordinal · `mapping.json` · `current` |

`references/`(`hydradb/`, `sql-mcp/`)는 로컬 참고용이며 git에 올리지 않는다.

```text
 Admin/UI ── HTTP /api/meta, /api/databases ──▶ server ──▶ catalog SQLite
                                                 │
 ETL ──적재──▶ Target RDB                        │
  │                                              │
  └── indexer ──RO read──▶ catalog SQLite        │
         ├── stream SELECT view ──▶ Target RDB   │
         └── write generation + current ──▶ index dir

 Client ── Bolt / read Cypher ──▶ server ──▶ engine
                                              ├─ CSC + mapping.json / current ◀── index dir
                                              └─ sqlx SELECT (hydrate) ──▶ SQLite | Postgres
```

## 3. 매핑 형태

참조 방향은 `table → view → node|edge`다. 논리 `name`은 `^[A-Za-z_][A-Za-z0-9_]*$`. 물리 경로·컬럼은 `sql-mcp`와 같이 따옴표·백틱·제어문자·`;`를 금지한 `physical_ident`다. 물리명이 논리 패턴 밖이면 view 컬럼에 별칭을 두고 mapping에 물리를 남긴다.

| 문서 | 필수 | 규칙 |
|------|------|------|
| `table` | `kind`, `name`, `target`, `db`, `schema`, `table`, `columns`, `pk`, `fk`, `scope_filter`, `default_filter` | 물리 카탈로그. SQLite 타깃 `schema`는 `"main"`. PK/FK는 타깃이 노출한 제약만(이름 패턴 추론 금지). `scope_filter`·`default_filter`는 nullable 정적 SQL 조각. `permission_filters`/`role` 없음 |
| `view` | `kind`, `name`, `target`, `combine`, `sources`, `columns` | `combine`은 `join` / `union`(`UNION ALL`). `sources[]`는 `{ kind: "table", table, alias? }`. source 1개 + `joins: []`는 identity. `joins` ≥ 1이면 `relationship`(`many_to_one`·`one_to_one`·`one_to_many`) 필수 및 단일 연결 컴포넌트 검증(`CROSS JOIN` 거절). 노드에 묶인 view는 `one_to_many` 거절 |
| `node` | `kind`, `name`, `target`, `view`, `key`, `properties` | `name`이 Cypher 라벨(타깃 내 유일). `key`는 view 컬럼(복합 키 허용, `properties` 중복 없이도 Cypher에서 조회 가능). `properties[]`는 view 컬럼 |
| `edge` | `kind`, `name`, `target`, `view`, `from`, `to`, `from_key`, `to_key` | `name`이 관계 타입(**타깃 내 전역 유일**). `from`/`to`는 node `name`. 양끝 키는 해당 node `key`와 대응. **멀티엣지 허용**: `properties`가 있으면 `key`(관계 식별 컬럼, 복합 키 허용, NOT NULL·유일) **필수**, 없으면 선택 |

같은 `target`의 node·edge만 한 그래프다. 카탈로그 문서는 `(kind, name)`으로 유일하며(HTTP `/api/meta/{kind}/{name}` 경로 일관성), 그래프는 `target` 단위로 격리된다. view·node·edge가 닿는 leaf table의 `target`은 문서와 같아야 한다.

노드 view 예: `customer` identity view, 또는 `customer`에 `region`을 `many_to_one`으로 붙인 view. 엣지 view 예: `sales_history`처럼 `customer_id`, `product_id`, `sale_id`(edge `key`)를 가진 행, 또는 부서-직원 매핑 테이블.

**HTTP 관리 표면 (`server/`):**
- `/api/meta` (`GET`/`POST`/`PUT`/`DELETE`): 임베디드 SQLite 카탈로그 DB CRUD. 요청/응답 JSON. 단일 문서 스키마 검증 + 반영 후 전체 연결 검증 통과 시에만 트랜잭션 커밋.
- `/api/databases`: 설정된 타깃 목록 및 물리 테이블/컬럼 조회 보조. 시크릿/DSN 비노출.
- **M9에서 고정할 작성 보조** (sql-mcp 물리 카탈로그 패턴, cube/MCP 없음): `GET /api/databases` 항목은 계속 시크릿 없이 타깃을 나열한다. 테이블 목록·컬럼 describe는 `?schema=`로 물리 스키마를 가른다. Postgres 목록은 `pg_catalog`·`information_schema`를 기본 제외한다. `GET /api/databases/{id}/tables/{table}/columns/{column}/sample?schema=&limit=`는 해당 물리 컬럼의 NULL 아닌 값을 상한(`sample_limit`)만큼 반환한다. sample은 `sample_enabled`로 끌 수 있고, 켜져 있으면 admin 토큰만 호출한다. `GET /api/meta?kind=`는 `table|view|node|edge`만 허용한다. `/api/meta` 쓰기는 admin 토큰이다. 관리 HTTP는 기본 loopback Host만 받고, 추가 Host는 설정으로 연다. 오류 JSON `{code,message}`에 DSN/비밀번호를 넣지 않는다.

## 4. 인덱스 세대 형태

인덱스 루트는 기동 설정 경로다. 타깃 DSN·카탈로그 DB 경로와 분리한다.

```text
<index-root>/
  <target>/
    generations/<generation-id>/
      manifest              # generation-id, target, built_at, mapping_hash, edge counts, checksum
      mapping.json          # 빌드 시점 매핑 스냅샷 (런타임 /api/meta 변경 격리)
      keys/<label>          # 양방향 canonical key ↔ dense u32 ordinal (복합 키 + 타입 태그)
      edges/<rel-type>.keys # edge.key가 있는 엣지의 edge_ordinal → canonical edge key
      <rel-type>.csc        # 직사각행렬 (N_from × N_to): pointers · dst_ordinals · edge_ordinals
    current                 # 게시된 generation-id
```

파일 매직·필드 배치는 M3에서 Overgraph 이름으로 정한다. HydraDB 매직 문자열을 그대로 쓰지 않는다. 디스크의 `<rel-type>.csc`는 정방향(`from → to`)만 저장하며, 역방향(`to → from`)은 엔진 로드 시 `OnceLock`으로 메모리 전치한다.

빌드 입력은 노드 view의 키, 엣지 view의 양끝 키, (`edge.key`가 있으면) 엣지 키다. 속성 컬럼은 인덱스에 넣지 않는다. 노드 키를 먼저 적재해 `key → u32` 사전을 만든 뒤 엣지를 스트리밍 변환한다. Postgres 빌드는 한 연결의 `REPEATABLE READ READ ONLY` 트랜잭션에서 노드·엣지 view를 읽는다. **빌드 검증 실패 조건**: 노드 키 NULL/중복, `edge.key` NULL/중복, 양끝이 노드 키에 없음(끊긴 끝점). 하나라도 걸리면 그 세대 빌드를 실패로 두고 `current`를 바꾸지 않는다. 세대 파일과 `mapping.json`을 기록·`fsync`한 뒤 `current`를 `tmp` 기록 → `fsync` → `rename` → 부모 디렉터리 `fsync`로 원자 교체하며, `current`·최근 N세대와 현재 pin 중인 세대를 보존해 GC한다. 운영자는 보존된 이전 세대로 `current`를 되돌릴 수 있다. 세대 id는 UTC 시각과 짧은 고유 접미사다.

질의 프로세스는 타깃별 게시 세대를 메모리에 캐시한다. `current`가 바뀌면 새 세대를 로드하고, 진행 중 질의는 이미 pin한 세대를 끝까지 본다. 질의마다 세대 파일 전체를 다시 읽고 체크섬을 다시 계산하지 않는다.

## 5. 질의 실행 형태

```text
read Cypher
  → parse (hand-written recursive descent, reject writes/unsupported syntax)
  → pin current generation + load its mapping.json
  → bind labels, rel types, properties to pinned mapping.json
  → CSC expand (forward or OnceLock transpose; bounded variable-length reachability)
  → hydrate keys via target view SELECT (chunked, dialect-aware, timeout/budget)
  → filter (3-valued NULL match) / aggregate / order / window / rows
```

**Cypher 읽기 부분집합 (현재 구현 + 이후):**
- **지원**: `MATCH`(방향성 단일/체인 패턴, 라벨 생략 시 관계 정의에서 추론, 인라인 속성), 노드 단독 `MATCH`, `OPTIONAL MATCH`(선행 `MATCH` 뒤), `UNWIND $list AS alias`, `WITH` 프로젝션·별칭·선택 `WHERE`, `WHERE`(`AND`/`OR`/`NOT`, 비교 연산자 `=`/`<>`/`<`/`>`/`<=`/`>=`, `STARTS WITH`, `ENDS WITH`, `CONTAINS`, `IN`, `IS [NOT] NULL`), `RETURN`(`<var>.<prop>` · 별칭 · `DISTINCT` · 집계 `count`/`count(DISTINCT)`/`sum`/`avg`/`min`/`max`/`collect` · `count(*)` · 비집계 항목과 집계를 같이 쓰면 비집계 항목이 암시적 그룹 키), `UNION`/`UNION ALL`(읽기, 같은 열 이름, 혼합·중첩 없음), 상한이 있는 가변 길이(`*1..n` / `*..n` / `*k` — **reachability** 시맨틱, `*0..n`은 시작 정점 포함, `from != to` 엣지의 `max_hops > 1`은 거절), `ORDER BY`/`SKIP`/`LIMIT`, 스칼라·리스트·맵 파라미터(`$name`). `WITH` 뒤 `WHERE`는 프로젝션 별칭을 참조할 수 있다. 관계 인라인 속성. 결과 값은 타깃 DW 타입과 `collect()` 리스트를 보존한다. 쓰기 절 거절은 파서가 한다. 식별자·문자열 리터럴에 `CREATE`/`DELETE` 부분 문자열이 있어도 읽기 질의는 거절하지 않는다. 스키마 발견은 매핑 카탈로그(§1.2). reachability는 Hydra experimental·Neo4j trail과 경로 다중도가 다를 수 있다(D13).
- **거절**: 쓰기 절(`CREATE`/`MERGE`/`SET`/`DELETE`/`REMOVE`), `RETURN *`, 상한 없는 `*`/`*1..`, 무방향 패턴, 다중 관계 타입, `RETURN n`(노드/관계 객체 반환), `CALL`, 경로 변수, `WITH *`, 선행 `MATCH` 없는 `OPTIONAL MATCH`.
- **이후**: 쉼표로 이은 `MATCH` 패턴. `CALL algo.*`·GDS·경로 객체 반환은 상품 읽기 범위 밖.

가변 길이의 정본 시맨틱은 도달 가능 **고유 정점 집합**이다. 같은 끝점에 이르는 서로 다른 경로를 여러 행으로 내지 않고, 한 경로 안에서 관계 재사용을 허용하는 trail과도 다르다.

속성 조건은 인덱스 탐색 후 수화 필터이거나, 단일 변수 `AND` 조건으로 시작 정점을 view SELECT로 먼저 고른 뒤 ordinal로 바꾼다. 중간 frontier 확장 상한과 수화 키 상한을 강제한다. 수화는 결과 행마다 키 하나 SELECT가 아니라, 고유 키를 모아 방언별 청킹(`IN` / Postgres `= ANY(...)` / 복합 키 `VALUES`)으로 읽는다. 키 컬럼만 반환하고 잔여 필터가 없으면 타깃 수화를 생략한다. Postgres `ANY` 키 타입은 매핑된 키 `TargetValue`를 따르며 Timestamptz를 포함한다. Bolt String 파라미터는 내용만으로 타입을 추측하지 않고, 바인딩 후 비교 대상 컬럼의 매핑 `type`으로만 coerce한다. 타깃에 물리 자유 SQL을 호출자가 넣는 경로는 없다.

**Bolt 프로파일 (`crates/server/`):**
- Bolt 프로토콜·핸드셰이크·세션 상태 머신은 `boltr 0.3.1`(MIT/Apache-2.0, MSRV 1.91)의 `boltr::server`를 사용하고, Overgraph는 `BoltBackend`와 단일 문장 읽기 TX 제약을 구현한다.
- Bolt 5.1–5.4(`HELLO` + `LOGON`)만 지원하고 Bolt 4.4는 제외한다.
- 인증: 현재 구현은 개발용 no-auth다. 상품 운영(M10)은 query 토큰을 검증한다. 드라이버는 아무 username과 비밀번호 필드의 토큰을 보낸다. 루프백만 설정으로 no-auth를 허용한다. 거절된 `LOGON`은 연결을 닫는다.
- Bolt `database` 파라미터로 `target`을 선택한다(생략 시 설정된 `default_target`, 미설정이면 거절).
- `bolt://` 직접 연결 + 단일 노드 `ROUTE` 응답. `ROUTE` 주소는 listen 주소가 아니라 클라이언트가 재접속할 advertise `host:port`다. Bolt listen이 루프백이 아니면 advertise가 필수다. 읽기 전용이어도 공식 드라이버 `execute_query` 라우팅을 위해 `WRITE`/`READ`/`ROUTE`를 같은 주소로 내려준다.
- 단일 문장 auto-commit 읽기 및 **단일 문장 읽기 트랜잭션(`BEGIN` → `RUN` → `PULL` → `COMMIT`, Neo4j `execute_query`/`execute_read` 호환)** 수용(두 번째 문장·쓰기 거절).
- `PULL {n}` 청킹, `DISCARD`, 에러 시 `FAILED` → `RESET` 전까지 후속 `IGNORED` 처리는 `boltr::server` 상태 머신을 사용한다.
- DW 타입(`NUMERIC`/`DECIMAL`, `DATE`, `TIMESTAMP`/`TIMESTAMPTZ`, `UUID`) PackStream 변환 규칙을 M6에서 고정한다. 질의 결과 경로도 이 변환을 탄다. 문자열 파라미터는 Bolt String이면 타깃 String으로 둔다.
- 질의 예산(`max_rows`, `max_frontier`, `max_hydrate_keys`, `timeout`, M8.5부터 스캔 엣지·중간 행)을 넘기면 일부 행을 성공으로 자르지 않고 실패한다.
- TLS: `boltr 0.3.1` `tls` feature. 인증서가 있으면 Bolt를 TLS로 연다. 클라이언트는 `bolt+s://` / `neo4j+s://`(사설 CA는 `+ssc`).
- 질의 timeout은 실행 중 읽기 질의의 취소 플래그를 세운다. CPU 탐색·평가는 tokio 워커를 막지 않게 넘기고 그 플래그를 본다. 이미 서버에서 도는 Postgres SELECT의 상한은 `statement_timeout`이다. `boltr 0.3.1`은 `execute`가 끝난 뒤에야 같은 연결의 `RESET`과 연결 종료를 읽는다. `execute` 이후 `PULL` 단계의 `RESET`은 세션 정리에 쓴다.

**운영 HTTP (M10에서 고정):**
- Bolt 질의 포트, 관리 HTTP 포트, (M12) 질의 HTTP 포트를 분리한다. 관리 HTTP가 Ingress로 공개되면 ops listen을 추가로 둔다.
- `GET /health`: 프로세스 생존. 토큰 없음. 기본은 관리 포트. 관리 포트가 공개되면 ops listen에만 둔다.
- `GET /readyz`: 토큰 없음. `/health`와 같은 listen. 카탈로그 오픈과 `default_target`(없으면 구성된 타깃)의 풀·게시 세대가 가능할 때만 성공. 다른 타깃 장애만으로 실패하지 않는다. 종료 중이면 실패. 본문보다 상태 코드가 정본이다. probe는 백그라운드 검사 결과를 본다.
- `GET /metrics`: 토큰 없음. 클러스터 내부 전용. 기본은 관리 포트이되 Ingress에 올리지 않는다. 관리 포트가 공개되면 ops listen에만 둔다. Prometheus. 히스토그램 단위는 메트릭 이름에 둔다. `index_memory_bytes`·`generation_age_seconds`를 포함한다.
- `/api/meta` 쓰기와 column sample은 admin 토큰이다. `/api/meta`·`/api/databases` 조회는 query 또는 admin 토큰이다. 질의 HTTP는 query 토큰이다. 루프백 개발만 예외를 설정으로 연다.
- 카탈로그 SQLite는 서버만 쓰고 인덱서는 같은 호스트에서 읽기 전용이다. 기본 K8s 인덱서 실행은 서버와 같은 노드의 Job이다. 기본 배포는 레플리카 1이다. 서버 볼륨은 `ReadWriteOnce`이고, 서버 Deployment 교체는 기존 Pod를 내린 뒤 올린다.

**HTTP 질의 API (M12):**
- `POST /v1/graphs/{target}/query` JSON `{ query, parameters?, query_id? }`. 응답은 `query_id`·열 이름·행, 또는 오류 `{code,message}`.
- `Accept: application/x-ndjson`이면 `header` 다음에 행을 스트리밍하고 `summary`로 닫는다.
- `POST /v1/queries/{query_id}/cancel`은 진행 중 query id만 받는다. 끝난 id는 404.
- 인증은 query Bearer 토큰. Bolt와 같은 엔진·세대 pin·예산을 쓴다.
