use crate::{start_mcp, AppState};
use serde::Serialize;
use tauri::State;

type CmdResult<T> = Result<T, String>;
fn err(e: impl std::fmt::Display) -> String {
    format!("{e:#}")
}

#[derive(Serialize)]
pub struct McpOverview {
    pub enabled: bool,
    pub configured_port: u16,
    pub running: bool,
    pub actual_port: Option<u16>,
    pub error: Option<String>,
    pub token: String,
    /// 一键接入：Claude Code 命令
    pub claude_code_cmd: String,
    /// 一键接入：Claude Desktop mcp-remote JSON 片段
    pub desktop_json: String,
}

/// MCP 状态总览 + 一键接入字符串（FR-203/207）。token 仅本地 UI 展示——
/// 设置页本就是密钥管理面（与 provider key 同级），不算泄露面扩大。
///
/// 架构注记（M4-3 质量评审 forward note）：`running` 字段反映 serve() 成功返回时
/// 的启动快照，而非实时健康状态。axum server task 在启动后若异常退出，
/// `running` 仍为 true（stale）——异常仅在日志可见。
/// P0 接受此权衡；M5 将添加周期性健康检查以检测并清除 stale 状态。
#[tauri::command]
pub async fn mcp_overview(state: State<'_, AppState>) -> CmdResult<McpOverview> {
    let core = state.core.clone();
    let (enabled, configured_port) = {
        let s = core.settings.lock().unwrap();
        (s.mcp_enabled, s.mcp_port)
    };
    let token = core
        .secrets
        .get("mcp/token")
        .map_err(err)?
        .unwrap_or_default();
    let (running, actual_port) = {
        let g = state.mcp.lock().unwrap();
        (g.is_some(), g.as_ref().map(|r| r.port))
    };
    let error = state.mcp_error.lock().unwrap().clone();
    let port = actual_port.unwrap_or(configured_port);
    let claude_code_cmd = format!(
        "claude mcp add --transport http mem1 http://127.0.0.1:{port}/mcp --header \"Authorization: Bearer {token}\""
    );
    let desktop_json = serde_json::to_string_pretty(&serde_json::json!({
        "mcpServers": { "mem1": {
            "command": "npx",
            "args": ["mcp-remote", format!("http://127.0.0.1:{port}/mcp"),
                     "--header", format!("Authorization: Bearer {token}")]
        } }
    }))
    .map_err(err)?;
    Ok(McpOverview {
        enabled,
        configured_port,
        running,
        actual_port,
        error,
        token,
        claude_code_cmd,
        desktop_json,
    })
}

/// 重置 token：生成新值入 keyring → 重启 server（旧接入立即失效，FR-601 同级敏感操作）。
#[tauri::command]
pub async fn reset_mcp_token(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> CmdResult<String> {
    let core = state.core.clone();
    let t = mem1_core::settings::generate_token();
    core.secrets.set("mcp/token", &t).map_err(err)?;
    start_mcp(&app, core);
    Ok(t)
}

/// 端口/开关变更：落 settings → 重启 server。端口合法域 1024..=65535。
#[tauri::command]
pub async fn set_mcp_config(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    enabled: bool,
    port: u16,
) -> CmdResult<()> {
    if port < 1024 {
        return Err("端口需在 1024..=65535".into());
    }
    let core = state.core.clone();
    {
        let mut s = core.settings.lock().unwrap();
        s.mcp_enabled = enabled;
        s.mcp_port = port;
        s.save(&core.data.settings_path()).map_err(err)?;
    }
    start_mcp(&app, core);
    Ok(())
}
