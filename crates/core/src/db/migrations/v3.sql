-- v3: dream_runs 加 run 类型判别列。graph_build 也写 dream_runs（report_doc_id NULL），
-- 故 report_doc_id 不足以区分 tagging/graph；显式 kind 列供调度（找上次同类 run）与回滚（按 kind 分派）。
ALTER TABLE dream_runs ADD COLUMN kind TEXT NOT NULL DEFAULT 'tagging';
UPDATE dream_runs SET kind = 'summary' WHERE report_doc_id IS NOT NULL;
