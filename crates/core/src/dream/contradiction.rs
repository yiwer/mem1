//! Auto-dream SP-4c：向量预筛同主题文档对 → 逐对 LLM 判矛盾 → contradictions（建议→忽略）。
//! 复用 SP-4a dedup 质心预筛 + SP-4b entity 逐项 LLM 编排。
//! FR-404：仅写自己的 AI 层表 contradictions，绝不碰 documents/doc_tags/用户数据。
//! 省钱：判过的对落库记账，candidate_pairs 排除已判对，每对一生只判一次。
use crate::db::Db;
use crate::settings::Settings;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// 同主题阈值：质心余弦 ≥ 此值视为候选对（比 dedup 0.92 低——矛盾只需同主题）。
pub const CONTRA_TAU: f32 = 0.80;
const CONTRA_INPUT_CHARS: usize = 1500;
const PROMPT_OVERHEAD: i64 = 40;

/// LLM 矛盾判定输出（容错解析）。
#[derive(Debug, Deserialize, PartialEq)]
pub struct Verdict {
    #[serde(default)]
    pub contradicts: bool,
    #[serde(default)]
    pub confidence: f64,
    #[serde(default)]
    pub summary: String,
}

/// 剥 ```json 围栏 + 截取首个 {..最后一个} → serde 解析。坏/空 → None。
pub fn parse_verdict(raw: &str) -> Option<Verdict> {
    let s = raw.trim();
    let start = s.find('{')?;
    let end = s.rfind('}')?;
    if end <= start {
        return None;
    }
    serde_json::from_str::<Verdict>(&s[start..=end]).ok()
}

/// 候选对：质心余弦 ≥ CONTRA_TAU 的规范对 (a<b)，排除已在 contradictions 表的对（任何 status），按相似度降序。
pub fn candidate_pairs(db: &Db) -> Result<Vec<(i64, i64, f64)>> {
    let centroids = crate::graph::build::doc_centroids(db)?;
    let mut pairs = crate::graph::build::similar_edges(&centroids, usize::MAX, CONTRA_TAU);
    let judged: HashSet<(i64, i64)> = db.read(|c| {
        let mut s = c.prepare("SELECT doc_a, doc_b FROM contradictions")?;
        Ok(s.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?
            .collect::<rusqlite::Result<HashSet<(i64, i64)>>>()?)
    })?;
    pairs.retain(|(a, b, _)| !judged.contains(&(*a, *b)));
    pairs.sort_by(|x, y| y.2.partial_cmp(&x.2).unwrap_or(std::cmp::Ordering::Equal));
    Ok(pairs)
}

#[derive(Debug, Serialize, PartialEq)]
pub struct ContradictionEstimate {
    pub pairs: i64,
    pub est_tokens: i64,
    pub est_cost: Option<f64>,
}

/// 估费：未判候选对数、token 估、费用（按 Tagging 绑定模型定价）。
pub fn contradiction_estimate(db: &Db, settings: &Settings) -> Result<ContradictionEstimate> {
    let pairs = candidate_pairs(db)?.len() as i64;
    let est_tokens = pairs * (2 * CONTRA_INPUT_CHARS as i64 + PROMPT_OVERHEAD);
    let est_cost = settings
        .task_models
        .tagging
        .as_ref()
        .and_then(|b| settings.price_table.get(&b.model))
        .map(|p| est_tokens as f64 / 1_000_000.0 * p.prompt_per_1m);
    Ok(ContradictionEstimate { pairs, est_tokens, est_cost })
}
