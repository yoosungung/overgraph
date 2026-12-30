# index (`overgraph-index`)

불변 CSC 세대 파일 포맷, 양방향 키 사전, `OnceLock` 역방향 전치, 로컬 FS 원자 게시 및 세대 로더/GC 내부 설계. 컴포넌트 간 계약은 [ARCHITECTURE.md](../../ARCHITECTURE.md).

## 역할 및 의존성

- 내부 의존: `overgraph-mapping`, `overgraph-target`.
- HydraDB 코드·매직 문자열을 복사하지 않고 Overgraph 고유 바이너리 포맷을 정의한다.

## Commands

```bash
cargo test -p overgraph-index
```

## 예정 모듈

| 파일 | 책임 |
|------|------|
| `src/layout.rs` | `<index-root>/<target>/generations/<generation-id>/` 및 `current`, `.build.lock` 경로 계산 |
| `src/key_codec.rs` | 복합 키 canonical 직렬화(타입 태그 + 길이 접두사) 및 역직렬화 |
| `src/key_table.rs` | `keys/<label>` 양방향 조회(`key → u32`, `u32 → key`) 및 `edges/<rel-type>.keys` |
| `src/csc.rs` | `CompactCsr`, `EdgeIndex`(디스크 정방향 + `OnceLock` 역방향 전치), 인코더/디코더 |
| `src/manifest.rs` | `manifest` JSON 직렬화, SHA-256 체크섬, `mapping.json` 검증 |
| `src/publish.rs` | 파일 `fsync` → `current.tmp.<pid>` → `rename` → 디렉터리 `fsync`, 최근 N세대 및 활성 pin 제외 GC |
| `src/loader.rs` | `pin_generation`이 세대 파일을 읽고 체크섬을 검증한다 |
| `src/store.rs` | `GenerationStore`: 타깃별 `Arc<PinnedGeneration>` 캐시, `.pin.lock` 공유 락 보유, `current` 변경 감지 |

## 디렉터리 레이아웃 (`layout.rs`)

```text
<index-root>/
  <target>/
    .build.lock
    current
    generations/
      <generation-id>/
        .pin.lock
        manifest
        mapping.json
        keys/<label>
        edges/<rel-type>.keys
        <rel-type>.csc
```

## 바이너리 포맷

모든 정수는 little-endian이다. 파일 끝(또는 헤더)에 CRC32/SHA-256 체크섬을 두어 로드 시 손상을 탐지한다.

- **`key_codec.rs` (CanonicalKey)**:
  - 키 컴포넌트마다 `[type_tag: u8][payload]`를 이어 붙인다(`Int`, `String` with u32 len, `Decimal`, `Date`, `Timestamp`, `Timestamptz`, `Uuid`, `Bool`). `Null`은 인코딩 단계에서 거절한다.
- **`keys/<label>` (매직 `OGKEY001`)**:
  - 헤더: `magic(8)`, `version(u32)`, `count(u32)`, `data_len(u64)`.
  - 본문: 정렬된 canonical key 바이트 오프셋 `offsets: [u64; count + 1]`, 평탄 `data: [u8; data_len]`.
  - `ordinal → key`는 `O(1)` 슬라이스, `key → ordinal`은 정렬된 배열 이진 탐색 `O(log N)`.
- **`edges/<rel-type>.keys` (매직 `OGEKY001`)**:
  - `edge.key`가 있는 관계만 생성한다. `offsets: [u64; n_edges + 1]` + 평탄 `data`로 `edge_ordinal → canonical edge key`를 `O(1)` 조회한다.
- **`<rel-type>.csc` (매직 `OGCSC001`)**:
  - 직사각행렬(`n_from × n_to`). 헤더: `magic(8)`, `version(u32)`, `n_from(u32)`, `n_to(u32)`, `n_edges(u64)`.
  - 본문: `pointers: [u64; n_from + 1]`, `dst_ordinals: [u32; n_edges]`, `edge_ordinals: [u64; n_edges]`.
  - 같은 `from_ord` 안에서는 `(dst_ord, edge_ord)` 오름차순으로 정렬한다.

## `EdgeIndex`와 `OnceLock` 역방향 전치 (`csc.rs`)

- 디스크에서 읽은 `forward: CompactCsr`는 `from_ord → (dst_ord, edge_ord)`를 제공한다.
- `reverse: OnceLock<CompactCsr>`는 첫 역방향 탐색 시 2-pass 계수 정렬로 전치(`to_ord → (from_ord, edge_ord)`)해 메모리에 고정한다.

## `manifest` · 게시 · 수명 관리

- `manifest` 필수 필드: `format_version`, `generation_id`, `target`, `built_at`, `mapping_hash`, `node_counts`, `edge_counts`, `file_checksums`.
- 로드 시 `manifest.mapping_hash == sha256(mapping.json)`과 파일별 체크섬·배열 경계를 검증하고, 실패하면 `IndexError::Corrupt`를 반환한다.
- `publish.rs`: 게시 시 세대 디렉터리에 `.pin.lock` 파일을 함께 생성한다. `keys/*`·`.csc`·`edges/*.keys`는 기록 시 파일 `sync_all`을 한다. `mapping.json`과 `manifest`, 세대 디렉터리를 `fsync`한 뒤 `current.tmp.<pid>` 쓰기·`fsync` → `rename` → `<target>/` 디렉터리 `fsync`.
- `GenerationStore`(M8.5): 타깃별 최신 `Arc<PinnedGeneration>`을 캐시해 진행 중 질의는 기존 세대를 끝까지 본다. `GenerationStore::pin`은 `PinnedGeneration` 안에 `.pin.lock`의 공유 어드바이저리 락(`flock(LOCK_SH)`)을 보유해 `Arc<PinnedGeneration>`이 drop될 때(또는 프로세스 종료 시 커널이) 자동 해제되도록 한다. 캐시 hit에서는 파일 체크섬을 다시 계산하지 않는다. 로드 시 검증은 캐시 miss 때만 한다.
- 역방향 `OnceLock` 전치는 기본이 첫 역방향 탐색이다. M8.5 설정으로 로드 시 eager 전치를 켤 수 있다.
- `PinnedGeneration::memory_bytes`는 로드된 키 테이블·CSC·매핑의 대략 메모리다. `/metrics` `index_memory_bytes`가 이 값을 쓴다.
- GC(`publish.rs`): `current`와 최근 `retain`개 세대를 보존하고, 그 밖의 삭제 후보에 대해 `.pin.lock` 비블로킹 배타 락(`flock(LOCK_EX | LOCK_NB)`)을 시도해 `WouldBlock`(다른 프로세스가 pin 중)이면 삭제를 건너뛴다.
