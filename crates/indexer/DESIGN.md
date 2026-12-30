# indexer (`overgraph-indexer`)

ETL 완료 직후 타깃 RDB에서 노드/엣지 view를 스트리밍으로 읽어 불변 CSC 세대를 빌드·게시하는 일회성 CLI 내부 설계. 컴포넌트 간 계약은 [ARCHITECTURE.md](../../ARCHITECTURE.md).

## 역할 및 의존성

- 내부 의존: `overgraph-mapping`, `overgraph-target`, `overgraph-index`.
- 상시 서버나 공개 리스너가 없다. 카탈로그 DB는 읽기 전용으로만 연다.
- 기본 K8s 실행은 서버와 같은 노드의 Job이다. 카탈로그·인덱스 PVC는 `ReadWriteOnce`로 서버 Pod와 같이 연다. `ReadWriteOncePod`는 같은 노드의 두 번째 Pod를 막으므로 쓰지 않는다. 첫 출하에서 관리 HTTP로 매핑을 받거나 서버 sidecar로 상시 두지 않는다.

## Commands

```bash
cargo test -p overgraph-indexer
cargo run -p overgraph-indexer -- --help
cargo run -p overgraph-indexer -- --catalog catalog.db --index-root ./index --target dw --target-sqlite dw.db
cargo run -p overgraph-indexer -- --catalog catalog.db --index-root ./index --target dart --target-postgres "$OVERGRAPH_DART_URL"
cargo run -p overgraph-indexer -- list-generations --index-root ./index --target dw
cargo run -p overgraph-indexer -- rollback --index-root ./index --target dw --generation <id>
OVERGRAPH_TEST_PG_URL=postgres://postgres:postgres@127.0.0.1:55432/postgres cargo test -p overgraph-indexer --test pg_build
OVERGRAPH_DART_URL=postgres://... cargo test -p overgraph-server --test dart_e2e
```

## 예정 모듈

| 파일 | 책임 |
|------|------|
| `src/cli.rs` | CLI 인자 파싱(`--help` exit 0, 인자 오류 exit 2). `list-generations`·`rollback` |
| `src/lock.rs` | `<index-root>/<target>/.build.lock` 배타 락 획득/해제 |
| `src/build.rs` | 6단계 빌드·검증·인코딩·게시 파이프라인 |
| `src/report.rs` | 빌드 요약(세대 id, 노드/엣지 수, 소요 시간, 실패 원인) 구조화 출력 |

## CLI 인터페이스

- `--config <path>`: 타깃 연결 설정 파일 경로(타깃 DSN은 설정 `url_env` 환경 변수로 주입).
- `--catalog <path>`: 임베디드 SQLite 카탈로그 DB 경로(RO 오픈).
- `--index-root <path>`: 인덱스 루트 디렉터리.
- `--target <id>`: 빌드할 타깃 id(멀티 타깃 중 1개 지정).
- `--target-sqlite <path>`: SQLite 타깃 파일. `--target-postgres`와 배타.
- `--target-postgres <url>`: Postgres 타깃 DSN. `--target-sqlite`와 배타.
- `--retain <N>`: 게시 후 최소 보존할 최근 세대 수(기본값 2; 활성 pin 중인 구세대는 별도 보존).
- `--timeout-ms <N>`: Postgres `statement_timeout`. 기본값 0은 제한 없음(대용량 dart view 빌드용).
- `--dry-run`: 검증과 카운트 집계만 수행하고 세대 게시·`current` 교체 생략.
- `-h` / `--help`: stdout 도움말 출력 후 exit 0.
- `list-generations --index-root <path> --target <id>`는 보존 세대와 `current`를 출력한다. `rollback --index-root <path> --target <id> --generation <id>`는 해당 세대가 있고 검증되면 `current`만 원자 교체한다. 없는 세대는 실패하고 `current`를 바꾸지 않는다.

## 빌드 파이프라인 (`build.rs`)

1. **락 획득**: `<index-root>/<target>/.build.lock` 배타 락을 잡아 동일 타깃의 동시 빌드를 차단한다.
2. **매핑 스냅샷**: `CatalogStore::open_read_only`로 열고 `export_target_bundle(target)`으로 해당 타깃의 매핑과 `mapping_hash`를 확보한다. 카탈로그 파일은 서버와 같은 호스트에 있어야 한다.
3. **노드 키 적재**: 한 `BuildScan` 연결에서 라벨별 키 컬럼을 `fetch`로 읽기 → `NULL` 거절 → canonical key 정렬 및 인접 중복 거절 → 임시 세대 디렉터리에 `keys/<label>` 기록. 엣지 끝점 조회는 기록한 `KeyTable`의 이진 탐색을 쓴다. Postgres는 빌드 시작 시 `REPEATABLE READ READ ONLY` 트랜잭션을 열고 노드·엣지 스캔이 끝날 때까지 유지한다.
4. **엣지 스트리밍 변환**: 관계별 `stream_view_columns`로 `(from_key, to_key, edge_key?)` 스트리밍 읽기 →
   - 양끝 `u32` ordinal 변환(미존재 시 `DanglingEndpoint` 실패).
   - `edge.key`가 있으면 `NULL`·중복 거절 및 `edges/<rel-type>.keys` 기록.
   - `(from_ord, to_ord, edge_ord)` 튜플을 정렬해 `<rel-type>.csc` 기록.
5. **원자 게시**: `.pin.lock`·`mapping.json`·`manifest`(파일 체크섬·`mapping_hash` 포함)를 기록·`fsync`하고 세대 디렉터리를 `fsync`한 뒤, `--dry-run`이 아니면 `atomic_swap_current` 실행. 중간 단계 실패 시 임시 세대 디렉터리를 정리하고 `current`는 그대로 둔다. 세대 id는 `YYYYMMDDTHHMMSSZ`와 짧은 고유 접미사다.
6. **GC 및 리포트**: `current`와 최근 `--retain`개 세대를 보존하고, 삭제 후보 중 `.pin.lock` 비블로킹 배타 락 획득에 실패한(활성 pin 중인) 세대는 건너뛴 뒤 나머지를 삭제하고 빌드 리포트를 출력한다.
