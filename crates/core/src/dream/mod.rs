//! Auto-dream SP-1：手动 dream run = 对缺口文档批量补荐标签（复用 ai_suggest_tags），
//! 成本护栏（估费 + 单次上限 + run 中边界兜底）+ 报告（dream_runs）。FR-404 天然满足。
pub mod contradiction;
pub mod dedup;
pub mod entity;
pub mod estimate;
pub mod report;
pub mod rollback;
pub mod schedule;
pub mod summary;

use crate::app::AppCore;
use crate::db::Db;
use crate::jobs::runner::{Handler, JobCtx};
use crate::jobs::Job;
use crate::llm::{router, LlmTask};
use crate::settings::Price;
use anyhow::Result;
use std::sync::Arc;

#[derive(Debug, Default, PartialEq)]
pub struct DreamStats {
    pub processed: usize,
    pub suggested: usize,
    pub docs_with_suggestions: usize,
    pub aborted_at_cap: bool,
}

/// 累计某 task 自 run_start 起的实际成本：SUM(tokens) × price。price=None → 0（无定价不约束）。
pub(crate) fn run_cost(db: &Db, run_start: i64, task: &str, price: &Option<Price>) -> Result<f64> {
    let Some(p) = price else { return Ok(0.0) };
    let task = task.to_string();
    let (pt, ct): (i64, i64) = db.read(move |c| {
        Ok(c.query_row(
            "SELECT COALESCE(SUM(prompt_tokens),0), COALESCE(SUM(completion_tokens),0)
             FROM llm_usage WHERE ts >= ?1 AND task = ?2",
            rusqlite::params![run_start, task], |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    })?;
    Ok(pt as f64 / 1_000_000.0 * p.prompt_per_1m + ct as f64 / 1_000_000.0 * p.completion_per_1m)
}

pub(crate) fn finalize(db: &Db, run_id: i64, status: &str, stats_json: String, cost: f64) -> Result<()> {
    let status = status.to_string();
    db.write(move |c| {
        c.execute(
            "UPDATE dream_runs SET finished_at=?2, status=?3, stats=?4, cost_estimate=?5 WHERE id=?1",
            rusqlite::params![run_id, crate::jobs::now_ms(), status, stats_json, cost],
        )?;
        Ok(())
    })
}

/// 一次 dream run：缺口文档批量补荐标签，成本护栏边界兜底，记录 dream_runs。
///
/// 设计为在同步上下文（JobRunner worker 线程）中直接调用。
/// 在 async 测试中需通过 `tokio::task::spawn_blocking` 包装后调用。
pub fn run_dream(core: &AppCore) -> Result<DreamStats> {
    let run_start = crate::jobs::now_ms();
    let run_id = core.db.write(move |c| {
        c.execute("INSERT INTO dream_runs(started_at, status, kind) VALUES (?1, 'running', 'tagging')", [run_start])?;
        Ok(c.last_insert_rowid())
    })?;

    core.dream_cancel.store(false, std::sync::atomic::Ordering::Relaxed);
    let resolved = {
        let s = core.settings.lock().unwrap();
        router::resolve(&s, core.secrets.as_ref(), LlmTask::Tagging)
    };
    let resolved = match resolved {
        Ok(r) => r,
        Err(e) => {
            let j = serde_json::json!({ "error": format!("{e:#}") }).to_string();
            finalize(&core.db, run_id, "failed", j, 0.0)?;
            return Ok(DreamStats::default());
        }
    };
    let cap = core.settings.lock().unwrap().dream_cost_cap;
    let price = core.settings.lock().unwrap().price_table.get(&resolved.model).cloned();

    let ids = crate::dream::estimate::eligible_doc_ids(&core.db)?;
    let mut stats = DreamStats::default();
    for id in ids {
        let text: Option<String> = core.db.read(move |c| {
            use rusqlite::OptionalExtension;
            Ok(c.query_row("SELECT text FROM documents WHERE id=?1", [id], |r| r.get(0)).optional()?)
        })?;
        let Some(text) = text else { continue };
        stats.processed += 1;
        match crate::ingest::pipeline::suggest_tags_with_resolved(core, id, &text, &resolved) {
            Ok(added) => {
                stats.suggested += added;
                if added > 0 { stats.docs_with_suggestions += 1; }
            }
            Err(e) => tracing::warn!(doc_id = id, "dream 打标失败（跳过）: {e:#}"),
        }
        if run_cost(&core.db, run_start, "tagging", &price)? > cap {
            stats.aborted_at_cap = true;
            break;
        }
        if core.dream_cancel.load(std::sync::atomic::Ordering::Relaxed) {
            stats.aborted_at_cap = true; // 复用 partial 语义：取消即 partial
            break;
        }
    }

    let cost = run_cost(&core.db, run_start, "tagging", &price)?;
    let stats_json = serde_json::json!({
        "processed": stats.processed, "suggested": stats.suggested,
        "docs_with_suggestions": stats.docs_with_suggestions, "aborted_at_cap": stats.aborted_at_cap,
    }).to_string();
    let status = if stats.aborted_at_cap { "partial" } else { "ok" };
    finalize(&core.db, run_id, status, stats_json, cost)?;
    Ok(stats)
}

/// dream job handler（kind = "dream"）：run_dream 需完整 core（llm/settings/secrets），故捕获 Arc<AppCore>。
pub fn dream_handler(core: Arc<AppCore>) -> Handler {
    Arc::new(move |_ctx: &JobCtx, _job: &Job| {
        run_dream(&core)?;
        Ok(())
    })
}

/// 防重入队（同 reembed/graph_build 守卫）。返回 job id；已有活跃 dream 时返回 None。
pub fn enqueue_dream(db: &Db) -> Result<Option<i64>> {
    let active: i64 = db.read(|c| {
        Ok(c.query_row(
            "SELECT count(*) FROM jobs WHERE kind='dream' AND status IN ('queued','running')",
            [], |r| r.get(0),
        )?)
    })?;
    if active > 0 {
        return Ok(None);
    }
    Ok(Some(crate::jobs::enqueue(db, "dream", &serde_json::json!({}))?))
}
