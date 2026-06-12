mod commands;
mod commands_llm;
mod commands_qa;

use mem1_core::app::{AppCore, InitOptions};
use mem1_core::ingest::{pipeline, reembed};
use mem1_core::paths::DataDir;
use std::sync::Arc;
use tauri::{Emitter, State};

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

struct AppState {
    core: Arc<AppCore>,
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

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let (core, log_guard) =
        match AppCore::init(DataDir::default_root(), InitOptions::default()) {
            Ok(v) => v,
            Err(e) => crash_exit(&e),
        };
    mem1_core::ingest::tokenize::warm_up(); // jieba 词典后台预热

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init()) // Task 11 用到的文件选择
        .manage(AppState { core: core.clone() })
        .manage(log_guard)
        .setup(move |app| {
            let handle = app.handle().clone();
            {
                let mut jobs = core.jobs.lock().unwrap();
                jobs.register("ingest", pipeline::ingest_handler(core.clone()));
                jobs.register("reembed", reembed::reembed_handler(core.clone()));
                jobs.set_observer(Arc::new(move |e| {
                    let _ = handle.emit("jobs:changed", e);
                }));
            }
            core.start_workers(2);
            tracing::info!("job worker 已启动（ingest handler 已注册）");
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
            commands_qa::qa_ask,
            commands::resolve_tag_suggestion,
        ])
        .run(tauri::generate_context!())
        .expect("Tauri 启动失败");
}
