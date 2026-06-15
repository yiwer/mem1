-- v4: 重复内容合并建议。dedup run 写 'suggested'，用户「忽略」→ 'dismissed'。
-- 规范对 doc_a < doc_b。ON DELETE CASCADE：删任一文档即清相关建议（重复被解决）。
CREATE TABLE dedup_suggestions (
  id          INTEGER PRIMARY KEY,
  doc_a       INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
  doc_b       INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
  similarity  REAL NOT NULL,
  status      TEXT NOT NULL DEFAULT 'suggested' CHECK (status IN ('suggested','dismissed')),
  run_id      INTEGER REFERENCES dream_runs(id),
  created_at  INTEGER NOT NULL,
  UNIQUE (doc_a, doc_b)
);
