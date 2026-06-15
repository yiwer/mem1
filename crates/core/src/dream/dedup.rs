//! Auto-dream SP-4a 重复内容合并建议：纯向量（零 LLM）找近重复文档对 → dedup_suggestions（建议→忽略）。
//! 复用图谱质心余弦机制。FR-404：只写自己的 AI 层表，绝不碰 documents/doc_tags/用户数据。
use crate::db::Db;
use crate::jobs::runner::{Handler, JobCtx};
use crate::jobs::Job;
use anyhow::Result;
use std::collections::HashMap;
use std::sync::Arc;

/// 近重复阈值：质心余弦 ≥ 此值视为疑似重复（够高才算"近重复"）。
pub const DEDUP_TAU: f32 = 0.92;

/// 近重复文档对：复用 graph::build::similar_edges 的余弦扫描，取所有 ≥ tau 的规范对 (a<b)。
/// top_k=usize::MAX → 不做 per-node 截断，返回全部高相似对（canonical 去重）。
pub fn duplicate_pairs(centroids: &HashMap<i64, Vec<f32>>, tau: f32) -> Vec<(i64, i64, f64)> {
    crate::graph::build::similar_edges(centroids, usize::MAX, tau)
}

#[derive(Debug, Default, PartialEq)]
pub struct DedupStats {
    pub docs: usize,
    pub pairs: usize,
    pub new: usize,
}

/// 一次 dedup run：质心余弦找近重复对 → INSERT OR IGNORE dedup_suggestions（suggested）。零 LLM、cost 0。
/// 仅需 &Db（无 settings/secrets/llm）。
pub fn run_dedup(db: &Db) -> Result<DedupStats> {
    let run_start = crate::jobs::now_ms();
    let run_id = db.write(move |c| {
        c.execute(
            "INSERT INTO dream_runs(started_at, status, kind) VALUES (?1, 'running', 'dedup')",
            [run_start],
        )?;
        Ok(c.last_insert_rowid())
    })?;

    let centroids = match crate::graph::build::doc_centroids(db) {
        Ok(cs) => cs,
        Err(e) => {
            let j = serde_json::json!({ "error": format!("{e:#}") }).to_string();
            crate::dream::finalize(db, run_id, "failed", j, 0.0)?;
            return Ok(DedupStats::default());
        }
    };
    let docs = centroids.len();
    let pairs = duplicate_pairs(&centroids, DEDUP_TAU);
    let pair_count = pairs.len();
    let now = crate::jobs::now_ms();
    let new = db.write(move |c| {
        let mut n = 0usize;
        let mut ins = c.prepare(
            "INSERT OR IGNORE INTO dedup_suggestions(doc_a, doc_b, similarity, status, run_id, created_at)
             VALUES (?1, ?2, ?3, 'suggested', ?4, ?5)",
        )?;
        for (a, b, sim) in &pairs {
            n += ins.execute(rusqlite::params![a, b, sim, run_id, now])?;
        }
        Ok(n)
    })?;

    let stats = DedupStats { docs, pairs: pair_count, new };
    let stats_json = serde_json::json!({
        "docs": stats.docs, "pairs": stats.pairs, "new": stats.new
    })
    .to_string();
    crate::dream::finalize(db, run_id, "ok", stats_json, 0.0)?;
    Ok(stats)
}

/// dedup job handler（kind = "dedup"）：仅需 db，从 ctx 取（镜像 graph_build_handler）。
pub fn dedup_handler() -> Handler {
    Arc::new(|ctx: &JobCtx, _job: &Job| {
        run_dedup(&ctx.db)?;
        Ok(())
    })
}

/// 防重入队（同 graph_build/dream 守卫）。返回 job id；已有活跃 dedup 时 None。
pub fn enqueue_dedup(db: &Db) -> Result<Option<i64>> {
    let active: i64 = db.read(|c| {
        Ok(c.query_row(
            "SELECT count(*) FROM jobs WHERE kind='dedup' AND status IN ('queued','running')",
            [],
            |r| r.get(0),
        )?)
    })?;
    if active > 0 {
        return Ok(None);
    }
    Ok(Some(crate::jobs::enqueue(db, "dedup", &serde_json::json!({}))?))
}
