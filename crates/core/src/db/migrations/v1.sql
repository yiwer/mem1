CREATE TABLE meta (
  key   TEXT PRIMARY KEY,
  value TEXT NOT NULL
);

CREATE TABLE conversations (
  id             INTEGER PRIMARY KEY,
  source         TEXT NOT NULL CHECK (source IN ('claude_desktop','claude_code','agent_chat')),
  external_id    TEXT NOT NULL,
  title          TEXT,
  project_path   TEXT,
  last_synced_at INTEGER,
  created_at     INTEGER NOT NULL,
  UNIQUE (source, external_id)
);

CREATE TABLE documents (
  id              INTEGER PRIMARY KEY,
  source          TEXT NOT NULL CHECK (source IN ('upload','claude_desktop','claude_code','note','agent_chat')),
  title           TEXT NOT NULL,
  file_name       TEXT,
  file_ext        TEXT,
  content_hash    TEXT,
  text            TEXT,
  summary         TEXT,
  note            TEXT,
  uploaded_at     INTEGER NOT NULL,
  file_created_at INTEGER,
  content_date    TEXT,
  status          TEXT NOT NULL DEFAULT 'queued'
                  CHECK (status IN ('queued','processing','ready','partial','failed')),
  stages          TEXT NOT NULL DEFAULT '{}',
  attachment_path TEXT,
  conversation_id INTEGER REFERENCES conversations(id),
  created_at      INTEGER NOT NULL,
  updated_at      INTEGER NOT NULL
);
CREATE INDEX idx_documents_source ON documents(source);
-- 复合索引仅对前导列 uploaded_at 提供索引序；其余两个日期排序维度
-- 在本规模（≤1000 文档）下内存排序即可，刻意不建独立索引。
CREATE INDEX idx_documents_dates  ON documents(uploaded_at, file_created_at, content_date);
CREATE UNIQUE INDEX idx_documents_hash ON documents(content_hash) WHERE content_hash IS NOT NULL;

CREATE TABLE chunks (
  id            INTEGER PRIMARY KEY,
  doc_id        INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
  seq           INTEGER NOT NULL,
  text          TEXT NOT NULL,
  fts_tokens    TEXT NOT NULL,
  char_start    INTEGER NOT NULL,
  char_end      INTEGER NOT NULL,
  msg_seq_start INTEGER,
  msg_seq_end   INTEGER,
  UNIQUE (doc_id, seq)
);

CREATE VIRTUAL TABLE chunks_fts USING fts5(
  fts_tokens,
  content='chunks', content_rowid='id',
  tokenize='unicode61'
);
CREATE TRIGGER chunks_ai AFTER INSERT ON chunks BEGIN
  INSERT INTO chunks_fts(rowid, fts_tokens) VALUES (new.id, new.fts_tokens);
END;
CREATE TRIGGER chunks_ad AFTER DELETE ON chunks BEGIN
  INSERT INTO chunks_fts(chunks_fts, rowid, fts_tokens) VALUES ('delete', old.id, old.fts_tokens);
END;
CREATE TRIGGER chunks_au AFTER UPDATE OF fts_tokens ON chunks BEGIN
  INSERT INTO chunks_fts(chunks_fts, rowid, fts_tokens) VALUES ('delete', old.id, old.fts_tokens);
  INSERT INTO chunks_fts(rowid, fts_tokens) VALUES (new.id, new.fts_tokens);
END;

CREATE TABLE tags (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL UNIQUE,
  created_at INTEGER NOT NULL
);

CREATE TABLE doc_tags (
  doc_id     INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
  tag_id     INTEGER NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
  origin     TEXT NOT NULL CHECK (origin IN ('user','ai')),
  status     TEXT NOT NULL CHECK (status IN ('confirmed','suggested','rejected')),
  created_at INTEGER NOT NULL,
  PRIMARY KEY (doc_id, tag_id, origin)
);

CREATE TABLE messages (
  id              INTEGER PRIMARY KEY,
  conversation_id INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
  seq             INTEGER NOT NULL,
  role            TEXT NOT NULL,
  content         TEXT NOT NULL,
  ts              INTEGER,
  dedup_key       TEXT NOT NULL,
  UNIQUE (conversation_id, seq),
  UNIQUE (conversation_id, dedup_key)
);

CREATE TABLE jobs (
  id            INTEGER PRIMARY KEY,
  kind          TEXT NOT NULL,
  payload       TEXT NOT NULL,
  status        TEXT NOT NULL DEFAULT 'queued'
                CHECK (status IN ('queued','running','succeeded','failed','cancelled','paused')),
  paused_reason TEXT,
  attempts      INTEGER NOT NULL DEFAULT 0,
  next_retry_at INTEGER,
  error         TEXT,
  created_at    INTEGER NOT NULL,
  updated_at    INTEGER NOT NULL
);
CREATE INDEX idx_jobs_sched ON jobs(status, next_retry_at);

CREATE TABLE llm_usage (
  id                INTEGER PRIMARY KEY,
  ts                INTEGER NOT NULL,
  task              TEXT NOT NULL,
  provider          TEXT NOT NULL,
  model             TEXT NOT NULL,
  prompt_tokens     INTEGER NOT NULL DEFAULT 0,
  completion_tokens INTEGER NOT NULL DEFAULT 0,
  cost_estimate     REAL
);
CREATE INDEX idx_llm_usage_ts ON llm_usage(ts, task);
