use crate::AppState;
use mem1_core::db::documents::{DateDim, DocFilters};
use mem1_core::graph::{build, query::{self, GraphData}};
use tauri::State;

type CmdResult<T> = Result<T, String>;
fn err(e: impl std::fmt::Display) -> String {
    format!("{e:#}")
}

/// 入队图谱构建后台任务。已有活跃任务时返回 None（前端据 jobs 事件刷新）。
#[tauri::command]
pub async fn graph_build(state: State<'_, AppState>) -> CmdResult<Option<i64>> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || build::enqueue_graph_build(&core.db))
        .await
        .map_err(err)?
        .map_err(err)
}

/// 读取图谱（节点 + 边 + 最近构建信息），按文档筛选。
#[tauri::command]
pub async fn graph_data(
    state: State<'_, AppState>,
    dim: DateDim,
    filters: DocFilters,
) -> CmdResult<GraphData> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || query::graph_data(&core.db, dim, &filters))
        .await
        .map_err(err)?
        .map_err(err)
}
