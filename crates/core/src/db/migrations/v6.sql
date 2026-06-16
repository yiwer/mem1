-- v6: 新旧观点矛盾检测。每个判过的文档对一条 verdict 行（避免重判烧钱）。
-- 规范对 doc_a < doc_b。status: 'suggested'(LLM 判矛盾,待处理) / 'dismissed'(用户忽略) / 'none'(LLM 判不矛盾,存着只为下次跳过,永不展示)。
CREATE TABLE contradictions (
  id          INTEGER PRIMARY KEY,
  doc_a       INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
  doc_b       INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
  status      TEXT NOT NULL CHECK (status IN ('suggested','dismissed','none')),
  confidence  REAL,
  summary     TEXT,
  run_id      INTEGER REFERENCES dream_runs(id),
  created_at  INTEGER NOT NULL,
  UNIQUE (doc_a, doc_b)
);
