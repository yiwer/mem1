//! 内嵌 MCP server（F2）：rmcp 1.7 streamable HTTP + Bearer/Origin 加固（FR-201/A8）。
//! 依赖方向：仅依赖 mem1-core；不依赖 tauri。src-tauri 负责 spawn/cancel。

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::Router;
use mem1_core::app::AppCore;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Json;
use rmcp::schemars;
use rmcp::transport::streamable_http_server::{
    session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
};
use rmcp::{tool, tool_handler, tool_router, ServerHandler};
use serde::Serialize;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

pub struct McpDeps {
    pub core: Arc<AppCore>,
    pub token: String,
}

#[derive(Clone)]
struct Mem1Server {
    #[allow(dead_code)]
    core: Arc<AppCore>,
    tool_router: ToolRouter<Self>,
}

impl Mem1Server {
    fn new(core: Arc<AppCore>) -> Self {
        Self { core, tool_router: Self::tool_router() }
    }
}

/// 占位输出——M4-4 替换为真实工具时删除。
#[derive(Serialize, schemars::JsonSchema)]
struct PingOutput {
    ok: bool,
}

#[tool_router]
impl Mem1Server {
    // M4-4 替换：占位工具保证 #[tool_router] 宏正常生成 ServerHandler impl
    #[tool(description = "占位（M4-4 替换为 save_conversation）")]
    fn _ping(&self) -> Json<PingOutput> {
        Json(PingOutput { ok: true })
    }
}

#[tool_handler(
    name = "mem1",
    version = "0.1.0",
    instructions = "个人知识中枢：save_conversation 归档会话；search_knowledge 混合检索知识库。",
    router = self.tool_router
)]
impl ServerHandler for Mem1Server {}

#[derive(Clone)]
struct AuthState {
    token: Arc<String>,
}

/// Bearer 常数时间比较 + Origin 校验（FR-201/A8）：
/// 无 Origin（CLI/mcp-remote）放行；有且非 localhost/127.0.0.1 → 403。
///
/// 职责分层（评审实证，勿合并）：本中间件负责 **Origin** 策略；**Host** 头的
/// DNS rebinding 校验由 rmcp StreamableHttpServerConfig 默认 allowed_hosts
/// （localhost/127.0.0.1/::1）在 handle() 顶部无条件执行——动 config 时别误删。
async fn auth_middleware(
    State(st): State<AuthState>,
    req: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let auth = req
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let expected = format!("Bearer {}", st.token);
    let ok = auth.len() == expected.len()
        && auth
            .bytes()
            .zip(expected.bytes())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0;
    if !ok {
        return Err(StatusCode::UNAUTHORIZED);
    }
    if let Some(origin) = req.headers().get("origin").and_then(|v| v.to_str().ok()) {
        let lc = origin.to_ascii_lowercase();
        // 仅接受 localhost / 127.0.0.1 / [::1] 的任意端口形态
        let host_ok = ["http://localhost", "https://localhost", "http://127.0.0.1",
                       "https://127.0.0.1", "http://[::1]", "https://[::1]"]
            .iter()
            .any(|p| lc == *p || lc.starts_with(&format!("{p}:")));
        if !host_ok {
            return Err(StatusCode::FORBIDDEN);
        }
    }
    Ok(next.run(req).await)
}

/// 启动 server。绑定失败（端口占用）→ Err 直接可见（FR-201 端口冲突口径）。
/// 返回实际端口（port=0 时取系统分配——测试用）。
pub async fn serve(deps: McpDeps, port: u16, ct: CancellationToken) -> anyhow::Result<u16> {
    let core = deps.core;
    let svc: StreamableHttpService<Mem1Server, LocalSessionManager> = StreamableHttpService::new(
        move || Ok(Mem1Server::new(core.clone())),
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default().with_cancellation_token(ct.child_token()),
    );
    let router = Router::new().nest_service("/mcp", svc).layer(middleware::from_fn_with_state(
        AuthState { token: Arc::new(deps.token) },
        auth_middleware,
    ));
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .map_err(|e| anyhow::anyhow!("MCP 端口 {port} 绑定失败（可能被占用）: {e}"))?;
    let actual = listener.local_addr()?.port();
    tracing::info!(port = actual, "MCP server 已启动");
    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, router)
            .with_graceful_shutdown(async move { ct.cancelled_owned().await })
            .await
        {
            tracing::error!("MCP server 退出异常: {e:#}");
        }
    });
    Ok(actual)
}
