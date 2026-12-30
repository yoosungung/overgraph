---
name: mapping-register
description: >-
  Validates Overgraph mapping JSON and registers table, view, node, and edge
  documents through HTTP /api/meta.
---

# Mapping register

초안은 `mapping-table-view`를 따른다. 이 스킬은 검증과 CRUD만 한다. MCP 서버·질의 MCP는 두지 않는다.

## Workflow

1. 문서 `kind`는 `table|view|node|edge`만 쓴다. `GET /api/meta?kind=`도 이 네 값만 허용한다.
2. 등록 순서는 `table → view → node|edge`다. 한 번에 문서 하나.
3. `POST /api/meta` 또는 `PUT /api/meta/{kind}/{name}`. 실패 시 응답 `{code,message}`를 보고 고친다. 메시지에 DSN을 넣지 않는다.
4. `GET /api/meta/{kind}/{name}`으로 round-trip을 확인한다.
5. SQLite 타깃 `table.schema`는 `"main"`이어야 한다.
