# overgraph

RDB(DW/마트)를 원본으로 두고, 매핑된 테이블을 그래프로 읽어 Cypher로 질의하는 엔진입니다.

물리 스키마는 `table → view → ontology`로 연결합니다. 멀티홉은 타깃 DB 밖의 희소 압축 인덱스로 수행하고, 속성만 타깃에서 읽습니다. 인덱스는 ETL 이후 빌드합니다. 질의는 Bolt로 받습니다.

계약은 [ARCHITECTURE.md](ARCHITECTURE.md), 계획은 [ROADMAP.md](ROADMAP.md)를 보세요. 아직 기획 단계라 실행 바이너리는 없습니다.
