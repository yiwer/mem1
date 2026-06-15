use crate::AppState;
use mem1_core::dream::{self, estimate::DreamEstimate, report::{DocSuggestion, DreamRunRow}};
use tauri::State;

type CmdResult<T> = Result<T, String>;
fn err(e: impl std::fmt::Display) -> String { format!("{e:#}") }

/// 估费（缺口数 + token/费用预估，供确认弹窗）。
#[tauri::command]
pub async fn dream_estimate(state: State<'_, AppState>) -> CmdResult<DreamEstimate> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let s = core.settings.lock().unwrap().clone();
        dream::estimate::estimate(&core.db, &s)
    })
    .await
    .map_err(err)?
    .map_err(err)
}

/// 入队 dream run（已有活跃 → None）。
#[tauri::command]
pub async fn dream_run(state: State<'_, AppState>) -> CmdResult<Option<i64>> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || dream::enqueue_dream(&core.db))
        .await
        .map_err(err)?
        .map_err(err)
}

/// run 历史（最近 limit 条）。
#[tauri::command]
pub async fn dream_runs_list(state: State<'_, AppState>, limit: u32) -> CmdResult<Vec<DreamRunRow>> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || dream::report::list_runs(&core.db, limit))
        .await
        .map_err(err)?
        .map_err(err)
}

/// 某 run 报告：有新建议的文档。
#[tauri::command]
pub async fn dream_run_detail(state: State<'_, AppState>, run_id: i64) -> CmdResult<Vec<DocSuggestion>> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || dream::report::run_detail(&core.db, run_id))
        .await
        .map_err(err)?
        .map_err(err)
}
