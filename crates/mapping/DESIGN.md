# mapping (`overgraph-mapping`)

매핑 문서(`table` · `view` · `node` · `edge`)의 JSON Schema 정본, 예시, 연결 검증기, 임베디드 SQLite 카탈로그 저장소 내부 설계. 컴포넌트 간 계약은 [ARCHITECTURE.md](../../ARCHITECTURE.md).

## 역할 및 의존성

- Cargo workspace 최하위 크레이트(내부 크레이트 의존 없음).
- `sqlx`(SQLite)로 카탈로그 DB를 관리한다. 기동 시 `PRAGMA foreign_keys = ON`, `PRAGMA journal_mode = WAL`을 적용한다.

## Commands

```bash
cargo test -p overgraph-mapping
```

## 예정 구조

| 경로 | 책임 |
|------|------|
| `schema/document.schema.json` | 등록 JSON Schema(Draft 2020-12) 정본. `$defs/name`, `$defs/physical_ident` 이원화 |
| `examples/{tables,views,nodes,edges}/` | identity view · `many_to_one` 보강 · 멀티엣지(`sales_history` + `key`) 예시 JSON |
| `sql/catalog.sql` | 멱등(`IF NOT EXISTS`) 타입별 정규화 `meta_*` DDL |
| `src/model.rs` | `TableDoc`, `ViewDoc`, `NodeDoc`, `EdgeDoc`, `MappingDoc`, `TargetBundle` 타입 |
| `src/schema.rs` | `document.schema.json` 단일 문서 검증. 실패 메시지는 JSON Pointer + 키워드 이유 |
| `src/links.rs` | 전체 문서 집합 참조·그레인·정적 필터 검증 |
| `src/typed.rs` | JSON ↔ 타입별 `meta_*` 행 분해/재조립(`id`는 내부 전용, JSON 비노출) |
| `src/store.rs` | `CatalogStore` (rw / ro 오픈, 단일 쓰기 트랜잭션 CRUD, 타깃 번들 내보내기) |

## 정규화 SQLite 카탈로그 스키마 (`sql/catalog.sql`)

모든 테이블은 `STRICT`이며 `IF NOT EXISTS`로 멱등 생성한다. 교환 JSON에는 대리키 `id`가 없다. 현재 스키마 버전 관리는 없다. M11에서 `PRAGMA user_version`으로 올리고, 운영 백업은 서버를 멈추지 않는 `VACUUM INTO` 또는 동등한 온라인 복사로 런북에 적는다. 카탈로그 파일은 서버 프로세스와 같은 호스트의 로컬 디스크에 둔다.

- **`meta_tables`**: `name` PK, `description`, `target`, `db`, `schema`, `table_name`, `pk_json`, `fk_json`, `scope_filter`, `default_filter`
  - **`meta_table_columns`**: `table_name` FK(`ON DELETE CASCADE`), `name`, `type`, `nullable` — PK `(table_name, name)`
- **`meta_views`**: `id` INTEGER PRIMARY KEY AUTOINCREMENT, `name` UNIQUE, `description`, `target`, `combine` CHECK(`'join'`, `'union'`)
  - **`meta_view_sources`**: `view_id` FK(`ON DELETE CASCADE`), `pos`, `kind`, `table_name` FK(`meta_tables.name`), `alias` — PK `(view_id, pos)`
  - **`meta_view_joins`**: `view_id` FK(`ON DELETE CASCADE`), `pos`, `left_source`, `right_source`, `join_type`, `relationship` NOT NULL CHECK(`'many_to_one'`, `'one_to_one'`, `'one_to_many'`), `on_conditions_json` — PK `(view_id, pos)`
  - **`meta_view_columns`**: `view_id` FK(`ON DELETE CASCADE`), `name`, `mappings_json` — PK `(view_id, name)`
- **`meta_nodes`**: `id` INTEGER PRIMARY KEY AUTOINCREMENT, `name` UNIQUE, `target`, `view_id` FK(`meta_views.id`), `description`, `key_json`, `properties_json`
- **`meta_edges`**: `id` INTEGER PRIMARY KEY AUTOINCREMENT, `name` UNIQUE, `target`, `view_id` FK(`meta_views.id`), `from_node_id` FK(`meta_nodes.id`), `to_node_id` FK(`meta_nodes.id`), `description`, `from_key_json`, `to_key_json`, `key_json`, `properties_json`

`PUT /api/meta/{kind}/{name}` 처리:
- `view` · `node` · `edge`는 부모 대리키 `id`를 유지한 채 `UNIQUE name`(rename)과 자식 행을 교체한다.
- `table`은 `name`이 PK이므로 path `name`과 body `name`이 같아야 한다.

## 검증 파이프라인 (`schema.rs` + `links.rs`)

1. **스키마 검증**: 단일 문서 JSON을 `document.schema.json`으로 검증.
2. **전체 연결 검증** (반영 후 전체 문서 집합 기준):
   - `(kind, name)` 중복 금지.
   - `table.fk.references.table` 존재 및 동일 `target` 확인.
   - SQLite 타깃 `table.schema == "main"`은 **현재 컴파일**(`qualify_table`)에서 강제한다. 연결 검증에서 거절하는 일은 M9에서 맞춘다.
   - `view.sources`의 `table` 존재, `alias` 중복 금지, 모든 leaf table의 `target == view.target`.
   - `combine == "join"`: `sources` 2개 이상이면 `joins` ≥ 1, 각 join `relationship` 필수, BFS로 조인 그래프가 단일 연결 컴포넌트인지 확인(`CROSS JOIN` 유발 조인 거절).
   - `combine == "union"`: `sources` 2개 이상, 각 `view.columns[]`가 모든 `source` alias를 매핑.
   - `node`: `view` 존재·동일 `target`, 해당 `view`에 `one_to_many` join 금지, `key`/`properties`가 `view.columns`에 존재.
   - `edge`: `name` 타깃 내 전역 유일(카탈로그 `UNIQUE` 포함), `view`·`from`·`to` 존재·동일 `target`, `from_key`/`to_key` 길이가 각 node `key`와 일치하고 `view.columns`에 존재, `properties`가 비어 있지 않으면 `edge.key` 필수(`edge.key`/`properties`도 `view.columns`에 존재).
   - 정적 필터(`table.scope_filter`, `table.default_filter`): `sqlparser`로 파싱해 단일 boolean 식인지와 식별자가 해당 `table.columns`에 있는지 검사.

## 트랜잭션 및 스냅샷

- 쓰기(`create` / `replace` / `delete`)는 단일 SQLite 트랜잭션 안에서 대상 변경 → 전체 연결 검증 수행. 실패 시 롤백해 저장소를 바꾸지 않는다.
- `CatalogStore::open_read_only(path)`는 인덱서용 읽기 전용 핸들이다(`SqliteConnectOptions::read_only(true)` + `PRAGMA query_only = ON`).
- `export_target_bundle(target) -> TargetBundle`은 해당 `target`의 `table`·`view`·`node`·`edge`를 이름 순으로 결정적 직렬화해 `mapping.json` 바이트와 SHA-256 `mapping_hash`를 만든다.
