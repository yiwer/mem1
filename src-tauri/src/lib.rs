mod commands;
mod commands_data;
mod commands_dream;
mod commands_graph;
mod commands_llm;
mod commands_mcp;
mod commands_qa;

use mem1_core::app::{AppCore, InitOptions};
use mem1_core::ingest::{pipeline, reembed};
use mem1_core::paths::DataDir;
use std::sync::Arc;
use tauri::{Emitter, Manager, State};

/// AppCore 初始化失败时的最后手段：release 无控制台（windows_subsystem），
/// 必须给用户可见的诊断出口（M0 评审遗留项）。
///
/// 参数用 `&dyn std::fmt::Display` 而非 `&anyhow::Error`，与 commands.rs 的
/// err 助手惯例一致，也避免在 src-tauri 直接依赖 anyhow（workspace 已有，
/// 但轻量调用点不值得再引入直接依赖）。
fn crash_exit(e: &dyn std::fmt::Display) -> ! {
    let msg = format!("mem1 启动失败：{e:#}");
    let log = std::env::temp_dir().join("mem1-crash.log");
    let _ = std::fs::write(&log, &msg);
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("mem1 启动失败")
        .set_description(format!("{msg}\n\n详情已写入：{}", log.display()))
        .show();
    std::process::exit(1);
}

/// 正在运行的 MCP server 句柄（取消令牌 + 实际端口 + 代序）。
pub struct McpRuntime {
    pub ct: tokio_util::sync::CancellationToken,
    pub port: u16,
    /// 实例代数：watcher 只清理自己那一代的状态（防新实例被旧 watcher 误清）
    pub generation: u64,
}

pub struct AppState {
    pub core: Arc<AppCore>,
    /// 正在运行的 MCP server；None = 未启动或已停止。
    pub mcp: std::sync::Mutex<Option<McpRuntime>>,
    /// 最近一次 MCP 启动错误（端口冲突等）；UI 可见（FR-201）。
    pub mcp_error: std::sync::Mutex<Option<String>>,
    /// QA 全局中止位：qa_ask 开头清零，qa_abort 命令置位（M5-4）。
    pub qa_abort: Arc<std::sync::atomic::AtomicBool>,
    /// MCP 实例代数计数器（u64，SeqCst，单调递增）。
    pub mcp_gen: std::sync::atomic::AtomicU64,
}

#[derive(serde::Serialize)]
struct AppStatus {
    version: String,
    data_dir: String,
    schema_version: i64,
}

#[tauri::command]
fn app_status(state: State<'_, AppState>) -> Result<AppStatus, String> {
    let schema_version: i64 = state
        .core
        .db
        .read(|c| Ok(c.pragma_query_value(None, "user_version", |r| r.get(0))?))
        .map_err(|e| format!("{e:#}"))?;
    Ok(AppStatus {
        version: env!("CARGO_PKG_VERSION").to_string(),
        data_dir: state.core.data.root().display().to_string(),
        schema_version,
    })
}

#[tauri::command]
fn open_data_dir(state: State<'_, AppState>) -> Result<(), String> {
    open::that(state.core.data.root()).map_err(|e| e.to_string())
}

/// MCP token：keyring 取或建（条目 "mcp/token"）。
fn ensure_mcp_token(core: &mem1_core::app::AppCore) -> anyhow::Result<String> {
    match core.secrets.get("mcp/token") {
        Ok(Some(t)) if !t.is_empty() => Ok(t),
        _ => {
            let t = mem1_core::settings::generate_token();
            core.secrets.set("mcp/token", &t)?;
            Ok(t)
        }
    }
}

/// 启动（或重启）MCP server task；失败把原因写入 state.mcp_error（UI 可见，FR-201）。
///
/// ct 所有权修正：spawn 前先 clone 一份（ct_keep）存入 McpRuntime，
/// 原 ct（ct_inner）move 进 spawn 闭包传给 serve()——两者引用同一取消源。
///
/// 并发重启窗口（评审备忘）：runtime 存入发生在 spawn 任务内，连续两次重启时
/// 后者 take() 可能取到 None——败方 bind 失败写下的 mcp_error 会与胜方 running
/// 并存（无服务泄漏，仅 UI 混淆）；代际守卫（generation 字段）已关闭「败方 take None」
/// 窗口的 watcher 误清路径；UI pending 态已挡双击。
pub fn start_mcp(app: &tauri::AppHandle, core: Arc<mem1_core::app::AppCore>) {
    let state: tauri::State<AppState> = app.state();
    // 先停旧实例
    if let Some(rt) = state.mcp.lock().unwrap().take() {
        rt.ct.cancel();
    }
    *state.mcp_error.lock().unwrap() = None;
    let (enabled, port) = {
        let s = core.settings.lock().unwrap();
        (s.mcp_enabled, s.mcp_port)
    };
    if !enabled {
        return;
    }
    let token = match ensure_mcp_token(&core) {
        Ok(t) => t,
        Err(e) => {
            *state.mcp_error.lock().unwrap() = Some(format!("token 初始化失败: {e:#}"));
            return;
        }
    };
    // ct_keep：存入 McpRuntime（供外部取消）；ct_inner：move 进 async 块传给 serve()
    let ct_keep = tokio_util::sync::CancellationToken::new();
    let ct_inner = ct_keep.clone();
    let app2 = app.clone();
    tauri::async_runtime::spawn(async move {
        match mem1_mcp_server::serve(
            mem1_mcp_server::McpDeps { core, token },
            port,
            ct_inner,
        )
        .await
        {
            Ok((actual, handle)) => {
                let this_gen = {
                    let st: tauri::State<AppState> = app2.state();
                    let this_gen = st.mcp_gen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                    *st.mcp.lock().unwrap() = Some(McpRuntime { ct: ct_keep, port: actual, generation: this_gen });
                    this_gen
                };
                // 健康回写（M4 备忘兑现）：task 退出 → 仅当仍是本代时清 running / 记错误
                let app3 = app2.clone();
                tauri::async_runtime::spawn(async move {
                    let exit = handle.await;
                    let st: tauri::State<AppState> = app3.state();
                    let mut g = st.mcp.lock().unwrap();
                    if g.as_ref().map(|r| r.generation) == Some(this_gen) {
                        *g = None;
                        let msg = match exit {
                            Ok(Ok(())) => None, // 优雅停机（重启/关闭流程），不算错误
                            Ok(Err(e)) => Some(format!("{e:#}")),
                            Err(e) => Some(format!("server task panic: {e}")),
                        };
                        if let Some(m) = msg {
                            *st.mcp_error.lock().unwrap() = Some(m.clone());
                            tracing::error!("MCP server 退出: {m}");
                        }
                    }
                });
            }
            Err(e) => {
                let st: tauri::State<AppState> = app2.state();
                *st.mcp_error.lock().unwrap() = Some(format!("{e:#}"));
                tracing::error!("MCP 启动失败: {e:#}");
            }
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let (core, log_guard) =
        match AppCore::init(DataDir::resolve_root(), InitOptions::default()) {
            Ok(v) => v,
            Err(e) => crash_exit(&e),
        };
    mem1_core::ingest::tokenize::warm_up(); // jieba 词典后台预热

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init()) // Task 11 用到的文件选择
        .manage(AppState {
            core: core.clone(),
            mcp: std::sync::Mutex::new(None),
            mcp_error: std::sync::Mutex::new(None),
            qa_abort: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            mcp_gen: std::sync::atomic::AtomicU64::new(0),
        })
        .manage(log_guard)
        .setup(move |app| {
            let handle = app.handle().clone();
            {
                let mut jobs = core.jobs.lock().unwrap();
                jobs.register("ingest", pipeline::ingest_handler(core.clone()));
                jobs.register("reembed", reembed::reembed_handler(core.clone()));
                jobs.register("graph_build", mem1_core::graph::build::graph_build_handler());
                jobs.register("dream", mem1_core::dream::dream_handler(core.clone()));
                jobs.register("dream_summary", mem1_core::dream::summary::summary_handler(core.clone()));
                jobs.register("dedup", mem1_core::dream::dedup::dedup_handler());
                jobs.register("entity", mem1_core::dream::entity::entity_handler(core.clone()));
                jobs.register("contradiction", mem1_core::dream::contradiction::contradiction_handler(core.clone()));
                jobs.set_observer(Arc::new(move |e| {
                    let _ = handle.emit("jobs:changed", e);
                }));
            }
            core.start_workers(2);
            // 启动即补一次到期检查 + 起 30min tick 调度线程（关闭时零入队）
            if let Err(e) = mem1_core::dream::schedule::check_and_enqueue_due(&core) {
                tracing::warn!("启动调度检查失败: {e:#}");
            }
            mem1_core::dream::schedule::start_scheduler(core.clone());
            tracing::info!("job worker 已启动（ingest handler 已注册）");
            start_mcp(&app.handle().clone(), core.clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            app_status,
            open_data_dir,
            commands::upload_files,
            commands::list_documents,
            commands::get_document,
            commands::set_document_meta,
            commands::set_user_tags,
            commands::list_all_tags,
            commands::list_ingest_jobs,
            commands::retry_ingest,
            commands_llm::get_settings_overview,
            commands_llm::save_provider,
            commands_llm::delete_provider,
            commands_llm::apply_preset,
            commands_llm::test_provider_connectivity,
            commands_llm::set_task_models,
            commands_llm::set_embedding_dim,
            commands_llm::set_offline,
            commands_llm::estimate_reembed,
            commands_llm::start_reembed,
            commands_llm::search_docs,
            commands_llm::privacy_manifest,
            commands_llm::usage_stats,
            commands_qa::qa_ask,
            commands_qa::qa_abort,
            commands::resolve_tag_suggestion,
            commands_mcp::mcp_overview,
            commands_mcp::reset_mcp_token,
            commands_mcp::set_mcp_config,
            commands_data::migrate_data_dir,
            commands_data::restart_app,
            commands_data::delete_documents,
            commands_data::delete_documents_by_filter,
            commands_graph::graph_build,
            commands_graph::graph_data,
            commands_dream::dream_estimate,
            commands_dream::dream_run,
            commands_dream::dream_runs_list,
            commands_dream::dream_run_detail,
            commands_dream::summary_estimate,
            commands_dream::summary_run,
            commands_dream::summary_list,
            commands_dream::set_dream_schedule,
            commands_dream::dream_cancel,
            commands_dream::dream_rollback,
            commands_dream::dedup_run,
            commands_dream::dedup_list,
            commands_dream::dedup_dismiss,
            commands_dream::entity_estimate,
            commands_dream::entity_run,
            commands_dream::entity_list,
            commands_dream::relation_list,
            commands_dream::entity_resolve,
            commands_dream::relation_resolve,
            commands_dream::contradiction_estimate,
            commands_dream::contradiction_run,
            commands_dream::contradiction_list,
            commands_dream::contradiction_dismiss,
        ])
        .run(tauri::generate_context!())
        .expect("Tauri 启动失败");
}
