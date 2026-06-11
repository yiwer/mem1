use mem1_core::app::{AppCore, InitOptions};
use mem1_core::paths::DataDir;
use std::sync::Arc;
use tauri::State;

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
    let (core, log_guard) = AppCore::init(DataDir::default_root(), InitOptions::default())
        .expect("核心初始化失败");
    // M1 起：在 start_workers 之前注册 ingest 等 handler
    core.start_workers(2);
    tracing::info!("job worker 已启动（M0 无注册 handler，残留任务将以「未注册类型」失败——M1 起注册 ingest）");

    tauri::Builder::default()
        .manage(AppState { core })
        .manage(log_guard) // WorkerGuard 持有至进程结束，保证日志落盘
        .invoke_handler(tauri::generate_handler![app_status, open_data_dir])
        .run(tauri::generate_context!())
        .expect("Tauri 启动失败");
}
