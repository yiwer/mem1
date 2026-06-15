use crate::db::Db;
use crate::settings::Settings;
use anyhow::Result;
use serde::Serialize;

#[derive(Debug, Serialize, PartialEq)]
pub struct DreamEstimate {
    pub docs: i64,
    pub est_tokens: i64,
    pub est_cost: Option<f64>,
}

/// 缺口文档：有正文且无 confirmed/suggested 标签行（rejected-only 仍纳入）。
pub fn eligible_doc_ids(db: &Db) -> Result<Vec<i64>> {
    db.read(|c| {
        let mut s = c.prepare(
            "SELECT id FROM documents d WHERE d.text IS NOT NULL
             AND NOT EXISTS (SELECT 1 FROM doc_tags dt
                             WHERE dt.doc_id = d.id AND dt.status IN ('confirmed','suggested'))
             ORDER BY id",
        )?;
        let v = s.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<i64>>>()?;
        Ok(v)
    })
}

const LLM_INPUT_CHARS: i64 = 3_000;
const PROMPT_OVERHEAD: i64 = 40;

/// 估费：缺口文档数、输入 token 估（min(字符数,3000)+提示开销，中文~1char/token）、费用（无定价→None）。
pub fn estimate(db: &Db, settings: &Settings) -> Result<DreamEstimate> {
    let (docs, est_tokens): (i64, i64) = db.read(|c| {
        Ok(c.query_row(
            "SELECT count(*), COALESCE(SUM(MIN(length(text), ?1) + ?2), 0)
             FROM documents d WHERE d.text IS NOT NULL
             AND NOT EXISTS (SELECT 1 FROM doc_tags dt
                             WHERE dt.doc_id = d.id AND dt.status IN ('confirmed','suggested'))",
            [LLM_INPUT_CHARS, PROMPT_OVERHEAD],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    })?;
    let est_cost = settings
        .task_models
        .tagging
        .as_ref()
        .and_then(|b| settings.price_table.get(&b.model))
        .map(|p| est_tokens as f64 / 1_000_000.0 * p.prompt_per_1m);
    Ok(DreamEstimate { docs, est_tokens, est_cost })
}
