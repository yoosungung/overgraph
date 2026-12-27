# ARCHITECTURE.md

컴포넌트 *간* 계약과 인터페이스 형태. 내부 구현은 코드가 들어온 폴더의 `DESIGN.md`에 둔다. 등록 JSON 필드 정본은 매핑 스키마(M1에서 `mapping/schema/`에 둔다)다.

## 1. 계약사항 (불변 규칙)

1. **원본은 타깃 RDB.** 노드·엣지·속성의 정본은 DW/마트 등 타깃 RDB의 기존 테이블이다. Overgraph는 그래프를 따로 적재하지 않고, 타깃에 **읽기 SELECT만** 한다. INSERT/UPDATE/DELETE/DDL과 RDB 안 `CREATE VIEW`는 하지 않는다. 매핑·인덱스·세대 정보는 타깃 RDB에 두지 않는다.
2. **매핑 계층은 `table → view → ontology`.** `table`은 물리 카탈로그다. `view`는 그레인이 고정된 논리 행집합이다. 단일 물리 테이블도 identity view를 거친다. `ontology`의 노드·엣지는 view 하나에 연결된다. cube·metric 모델은 쓰지 않는다. 물리 식별자와 논리 이름은 분리한다.
3. **view 그레인.** 노드 view는 행 하나가 정점 하나이고, 안정된 키가 있으며, 키가 NULL이 아니고 유일해야 한다. 노드 속성 보강은 `many_to_one` 또는 `one_to_one` join만 허용한다. `one_to_many` 연결은 노드 view에 넣지 않고 엣지로 둔다. 엣지 view는 행 하나가 관계 하나이고, 양끝 노드 키가 있어야 한다.
4. **인덱스는 가속기.** 희소 압축 인덱스(CSC)는 멀티홉 탐색용이다. 인덱스와 세대 매니페스트·`current` 포인터는 타깃 RDB **밖** 파일에 둔다. 세대는 불변이고, 게시는 세대 파일을 쓴 뒤 `current`를 원자적으로 바꾼다. 질의는 고정된 한 세대를 본다.
5. **낮 시간 읽기 고정.** DW/마트는 야간 ETL로 적재하고 낮에는 데이터가 바뀌지 않는다고 가정한다. 인덱스 빌드는 ETL의 마지막 단계이거나 그 직후다. 낮에 ETL이 돌면 같은 ETL 안에서 인덱스를 다시 빌드한다. 새 세대가 게시되기 전에는 이전 세대로 질의를 계속한다. WAL overlay는 두지 않는다.
6. **질의는 읽기 Cypher.** 입력은 읽기 OpenCypher다. `CREATE`/`MERGE`/`SET`/`DELETE`와 타깃 쓰기는 거절한다. 파서가 거절한 구문은 느린 계획으로 우회하지 않는다. 탐색은 인덱스를 쓰고, 속성 수화는 같은 세대가 가리키는 view SELECT로 타깃에서 읽는다. 공개 표면은 **Bolt**다. HTTP·MCP는 이 계약의 첫 표면이 아니다.
7. **재료의 쓰임.** Cypher 파서·CSC·세대 게시·Bolt 세션·view 컴파일의 **설계**는 `references/`(HydraDB)와 sql-mcp를 본다. HydraDB 코드는 Elastic License 2.0이므로 **참고만** 하고 소스·크레이트·매직 문자열을 복사·링크하지 않는다. 구현은 다시 작성한다. Bolt 와이어는 허용 라이선스 라이브러리 또는 자체 구현이다. SlateDB, 객체 저장소 그래프 원본, pg_hydradb의 인접 복사 테이블, 쓰기 경로, 분산 리스는 Overgraph의 원본이 아니다.
8. **구현 언어는 Rust.** 타깃 클라이언트는 **sqlx**다. 테스트 타깃은 SQLite, DW 타깃은 Postgres다. 매핑·인덱스 빌드·질의 수화가 같은 타깃 추상을 쓴다.

테이블·view 필터 식은 물리 컬럼 이름을 쓴다. 필터는 신뢰된 SQL 조각이며 새 DSL을 두지 않는다. 등록 저장 시에는 연결 그래프를 검증하고, 질의 직전에는 Cypher가 가리키는 라벨·관계·속성이 ontology에 있는지 검사한다. 실패하면 거절한다.

## 2. 컴포넌트

| 컴포넌트 | 경로 | 책임 |
|----------|------|------|
| 매핑 | `mapping/` (M1) | `table` · `view` · `node` · `edge` JSON Schema · 예시 · 연결 검증 |
| 인덱서 | `indexer/` (코드 도입 시) | ETL 도구. 노드·엣지 view를 SELECT하고 CSC 세대를 빌드·게시 |
| 엔진 | `engine/` (코드 도입 시) | 읽기 Cypher 파싱·계획, CSC 탐색, 타깃 수화 |
| Bolt | `server/` (코드 도입 시) | Bolt 세션. 읽기 Cypher를 엔진에 넘김 |
| 타깃 DB | 외부 SQLite(test) · Postgres(DW) | sqlx SELECT only |
| 인덱스 저장 | 타깃 밖 디렉터리 | 불변 세대 · 키↔ordinal · `current` |

`references/`는 로컬 참고용이며 git에 올리지 않는다.

```
 ETL ──적재──▶ Target RDB
  │
  └── indexer ──SELECT view──▶ Target RDB
                 └── write generation + current ──▶ index dir

 Client ── Bolt / read Cypher ──▶ server ──▶ engine
                                              ├─ CSC / current  ◀── index dir
                                              └─ sqlx SELECT ──▶ SQLite | Postgres
```

## 3. 매핑 형태

참조 방향은 `table → view → node|edge`다. 논리 `name`은 `^[A-Za-z_][A-Za-z0-9_]*$`. 물리 경로·컬럼은 sql-mcp와 같이 따옴표·제어문자·`;`를 금지한 physical ident다. 물리명이 논리 패턴 밖이면 view 컬럼에 별칭을 두고 mapping에 물리를 남긴다.

| 문서 | 필수 | 규칙 |
|------|------|------|
| `table` | `kind`, `name`, `target`, `db`, `schema`, `table`, `columns`, `pk`, `fk` | 물리 카탈로그. PK/FK는 타깃이 노출한 제약만. 이름 패턴으로 추론하지 않음 |
| `view` | `kind`, `name`, `target`, `combine`, `sources`, `columns` | `join` / `union`. source 1개 + `joins: []`는 identity. join은 `many_to_one`·`one_to_one`·`one_to_many`를 적음. 노드에 묶인 view는 `one_to_many`를 거절 |
| `node` | `kind`, `name`, `target`, `view`, `key`, `properties` | `name`이 Cypher 라벨. `key`는 view 컬럼(복합 키 허용). `properties[]`는 view 컬럼 |
| `edge` | `kind`, `name`, `target`, `view`, `from`, `to`, `from_key`, `to_key` | `name`이 관계 타입. `from`/`to`는 node `name`. 양끝 키는 해당 node `key`와 대응. 선택 `key`(관계 식별) · `properties` |

같은 `target`의 node·edge만 한 그래프다. view·node·edge가 닿는 leaf table의 `target`은 문서와 같아야 한다.

노드 view 예: `customer` identity view, 또는 `customer`에 `region`을 `many_to_one`으로 붙인 view. 엣지 view 예: `sales_history`처럼 `customer_id`와 `product_id`를 가진 행, 또는 부서-직원 매핑 테이블.

## 4. 인덱스 세대 형태

인덱스 루트는 기동 설정 경로다. 타깃 DSN과 분리한다.

```text
<index-root>/
  generations/<generation-id>/
    manifest          # generation-id, target, built_at, edge counts, checksum
    keys/<label>      # node key → dense ordinal
    <rel-type>.csc    # vertices · pointers · indices
  current             # 게시된 generation-id
```

CSC 본문은 HydraDB 인덱스와 같이 정점 ordinal, CSC pointers, indices의 평탄 배열이다. 파일 매직·필드 배치는 M3에서 Overgraph 이름으로 정한다. HydraDB 매직 문자열을 그대로 쓰지 않는다.

빌드 입력은 노드 view의 키와 엣지 view의 양끝 키다. 속성 컬럼은 인덱스에 넣지 않는다. 양끝이 노드 키에 없으면 그 세대 빌드를 실패로 두고 `current`를 바꾸지 않는다. 질의 중 속성·관계 상세는 키로 view를 다시 SELECT한다.

## 5. 질의 실행 형태

```text
read Cypher
  → parse / reject writes and unsupported clauses
  → bind labels, rel types, properties to ontology
  → pin current generation
  → CSC expand (fixed hop, bounded variable-length)
  → hydrate keys via node/edge view SELECT
  → rows
```

첫 실행 범위의 Cypher 읽기 부분집합은 HydraDB `cypher-compat.md`의 읽기 쪽을 **참고 기준**으로 한다. 파서·실행기는 HydraDB 코드를 옮기지 않고 작성한다. `MATCH`, `WHERE`, `RETURN`, 상한이 있는 가변 길이, `ORDER BY`/`SKIP`/`LIMIT`. `RETURN *`, 상한 없는 `*`, 쓰기 절은 거절. 공개 표면은 Bolt이며, Neo4j 드라이버의 단일 문장 auto-commit 읽기를 받는다. 엔진 단위 테스트는 Bolt 없이 라이브러리 호출로 먼저 검증한다.

속성 조건은 인덱스 탐색 후 수화 필터이거나, 시작 정점을 view SELECT로 먼저 고른 뒤 ordinal로 바꾼다. 타깃에 물리 자유 SQL을 호출자가 넣는 경로는 없다.
