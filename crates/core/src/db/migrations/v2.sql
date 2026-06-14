-- 迁移 v2：知识图谱（edges + dream_runs）。内存系统(P1)未做，图谱占下一个顺序槽。
CREATE TABLE dream_runs (
  id            INTEGER PRIMARY KEY,
  started_at    INTEGER NOT NULL,
  finished_at   INTEGER,
  status        TEXT NOT NULL,
  stats         TEXT,
  report_doc_id INTEGER REFERENCES documents(id),
  cost_estimate REAL
);

CREATE TABLE edges (
  id         INTEGER PRIMARY KEY,
  src_type   TEXT NOT NULL,
  src_id     INTEGER NOT NULL,
  dst_type   TEXT NOT NULL,
  dst_id     INTEGER NOT NULL,
  relation   TEXT NOT NULL,
  weight     REAL NOT NULL DEFAULT 1.0,
  origin     TEXT NOT NULL CHECK (origin IN ('user','ai')),
  run_id     INTEGER REFERENCES dream_runs(id),
  created_at INTEGER NOT NULL,
  UNIQUE (src_type, src_id, dst_type, dst_id, relation, origin, run_id)
);
CREATE INDEX idx_edges_src ON edges(src_type, src_id);
CREATE INDEX idx_edges_dst ON edges(dst_type, dst_id);
