# overgraph

RDB(DW/마트)를 원본으로 두고, 매핑된 테이블을 그래프로 읽어 Cypher로 질의하는 엔진입니다.

물리 스키마는 `table → view → ontology`로 연결합니다. 멀티홉은 타깃 DB 밖의 희소 압축 인덱스로 수행하고, 속성만 타깃에서 읽습니다. 인덱스는 ETL 이후 빌드합니다. 질의는 Bolt로 받습니다.

계약은 [ARCHITECTURE.md](ARCHITECTURE.md), 계획은 [ROADMAP.md](ROADMAP.md), 실행 방법은 각 crate `DESIGN.md`의 `## Commands`를 보세요. 출하 목표는 HydraDB 그래프 엔진에 준하는 운영 수준이며, 원본은 계속 타깃 RDB입니다.

## Quickstart

```bash
cargo test --workspace
cargo run -p overgraph-indexer -- --catalog catalog.db --index-root ./index --target dw --target-sqlite dw.db
OVERGRAPH_DW_URL=dw.db cargo run -p overgraph-server -- --config crates/server/examples/config.example.toml
```

Bolt는 `127.0.0.1:7687`, HTTP 관리는 `127.0.0.1:8080`(`/api/meta`, `/api/databases`), HTTP 질의는 `127.0.0.1:8081`(`POST /v1/graphs/{target}/query`)입니다. 타깃 DSN은 설정 파일의 `url_env` 환경 변수로만 넣습니다.

loom dart E2E는 `OVERGRAPH_DART_URL`을 넣고 `cargo test -p overgraph-server --test dart_e2e`로 실행합니다. 매핑은 `crates/server/examples/dart/mapping.json`입니다.

컨테이너와 단일 레플리카 Kubernetes는 [deploy/SETUP.md](deploy/SETUP.md)를 보세요.
