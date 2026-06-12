use crate::AppState;
use mem1_core::search::fts::SearchFilters;
use mem1_core::search::rag::{self, QaEvent};
use tauri::ipc::Channel;
use tauri::State;

type CmdResult<T> = Result<T, String>;

fn err(e: impl std::fmt::Display) -> String {
    format!("{e:#}")
}

/// 流式问答（FR-303/304）。事件经 Channel 推送（Sources→Delta*→Done|Error）；
/// 配置类失败也走事件（rag 口径），本命令只在编排自身炸裂时返回 Err。
/// Channel 失效（用户离开页面/刷新）→ send 失败 → answer_stream 内部中止，自然取消。
#[tauri::command]
pub async fn qa_ask(
    state: State<'_, AppState>,
    question: String,
    filters: SearchFilters,
    on_event: Channel<QaEvent>,
) -> CmdResult<()> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || {
        rag::answer_stream(&core, &question, &filters, &mut |ev| on_event.send(ev).is_ok())
    })
    .await
    .map_err(err)?
    .map_err(err)
}
