# ROADMAP.md

수행 계획·순서·미결정 항목. 일정(일/주) 추정은 두지 않는다 — 마일스톤과 의존성으로만 나눈다. 계약 본문은 [ARCHITECTURE.md](ARCHITECTURE.md).

## 목표

타깃 RDB를 원본으로 두고, `table → view → ontology` 매핑 위에서 읽기 Cypher를 실행한다. 멀티홉은 타깃 밖 CSC 세대로 가속하고, 속성 수화만 타깃 SELECT로 한다. 인덱스 빌드는 ETL 도구가 담당한다.

## 재료

| 출처 | 가져올 설계 | 가져오지 않을 것 |
|------|-------------|------------------|
| `references/` HydraDB | 읽기 Cypher 부분집합, CSC 평탄 배열, 불변 세대 후 `current` 게시, compact CSC 탐색, 인덱스는 가속기 | SlateDB 원본, WAL overlay, 객체 저장소 리스, graph-node 쓰기, 분산 배치 |
| `references/crates/pg-graph-*` | 정점·엣지 스냅샷과 CSR 빌드 검사(중복 키, 끊긴 끝점) | 질의 시점 임시 CSR만으로 멀티홉을 끝내는 구조 |
| `references/crates/pg-hydradb` | (대조) 기존 테이블 등록 | `hydradb.*` 복사 테이블, 트리거, Cypher 없는 SQL 함수 표면 |
| sql-mcp | `table`/`view` JSON, identity view, `name`/`physical_ident`, 타깃 SELECT only, 저장 시 연결 검증, 질의 시 식별자 검사 | cube · metric · segment, 시맨틱 SQL 컴파일, libSQL 카탈로그를 그래프 원본으로 쓰는 일 |

`references/` HydraDB는 ELv2다. **코드 재사용 없음. 설계 참고만.**

## 완료

- 제품 방향: RDB 매핑 원본, Cypher, 타깃 밖 CSC, ETL 빌드, 낮 시간 고정, 세대 정보는 RDB 밖.
- 매핑 방향: sql-mcp와 같이 view를 두고 ontology를 view에 연결. cube를 온톨로지로 쓰지 않음.
- D1: HydraDB 코드 재사용 없음. 참고만. 구현은 재작성.
- D2: 공개 질의 표면은 Bolt.
- D3: 구현 언어는 Rust.
- D4: 타깃 클라이언트는 sqlx. SQLite(test) → Postgres(DW).

## 남은 일

### M0 — 문서·계약

- [x] [ARCHITECTURE.md](ARCHITECTURE.md) 계약·매핑·세대·질의 형태
- [x] 이 ROADMAP
- [x] D1–D4 결정 (재사용 없음 · Bolt · Rust · sqlx SQLite→Postgres)

### M1 — 매핑 카탈로그

성공: 잘못된 그레인·끊긴 연결·target 불일치 JSON이 검증에서 실패하고, 예시는 통과한다.

- [ ] `mapping/schema` JSON Schema (`table`, `view`, `node`, `edge`)
- [ ] identity view · `many_to_one` 속성 보강 · 엣지 view 예시
- [ ] 노드 view의 `one_to_many` 거절, 엣지 양끝 키 누락 거절 테스트
- [ ] 연결 검증( view → table, node/edge → view, edge 끝 → node key )

### M2 — 타깃 읽기

성공: 매핑된 view가 물리 SELECT로 펼쳐지고, 타깃에는 SELECT만 나간다. 클라이언트는 sqlx. 테스트는 SQLite, 이후 Postgres.

- [ ] sqlx SQLite 타깃 읽기
- [ ] view → SELECT 컴파일(identity, join, union)
- [ ] 노드 키·엣지 양끝 키 읽기
- [ ] 쓰기 SQL·자유 물리 SQL 입력 거절
- [ ] 같은 경로를 sqlx Postgres로 연결

### M3 — CSC 세대 빌드

성공: 예시 그래프에서 세대 디렉터리와 `current`가 생기고, 끊긴 끝점이 있으면 `current`가 그대로다.

- [ ] 키 → dense ordinal
- [ ] 관계 타입별 CSC 인코딩
- [ ] 세대 기록 후 `current` 교체. 실패 시 이전 세대 유지
- [ ] ETL에서 호출할 빌드 명령(코드가 생기면 `indexer/DESIGN.md` `## Commands`)

### M4 — 1-hop 읽기 Cypher

성공: `MATCH` 1-hop + `WHERE`/`RETURN`이 인덱스 ordinal과 타깃 수화로 기대 행을 반환한다. 쓰기 Cypher는 거절한다.

- [ ] 읽기 파서·ontology 바인딩
- [ ] 고정 세대 pin, 1-hop CSC, 키 수화
- [ ] 엔진 라이브러리 테스트(Bolt는 M6)

### M5 — bounded 멀티홉

성공: `*1..n`이 compact CSC 탐색 결과와 같고, 상한 없는 `*`는 거절한다.

- [ ] 가변 길이 상한 필수
- [ ] compact CSC expand. GraphBLAS(C)는 이후로 미룸
- [ ] 시작 정점 속성 조건 → view SELECT → ordinal

### M6 — Bolt 표면과 DW 고정

성공: Neo4j 드라이버가 Bolt로 읽기 Cypher를 보내고, 게시한 세대로 답이 온다. 빌드 실패 시 이전 세대로 답한다.

- [ ] Bolt 리스너. HydraDB bolt 코드는 쓰지 않음
- [ ] 단일 문장 읽기 Cypher · 쓰기 절 거절
- [ ] 행 상한·타임아웃
- [ ] Postgres 타깃 Bolt 스모크

## 미결정

없음. D1–D4는 완료에 기록했다.
