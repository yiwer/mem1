//! Auto-dream SP-4b：逐文档 LLM 抽取概念实体 + 关系 → entities/doc_entities/entity_relations（建议→确认）。
//! 复用 tags 双表模式 + SP-1 run_dream 编排。FR-404：仅 AI 图层，绝不动 origin='user' 或已确认/拒绝行。
use crate::db::Db;
use crate::settings::Settings;
use anyhow::Result;
use serde::{Deserialize, Serialize};

const LLM_INPUT_CHARS: i64 = 3_000;
const PROMPT_OVERHEAD: i64 = 40;

/// LLM 抽取输出（容错解析）。
#[derive(Debug, Deserialize, PartialEq)]
pub struct Extracted {
    #[serde(default)]
    pub entities: Vec<ExEntity>,
    #[serde(default)]
    pub relations: Vec<ExRel>,
}
#[derive(Debug, Deserialize, PartialEq)]
pub struct ExEntity {
    pub name: String,
    #[serde(default, rename = "type")]
    pub entity_type: Option<String>,
}
#[derive(Debug, Deserialize, PartialEq)]
pub struct ExRel {
    pub src: String,
    pub dst: String,
    pub relation: String,
}

/// 剥 ```json 围栏 + 截取首个 {..最后一个} → serde 解析。坏/空 → None。
pub fn parse_extracted(raw: &str) -> Option<Extracted> {
    let s = raw.trim();
    let start = s.find('{')?;
    let end = s.rfind('}')?;
    if end <= start {
        return None;
    }
    serde_json::from_str::<Extracted>(&s[start..=end]).ok()
}

#[derive(Debug, Serialize, PartialEq)]
pub struct EntityEstimate {
    pub docs: i64,
    pub est_tokens: i64,
    pub est_cost: Option<f64>,
}

/// 估费：缺口文档数（有正文且无 confirmed/suggested 实体行）、token 估、费用（按 Tagging 绑定模型定价）。
pub fn entity_estimate(db: &Db, settings: &Settings) -> Result<EntityEstimate> {
    let (docs, est_tokens): (i64, i64) = db.read(|c| {
        Ok(c.query_row(
            "SELECT count(*), COALESCE(SUM(MIN(length(text), ?1) + ?2), 0)
             FROM documents d WHERE d.text IS NOT NULL
             AND NOT EXISTS (SELECT 1 FROM doc_entities de
                             WHERE de.doc_id = d.id AND de.status IN ('confirmed','suggested'))",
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
    Ok(EntityEstimate { docs, est_tokens, est_cost })
}
