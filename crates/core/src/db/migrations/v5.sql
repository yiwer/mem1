-- v5: 概念实体与关系抽取。entities 按 name 去重（同 tags）；doc_entities/entity_relations 带 status 建议→确认。
CREATE TABLE entities (
  id          INTEGER PRIMARY KEY,
  name        TEXT NOT NULL UNIQUE,
  entity_type TEXT,
  created_at  INTEGER NOT NULL
);
CREATE TABLE doc_entities (
  doc_id     INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
  entity_id  INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
  origin     TEXT NOT NULL CHECK (origin IN ('user','ai')),
  status     TEXT NOT NULL CHECK (status IN ('confirmed','suggested','rejected')),
  run_id     INTEGER REFERENCES dream_runs(id),
  created_at INTEGER NOT NULL,
  PRIMARY KEY (doc_id, entity_id, origin)
);
CREATE TABLE entity_relations (
  id            INTEGER PRIMARY KEY,
  src_entity_id INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
  dst_entity_id INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
  relation      TEXT NOT NULL,
  origin        TEXT NOT NULL CHECK (origin IN ('user','ai')),
  status        TEXT NOT NULL CHECK (status IN ('confirmed','suggested','rejected')),
  doc_id        INTEGER REFERENCES documents(id) ON DELETE CASCADE,
  run_id        INTEGER REFERENCES dream_runs(id),
  created_at    INTEGER NOT NULL,
  UNIQUE (src_entity_id, dst_entity_id, relation, origin)
);
