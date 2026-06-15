use crate::AppState;
use mem1_core::dream::{self, estimate::DreamEstimate};
use serde::Serialize;
use tauri::State;

type CmdResult<T> = Result<T, String>;
fn err(e: impl std::fmt::Display) -> String { format!("{e:#}") }

#[derive(Serialize)]
pub struct DreamRunRow {
    pub id: i64, pub started_at: i64, pub finished_at: Option<i64>,
    pub status: String, pub stats: Option<String>, pub cost: Option<f64>,
}
#[derive(Serialize)]
pub struct DocSuggestion { pub doc_id: i64, pub title: String, pub tags: Vec<String> }

/// 估费（缺口数 + token/费用预估，供确认弹窗）。
#[tauri::command]
pub async fn dream_estimate(state: State<'_, AppState>) -> CmdResult<DreamEstimate> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let s = core.settings.lock().unwrap().clone();
        dream::estimate::estimate(&core.db, &s)
    }).await.map_err(err)?.map_err(err)
}

/// 入队 dream run（已有活跃 → None）。
#[tauri::command]
pub async fn dream_run(state: State<'_, AppState>) -> CmdResult<Option<i64>> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || dream::enqueue_dream(&core.db))
        .await.map_err(err)?.map_err(err)
}

/// run 历史（最近 limit 条）。
#[tauri::command]
pub async fn dream_runs_list(state: State<'_, AppState>, limit: u32) -> CmdResult<Vec<DreamRunRow>> {
    let core = state.core.clone();
    let limit = limit.min(200);
    core.db.read(move |c| {
        let mut s = c.prepare(
            "SELECT id, started_at, finished_at, status, stats, cost_estimate
             FROM dream_runs ORDER BY id DESC LIMIT ?1")?;
        let rows = s.query_map([limit], |r| Ok(DreamRunRow {
            id: r.get(0)?, started_at: r.get(1)?, finished_at: r.get(2)?,
            status: r.get(3)?, stats: r.get(4)?, cost: r.get(5)?,
        }))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }).map_err(err)
}

/// 某 run 期间产生、仍待确认的新建议（按 created_at 时间窗 + suggested）。
#[tauri::command]
pub async fn dream_run_detail(state: State<'_, AppState>, run_id: i64) -> CmdResult<Vec<DocSuggestion>> {
    let core = state.core.clone();
    core.db.read(move |c| {
        let started: i64 = c.query_row("SELECT started_at FROM dream_runs WHERE id=?1", [run_id], |r| r.get(0))?;
        let mut s = c.prepare(
            "SELECT d.id, d.title,
                    (SELECT group_concat(t.name) FROM doc_tags dt JOIN tags t ON t.id=dt.tag_id
                     WHERE dt.doc_id=d.id AND dt.origin='ai' AND dt.status='suggested' AND dt.created_at >= ?1)
             FROM documents d
             WHERE EXISTS (SELECT 1 FROM doc_tags dt WHERE dt.doc_id=d.id
                           AND dt.origin='ai' AND dt.status='suggested' AND dt.created_at >= ?1)
             ORDER BY d.id")?;
        let rows = s.query_map([started], |r| {
            let names: Option<String> = r.get(2)?;
            Ok(DocSuggestion {
                doc_id: r.get(0)?, title: r.get(1)?,
                tags: names.map(|n| n.split(',').map(str::to_string).collect()).unwrap_or_default(),
            })
        })?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }).map_err(err)
}
