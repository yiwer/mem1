//! Auto-dream SP-1：手动 dream run = 对缺口文档批量补荐标签（复用 ai_suggest_tags），
//! 成本护栏（估费 + 单次上限 + run 中边界兜底）+ 报告（dream_runs）。FR-404 天然满足。
pub mod estimate;

use crate::app::AppCore;
use crate::db::Db;
use crate::llm::{router, LlmTask};
use crate::settings::Price;
use anyhow::Result;

#[derive(Debug, Default, PartialEq)]
pub struct DreamStats {
    pub processed: usize,
    pub suggested: usize,
    pub docs_with_suggestions: usize,
    pub aborted_at_cap: bool,
}

/// 累计本 run 实际成本：SUM(tokens since run_start, task='tagging') × price。price=None → 0（无定价不约束）。
fn run_cost(db: &Db, run_start: i64, price: &Option<Price>) -> Result<f64> {
    let Some(p) = price else { return Ok(0.0) };
    let (pt, ct): (i64, i64) = db.read(move |c| {
        Ok(c.query_row(
            "SELECT COALESCE(SUM(prompt_tokens),0), COALESCE(SUM(completion_tokens),0)
             FROM llm_usage WHERE ts >= ?1 AND task='tagging'",
            [run_start], |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    })?;
    Ok(pt as f64 / 1_000_000.0 * p.prompt_per_1m + ct as f64 / 1_000_000.0 * p.completion_per_1m)
}

fn finalize(db: &Db, run_id: i64, status: &str, stats_json: String, cost: f64) -> Result<()> {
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
/// 内部通过 scoped OS 线程运行阻塞 HTTP 调用（reqwest::blocking 不能在 Tokio async 上下文
/// 直接执行），因此可安全地从 async 测试或 Tauri 命令层调用；在 job 线程中调用同样正常。
pub fn run_dream(core: &AppCore) -> Result<DreamStats> {
    // std::thread::scope 保证作用域线程在函数返回前 join，编译器接受 &AppCore 借用。
    std::thread::scope(|s| {
        s.spawn(|| run_dream_inner(core))
            .join()
            .map_err(|_| anyhow::anyhow!("run_dream 工作线程 panic"))?
    })
}

fn run_dream_inner(core: &AppCore) -> Result<DreamStats> {
    let run_start = crate::jobs::now_ms();
    let run_id = core.db.write(move |c| {
        c.execute("INSERT INTO dream_runs(started_at, status) VALUES (?1, 'running')", [run_start])?;
        Ok(c.last_insert_rowid())
    })?;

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
        if run_cost(&core.db, run_start, &price)? > cap {
            stats.aborted_at_cap = true;
            break;
        }
    }

    let cost = run_cost(&core.db, run_start, &price)?;
    let stats_json = serde_json::json!({
        "processed": stats.processed, "suggested": stats.suggested,
        "docs_with_suggestions": stats.docs_with_suggestions, "aborted_at_cap": stats.aborted_at_cap,
    }).to_string();
    let status = if stats.aborted_at_cap { "partial" } else { "ok" };
    finalize(&core.db, run_id, status, stats_json, cost)?;
    Ok(stats)
}
