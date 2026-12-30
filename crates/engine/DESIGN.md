# engine (`overgraph-engine`)

Bolt 비종속 읽기 Cypher 실행 라이브러리 내부 설계. 컴포넌트 간 계약은 [ARCHITECTURE.md](../../ARCHITECTURE.md).

## 역할 및 의존성

- 내부 의존: `overgraph-mapping`, `overgraph-target`, `overgraph-index`.
- 네트워크/Bolt 프로토콜 의존성이 없다. M4–M5 단계에서 라이브러리 테스트로 먼저 검증한다.

## Commands

```bash
cargo test -p overgraph-engine
cargo test -p overgraph-engine --test m7
cargo test -p overgraph-engine --test m8
cargo test -p overgraph-engine --test m85
cargo test -p overgraph-engine --test m10
cargo test -p overgraph-engine --test m12
cargo test -p overgraph-engine --test cypher_suite
```

## 예정 모듈

| 파일 | 책임 |
|------|------|
| `src/parser/lexer.rs` | 읽기 Cypher 토큰화(키워드, 식별자, 숫자/문자열/불리언 리터럴, `$param`, 연산자) |
| `src/parser/ast.rs` | 읽기 전용 AST(`Match`, `Where`, `Return`, `OrderBy`, `Skip`, `Limit`) |
| `src/parser/parse.rs` | 수작업 재귀 하강 파서. 쓰기 절·미지원 구문은 파스 단계에서 거절 |
| `src/binder.rs` | 고정 세대 `mapping.json` 기준 라벨·관계·속성·파라미터 바인딩 및 정적 검증 |
| `src/planner.rs` | 시작점 선택, 단일 변수 AND 푸시다운/잔여 필터 분리, 수화 생략 판정 |
| `src/traverse.rs` | 1-hop 정/역방향 탐색(멀티엣지 `edge_ordinal` 유지) 및 bounded `*min..max` reachability BFS |
| `src/hydrate.rs` | `target` 청킹 수화 호출, `max_hydrate_keys` 상한, 누락 행 drop + 경고 |
| `src/eval.rs` | Cypher 3-valued NULL 논리 평가, 집계(`count`/`sum`/`avg`/`collect`)와 비집계 항목 암시적 그룹핑, `DISTINCT`, 정렬, 페이징 |
| `src/limits.rs` | `max_rows`, `max_frontier`, `max_hydrate_keys`, `max_edges`, `max_intermediate_rows`, `timeout` 예산 타입 |
| `src/lib.rs` | 공개 `Engine::execute` / `execute_with_cancel` 엔트리 및 `QueryOutput` |
| `src/cancel.rs` | 질의 취소 플래그. CPU 루프가 보고 yield한다 |

## 파서 범위 (`parser/`)

- 지원 문법:
  - `MATCH`: 노드 단독 패턴, 방향성 단일/체인 패턴(`->`, `<-`), 라벨·변수·노드/관계 인라인 속성 맵, 상한 필수 가변 길이(`*min..max`, `*..max`, `*k`, `*0..max`).
  - `OPTIONAL MATCH`: 앞선 `MATCH` 행을 유지하고 실패한 패턴 변수는 null.
  - `UNWIND $list AS alias`: 리스트·맵 파라미터를 행으로 펼친 뒤 `alias.field`로 바인드.
  - `WITH`: `<var>.<prop>` 또는 이전 WITH 별칭 프로젝션, 선택 `WHERE`. `WHERE`는 WITH가 만든 별칭(`id = 1`)을 참조할 수 있다.
  - `WHERE`: `AND`/`OR`/`NOT`, 비교(`=`, `<>`, `<`, `>`, `<=`, `>=`), `STARTS WITH`, `ENDS WITH`, `CONTAINS`, `IN`, `IS [NOT] NULL`.
  - `RETURN`: `<var>.<prop>` 프로젝션, WITH 이후 별칭, `DISTINCT`, 집계(`count(*)`, `count`, `count(DISTINCT)`, `sum`, `avg`, `min`, `max`, `collect`). 비집계 항목과 집계를 같이 쓰면 비집계 항목이 암시적 그룹 키다.
  - `UNION` / `UNION ALL`: 읽기 팔만. 팔 열 이름이 같아야 하고, `UNION`과 `UNION ALL` 혼합은 거절한다. `UNION`은 중복 행을 제거한다.
  - `ORDER BY` (`ASC`/`DESC`), `SKIP`, `LIMIT`, 스칼라·리스트·맵 파라미터 `$name`.
- 즉시 거절: `CREATE`/`MERGE`/`SET`/`DELETE`/`REMOVE`, `RETURN *`, 상한 없는 `*`/`*1..`, 무방향 패턴, 다중 관계 타입, `RETURN n`(노드/관계 객체 반환), 다중 문장, `CALL`, `WITH *`. 쓰기 거절은 파서만 한다. `created_at`·`is_deleted` 같은 식별자는 거절하지 않는다.
- `Cell`은 Decimal·Date·Timestamp·Timestamptz·Uuid·List를 보존한다. `collect()`는 리스트다.
- 푸시다운·수화 값은 매핑 `table.columns[].type`으로 coerce한다. `bolt_to_target`는 문자열 내용을 보고 타입을 추측하지 않는다.
- `WITH DISTINCT`·결과 `DISTINCT`·암시적 그룹·`UNION` 중복 제거는 값 동등과 해시로 처리한다.
- 스키마 인트로스펙트 함수(`labels`/`properties`/`type`)는 넣지 않는다. 발견은 매핑 카탈로그다.
- `*min..max`는 계속 reachability. trail 다중도로 바꾸지 않는다.

## 이후 (M8.5 완료 · M10 잔여)

- `Engine`은 `GenerationStore`를 들고 `current`가 같으면 캐시된 `Arc<PinnedGeneration>`을 재사용한다.
- 탐색이 끝난 뒤 라벨·관계별 고유 키를 모아 `hydrate_by_keys`로 수화한다. 키만 반환하고 잔여 필터가 없으면 수화를 생략한다.
- 타깃에 없는 키의 결과 행은 제외하고 경고·`missing_hydrate_rows` 카운터를 남긴다.
- 스캔 엣지·중간 행 예산. 초과 시 실패.
- 실행 중 취소 플래그. timeout이 탐색·평가 루프를 끊는다. CPU 구간은 `spawn_blocking` 또는 주기적 yield로 tokio 워커를 비운다. `boltr 0.3.1`에서는 같은 연결의 실행 중 `RESET`·연결 종료가 엔진에 도달하지 않는다. 취소·yield는 M10.

## 바인딩 · 플래닝 · 실행

1. **세대 고정**: 질의 시작 시 `GenerationStore::pin(target)`으로 `Arc<PinnedGeneration>`을 확보한다. `current`가 바뀌기 전에는 파일 체크섬을 다시 계산하지 않는다. 이후 바인딩과 수화는 모두 이 세대의 `mapping.json`만 본다.
2. **바인딩(`binder.rs`)**:
   - 라벨 생략 노드는 연결된 엣지 정의의 `from`/`to` 라벨에서 추론한다.
   - `node.key` 컬럼은 `properties`에 중복 기재되지 않아도 속성으로 조회·반환할 수 있다.
   - 푸시다운·수화 파라미터는 view 컬럼이 가리키는 `table.columns[].type`으로 coerce한다. `uuid`/`numeric` 비교에 Bolt String을 그대로 묶지 않는다.
   - `from != to` 엣지의 `max_hops > 1` 가변 길이는 바인딩 단계에서 거절한다.
3. **플래닝(`planner.rs`)**:
   - 인라인 키 또는 단일 변수 `AND` 조건이 있는 노드를 시작점으로 선택한다(도착점 시작이면 `EdgeIndex::reverse` `OnceLock` 전치 사용).
   - 1-hop에서 시작과 끝이 모두 키·푸시다운 조건으로 고정되면 expand-into로 이웃을 존재 검사한다. 끝점 후보에 없는 이웃은 수화하지 않는다.
   - 단일 변수 `AND` conjunct만 타깃 `select_start_keys`로 푸시다운하고, `OR`/`NOT`/변수 간 비교는 수화 후 잔여 필터로 둔다.
   - 키 컬럼만 반환하고 잔여 필터·수화 대상 엣지 속성이 없으면 타깃 수화를 생략한다.
   - `ORDER BY`가 있으면 CSC 단계에서 조기 절단하지 않고 수화·필터 후 정렬한다.
4. **탐색(`traverse.rs`)**:
   - 1-hop(M4)과 고정 길이 방향성 체인 `MATCH`(M5)는 단계별 `dst_ord`와 `edge_ord` 쌍을 그대로 유지해 멀티엣지 카디널리티와 속성 매칭을 보존한다.
   - bounded `*min..max`(M5)는 reachability BFS로 도달 가능 고유 정점 집합을 계산한다:
     - `hop < min` 구간에서는 전역 `visited`로 가지치기하지 않고 **매 홉 초기화되는 `next_seen` 비트맵**으로만 현재 홉 중복을 제거한다(최단거리 `visited`로 막으면 `min` 미만에서 먼저 도달한 정점의 `min` 이상 경로가 누락된다).
     - `hop >= min` 구간부터는 도달 정점을 `result_seen`에 합친다. `result_seen`은 결과 중복 제거에만 쓰고, `hop < max`인 정점은 계속 확장한다.
     - `*0..max`는 `hop = 0`에서 시작 정점을 `result_seen`에 포함하고 동일 규칙으로 확장한다.
     - 확장 도중 frontier 크기가 `max_frontier`를 넘으면 실패로 종료한다.
5. **수화·평가(`hydrate.rs`, `eval.rs`)**:
   - 수화할 고유 키 수가 `max_hydrate_keys`를 넘으면 거절한다.
   - ETL 도중 구세대 키가 타깃에서 사라진 경우 해당 결과 행을 제외하고 경고 로그/카운터를 남긴다.
   - 필터 평가에는 Cypher 3-valued logic(`True`/`False`/`Unknown`)을 적용한다(`NOT Unknown == Unknown`).
6. **취소·yield (M10)**:
   - `Engine::execute_with_cancel`은 질의별 취소 플래그를 task-local로 둔다. timeout은 플래그를 세운다.
   - 탐색·예산 루프는 플래그를 확인하고 주기적으로 `yield_now`한다. 취소되면 부분 행을 성공으로 돌려주지 않는다.
