//! Auto-dream SP-3 回滚（FR-403）：按 kind 撤销一条 run 的 AI 产出。
//! FR-404 红线：只删 origin='ai' AND status='suggested'（AI 未确认建议）与 AI 回顾文档，
//! 绝不触 origin='user' 或已 confirmed/rejected 的行。
use crate::app::AppCore;
use anyhow::Result;
use rusqlite::OptionalExtension;
use serde::Serialize;

#[derive(Debug, Serialize, PartialEq, Default)]
pub struct RollbackOutcome {
    pub removed_tags: usize,
    pub removed_doc: bool,
    pub removed_dedup: usize,
    pub removed_entities: usize,
    pub removed_relations: usize,
    pub removed_contradictions: usize,
}

struct RunRow {
    kind: String,
    started_at: i64,
    finished_at: Option<i64>,
    report_doc_id: Option<i64>,
    status: String,
}

/// 撤销一条 run 的 AI 产出。仅 status IN('ok','partial') 处理，否则幂等返回零。
pub fn rollback_run(core: &AppCore, run_id: i64) -> Result<RollbackOutcome> {
    let row: Option<RunRow> = core.db.read(move |c| {
        Ok(c
            .query_row(
                "SELECT kind, started_at, finished_at, report_doc_id, status FROM dream_runs WHERE id=?1",
                [run_id],
                |r| {
                    Ok(RunRow {
                        kind: r.get(0)?,
                        started_at: r.get(1)?,
                        finished_at: r.get(2)?,
                        report_doc_id: r.get(3)?,
                        status: r.get(4)?,
                    })
                },
            )
            .optional()?)
    })?;
    let Some(row) = row else { return Ok(RollbackOutcome::default()) };
    if row.status != "ok" && row.status != "partial" {
        return Ok(RollbackOutcome::default()); // running/failed/已 rolled_back → 幂等 no-op
    }

    let mut out = RollbackOutcome::default();
    match row.kind.as_str() {
        "summary" => {
            if let Some(doc_id) = row.report_doc_id {
                // 先解除 FK 引用（同时标 rolled_back），再删文档，避免 FOREIGN KEY 约束失败。
                core.db.write(move |c| {
                    c.execute(
                        "UPDATE dream_runs SET report_doc_id=NULL, status='rolled_back' WHERE id=?1",
                        [run_id],
                    )?;
                    Ok(())
                })?;
                out.removed_doc = crate::delete::delete_document(&core.db, &core.data, doc_id)?;
                return Ok(out); // 已标 rolled_back，跳过末尾通用更新
            }
        }
        "tagging" => {
            // 时间窗归属（doc_tags 无 run_id）：只删此 run 窗内仍为 'suggested' 的 ai 行。
            // 已 confirmed/rejected（用户决定）一律不动——FR-404。
            let finished = row.finished_at.unwrap_or(row.started_at);
            let (start, end) = (row.started_at, finished);
            out.removed_tags = core.db.write(move |c| {
                Ok(c.execute(
                    "DELETE FROM doc_tags WHERE origin='ai' AND status='suggested'
                     AND created_at BETWEEN ?1 AND ?2",
                    [start, end],
                )?)
            })?;
        }
        "dedup" => {
            // 删此 run 仍为 'suggested' 的重复建议；dismissed（用户已处理）保留。
            out.removed_dedup = core.db.write(move |c| {
                Ok(c.execute(
                    "DELETE FROM dedup_suggestions WHERE run_id=?1 AND status='suggested'",
                    [run_id],
                )?)
            })?;
        }
        "entity" => {
            // 删此 run 仍 'suggested' 的实体提及与关系；confirmed/rejected 保留。
            // 双表删除合一事务（原子，且与生产侧 entity::extract_doc 单事务范式一致）。
            let (e, r) = core.db.write(move |c| {
                let tx = c.transaction()?;
                let e = tx.execute(
                    "DELETE FROM doc_entities WHERE run_id=?1 AND status='suggested'",
                    [run_id],
                )?;
                let r = tx.execute(
                    "DELETE FROM entity_relations WHERE run_id=?1 AND status='suggested'",
                    [run_id],
                )?;
                tx.commit()?;
                Ok((e, r))
            })?;
            out.removed_entities = e;
            out.removed_relations = r;
        }
        "contradiction" => {
            // 删此 run 的 suggested + none（run 产物），保留用户已 dismissed；只计 suggested 为 removed 数。
            out.removed_contradictions = core.db.write(move |c| {
                let tx = c.transaction()?;
                let s = tx.execute(
                    "DELETE FROM contradictions WHERE run_id=?1 AND status='suggested'",
                    [run_id],
                )?;
                tx.execute(
                    "DELETE FROM contradictions WHERE run_id=?1 AND status='none'",
                    [run_id],
                )?;
                tx.commit()?;
                Ok(s)
            })?;
        }
        _ => {} // 'graph' 等：dream 回滚不处理（图谱独立重建）
    }

    core.db.write(move |c| {
        c.execute("UPDATE dream_runs SET status='rolled_back' WHERE id=?1", [run_id])?;
        Ok(())
    })?;
    Ok(out)
}
