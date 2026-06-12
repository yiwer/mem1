//! 内嵌 MCP server（F2）：rmcp 1.7 streamable HTTP + Bearer/Origin 加固（FR-201/A8）。
//! 依赖方向：仅依赖 mem1-core；不依赖 tauri。src-tauri 负责 spawn/cancel。

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::Router;
use mem1_core::app::AppCore;
use mem1_core::archive::{self, ConvMessage, UpsertRequest};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::{Json, Parameters};
use rmcp::schemars;
use rmcp::transport::streamable_http_server::{
    session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
};
use rmcp::{tool, tool_handler, tool_router, ErrorData};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

pub struct McpDeps {
    pub core: Arc<AppCore>,
    pub token: String,
}

#[derive(Clone)]
struct Mem1Server {
    core: Arc<AppCore>,
    tool_router: ToolRouter<Self>,
}

impl Mem1Server {
    fn new(core: Arc<AppCore>) -> Self {
        Self { core, tool_router: Self::tool_router() }
    }
}

// ── Tool types ───────────────────────────────────────────────────────────────

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct SaveMsg {
    /// 消息外部 ID，用于去重（可缺省）
    #[serde(default)]
    id: Option<String>,
    /// user / assistant / system / tool
    role: String,
    content: String,
    /// RFC3339 时间戳（可缺省；解析失败按缺省处理）
    #[serde(default)]
    timestamp: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct SaveConversationParams {
    /// 会话外部唯一 ID（如 Claude Code session id）
    conversation_id: String,
    /// claude_desktop | claude_code
    source: String,
    #[serde(default)]
    title: Option<String>,
    messages: Vec<SaveMsg>,
    #[serde(default)]
    tags: Vec<String>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
struct SaveConversationOutput {
    archived: bool,
    conversation_id: i64,
    document_id: i64,
    new_messages: usize,
    total_messages: i64,
    title: String,
}

// ── Tool router ──────────────────────────────────────────────────────────────

#[tool_router]
impl Mem1Server {
    /// 归档/增量合并会话（FR-204/205）
    #[tool(description = "归档或增量合并一段 Claude 会话到知识库。同一 conversation_id 重复调用幂等：已有消息去重，只追加新消息；有新消息时自动触发重新摄取（分块/向量化/标签/摘要）。")]
    async fn save_conversation(
        &self,
        Parameters(p): Parameters<SaveConversationParams>,
    ) -> Result<Json<SaveConversationOutput>, ErrorData> {
        let req = UpsertRequest {
            source: p.source,
            external_id: p.conversation_id,
            title: p.title,
            messages: p
                .messages
                .into_iter()
                .map(|m| ConvMessage {
                    external_id: m.id,
                    role: m.role,
                    content: m.content,
                    ts_ms: m.timestamp.as_deref().and_then(parse_rfc3339_ms),
                })
                .collect(),
            tags: p.tags,
        };
        let db = self.core.db.clone();
        let r = tokio::task::spawn_blocking(move || archive::upsert_conversation(&db, req))
            .await
            .map_err(|e| ErrorData::internal_error(format!("归档任务异常: {e}"), None))?
            .map_err(|e| ErrorData::invalid_params(format!("{e:#}"), None))?;
        Ok(Json(SaveConversationOutput {
            archived: true,
            conversation_id: r.conversation_id,
            document_id: r.document_id,
            new_messages: r.new_messages,
            total_messages: r.total_messages,
            title: r.title,
        }))
    }
}

#[tool_handler(
    name = "mem1",
    version = "0.1.0",
    instructions = "个人知识中枢：save_conversation 归档会话；search_knowledge 混合检索知识库。",
    router = self.tool_router
)]
impl rmcp::ServerHandler for Mem1Server {}

// ── Auth middleware ───────────────────────────────────────────────────────────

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

// ── parse_rfc3339_ms ─────────────────────────────────────────────────────────

/// RFC3339 → epoch ms；非法返回 None（容忍，不拒整单）。
/// 支持 `YYYY-MM-DDTHH:MM:SS(.fff)?(Z|±HH:MM)` 格式。
fn parse_rfc3339_ms(s: &str) -> Option<i64> {
    let s = s.trim();
    let bytes = s.as_bytes();
    if bytes.len() < 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || (bytes[10] != b'T' && bytes[10] != b't')
    {
        return None;
    }
    let num = |a: usize, b: usize| -> Option<i64> { s.get(a..b)?.parse().ok() };
    let (y, mo, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (h, mi, sec) = (num(11, 13)?, num(14, 16)?, num(17, 19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    let mut idx = 19;
    let mut millis: i64 = 0;
    if bytes.get(idx) == Some(&b'.') {
        let frac_end = s[idx + 1..]
            .find(|c: char| !c.is_ascii_digit())
            .map(|p| idx + 1 + p)
            .unwrap_or(s.len());
        let frac = &s[idx + 1..frac_end];
        let scaled = format!("{:0<3}", frac.chars().take(3).collect::<String>());
        millis = scaled.parse().ok()?;
        idx = frac_end;
    }
    let tz_ms: i64 = match bytes.get(idx) {
        Some(&b'Z') | Some(&b'z') => 0,
        Some(&b'+') | Some(&b'-') => {
            let sign: i64 = if bytes[idx] == b'+' { 1 } else { -1 };
            let oh: i64 = s.get(idx + 1..idx + 3)?.parse().ok()?;
            let om: i64 = s.get(idx + 4..idx + 6)?.parse().ok()?;
            sign * (oh * 60 + om) * 60_000
        }
        _ => return None,
    };
    // days_from_civil（与 core rag 的 civil_from_days 互逆）
    let y_adj = if mo <= 2 { y - 1 } else { y };
    let era = y_adj.div_euclid(400);
    let yoe = y_adj - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400_000 + (h * 3_600 + mi * 60 + sec) * 1_000 + millis - tz_ms)
}

#[cfg(test)]
mod tests {
    use super::parse_rfc3339_ms;

    #[test]
    fn parse_utc_zero_offset() {
        // 2026-06-12T10:00:00Z
        let ms = parse_rfc3339_ms("2026-06-12T10:00:00Z").unwrap();
        // Verify it's a reasonable value: corresponds to a real timestamp
        // 2026-06-12 is 20616 days from epoch (1970-01-01)
        // 10:00:00 = 36000 seconds
        // Expected: days_from_civil(2026,6,12)*86400000 + 36000*1000
        assert!(ms > 0, "should be positive epoch ms");
        // Cross-check: 2026-06-12T10:00:00+08:00 should give same UTC ms as 2026-06-12T02:00:00Z
        let ms_plus8 = parse_rfc3339_ms("2026-06-12T18:00:00+08:00").unwrap();
        assert_eq!(ms, ms_plus8, "+08:00 offset equivalence: both should be 10:00:00 UTC");
    }

    #[test]
    fn parse_offset_plus8_equivalence() {
        // 2026-06-12T10:00:30+08:00 == 2026-06-12T02:00:30Z
        let ms_offset = parse_rfc3339_ms("2026-06-12T10:00:30+08:00").unwrap();
        let ms_utc = parse_rfc3339_ms("2026-06-12T02:00:30Z").unwrap();
        assert_eq!(ms_offset, ms_utc, "RFC3339 +08:00 should equal UTC equivalent");
    }

    #[test]
    fn parse_invalid_returns_none() {
        assert_eq!(parse_rfc3339_ms("not-a-date"), None);
        assert_eq!(parse_rfc3339_ms(""), None);
        assert_eq!(parse_rfc3339_ms("2026-13-01T00:00:00Z"), None, "month 13 invalid");
    }
}
