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
/// 取消语义（评审实证，勿误信「send 失败即取消」）：webview 刷新/导航后
/// Channel.send 仍返回 Ok——消息在事件循环静默丢弃，流会跑完当前 LLM 调用
/// （成本上界 = 一次回答）；仅 app 退出时 send 才失败而中止。显式取消令牌 M5 跟进。
/// 并发由 UI asking 闸门负责（M3-7）；命令层不设防——单用户 P0 可接受。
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
