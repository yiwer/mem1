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
///
/// 取消语义：开头清零全局中止位；回调闭包并联判定中止位与 Channel 存活——
/// 中止生效点在分片边界（已发出部分不退费）。
/// 并发由 UI asking 闸门负责（M3-7）；命令层不设防——单用户 P0 可接受。
#[tauri::command]
pub async fn qa_ask(
    state: State<'_, AppState>,
    question: String,
    filters: SearchFilters,
    on_event: Channel<QaEvent>,
) -> CmdResult<()> {
    state.qa_abort.store(false, std::sync::atomic::Ordering::Relaxed);
    let abort = state.qa_abort.clone();
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || {
        rag::answer_stream(&core, &question, &filters, &mut |ev| {
            !abort.load(std::sync::atomic::Ordering::Relaxed) && on_event.send(ev).is_ok()
        })
    })
    .await
    .map_err(err)?
    .map_err(err)
}

/// 停止当前回答（M3 取消令牌兑现）。单用户单流（UI asking 闸门），全局位足够。
/// 注意：中止生效点在分片边界——provider 已生成部分不退费。
#[tauri::command]
pub async fn qa_abort(state: State<'_, AppState>) -> CmdResult<()> {
    state.qa_abort.store(true, std::sync::atomic::Ordering::Relaxed);
    Ok(())
}
