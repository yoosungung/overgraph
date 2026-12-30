---
name: mapping-table-view
description: >-
  Explores a target warehouse over HTTP /api/databases and drafts Overgraph
  table and view registration JSON. Use when mapping physical tables to
  table/view documents.
---

# Mapping table · view

코딩 에이전트 전용. MCP 서버는 쓰지 않는다. 물리 카탈로그는 `GET /api/databases` · `GET /api/databases/{id}/tables?schema=` · describe · column sample이다. DSN·비밀번호는 채팅에 받지 않는다.

## Workflow

1. `GET /api/databases`로 타깃 id와 engine을 확인한다.
2. `GET /api/databases/{id}/tables?schema=`로 물리 테이블·뷰를 본다. Postgres는 `schema`와 `name`이 분리되어 있다.
3. describe로 컬럼·타입을 보고, 필요하면 `GET /api/databases/{id}/tables/{table}/columns/{column}/sample?schema=&limit=`로 NULL이 아닌 샘플을 본다.
4. `table` JSON을 쓴다. SQLite 타깃 `schema`는 `"main"`이다. PK/FK는 타깃이 노출한 제약만 넣고 컬럼명으로 추론하지 않는다.
5. `view` JSON을 쓴다. 단일 테이블도 identity view를 둔다. join이면 `relationship`이 필수다.
6. 사용자가 요청하기 전에는 `/api/meta`로 등록하지 않는다. 등록은 `mapping-register`를 따른다.
