-- Overgraph mapping catalog. Typed meta_* tables. JSON exchange has no surrogate id.

CREATE TABLE IF NOT EXISTS meta_tables (
  name TEXT PRIMARY KEY,
  description TEXT,
  target TEXT NOT NULL,
  db TEXT NOT NULL,
  schema TEXT NOT NULL,
  table_name TEXT NOT NULL,
  pk_json TEXT NOT NULL,
  fk_json TEXT NOT NULL,
  scope_filter TEXT,
  default_filter TEXT
) STRICT;

CREATE TABLE IF NOT EXISTS meta_table_columns (
  table_name TEXT NOT NULL REFERENCES meta_tables(name) ON DELETE CASCADE,
  name TEXT NOT NULL,
  type TEXT NOT NULL,
  nullable INTEGER NOT NULL,
  PRIMARY KEY (table_name, name)
) STRICT;

CREATE TABLE IF NOT EXISTS meta_views (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  name TEXT NOT NULL UNIQUE,
  description TEXT,
  target TEXT NOT NULL,
  combine TEXT NOT NULL CHECK (combine IN ('join', 'union'))
) STRICT;

CREATE TABLE IF NOT EXISTS meta_view_sources (
  view_id INTEGER NOT NULL REFERENCES meta_views(id) ON DELETE CASCADE,
  pos INTEGER NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('table')),
  table_name TEXT NOT NULL REFERENCES meta_tables(name),
  alias TEXT,
  PRIMARY KEY (view_id, pos)
) STRICT;

CREATE TABLE IF NOT EXISTS meta_view_joins (
  view_id INTEGER NOT NULL REFERENCES meta_views(id) ON DELETE CASCADE,
  pos INTEGER NOT NULL,
  left_source TEXT NOT NULL,
  right_source TEXT NOT NULL,
  join_type TEXT NOT NULL CHECK (join_type IN ('inner', 'left', 'right', 'full')),
  relationship TEXT NOT NULL CHECK (relationship IN ('many_to_one', 'one_to_one', 'one_to_many')),
  on_conditions_json TEXT NOT NULL,
  PRIMARY KEY (view_id, pos)
) STRICT;

CREATE TABLE IF NOT EXISTS meta_view_columns (
  view_id INTEGER NOT NULL REFERENCES meta_views(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  mappings_json TEXT NOT NULL,
  PRIMARY KEY (view_id, name)
) STRICT;

CREATE TABLE IF NOT EXISTS meta_nodes (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  name TEXT NOT NULL UNIQUE,
  target TEXT NOT NULL,
  view_id INTEGER NOT NULL REFERENCES meta_views(id),
  description TEXT,
  key_json TEXT NOT NULL,
  properties_json TEXT NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS meta_edges (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  name TEXT NOT NULL UNIQUE,
  target TEXT NOT NULL,
  view_id INTEGER NOT NULL REFERENCES meta_views(id),
  from_node_id INTEGER NOT NULL REFERENCES meta_nodes(id),
  to_node_id INTEGER NOT NULL REFERENCES meta_nodes(id),
  description TEXT,
  from_key_json TEXT NOT NULL,
  to_key_json TEXT NOT NULL,
  key_json TEXT,
  properties_json TEXT NOT NULL
) STRICT;
