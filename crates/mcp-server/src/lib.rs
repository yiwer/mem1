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

// ── search_knowledge types ───────────────────────────────────────────────────

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
struct SearchFiltersIn {
    /// ISO 日期（含当日，按上传时间维度）。边界为 **UTC 午夜**——非 UTC 时区
    /// 在临近午夜归档的文档可能落到相邻 UTC 日（评审注记，P0 接受）
    #[serde(default)]
    date_from: Option<String>,
    #[serde(default)]
    date_to: Option<String>,
    /// 标签名过滤（P0 仅取第一个；仅匹配已确认标签；名称不存在 → 返回空结果）
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    sources: Vec<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct SearchKnowledgeParams {
    query: String,
    /// 1..=20，默认 8
    #[serde(default)]
    top_k: Option<u32>,
    #[serde(default)]
    filters: Option<SearchFiltersIn>,
    /// P1 生效，P0 恒空返回
    #[serde(default)]
    include_memories: Option<bool>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
struct Locator {
    char_start: i64,
    char_end: i64,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
struct SearchHit {
    doc_id: i64,
    chunk_id: i64,
    title: String,
    source: String,
    /// 上传日期（ISO）
    date: String,
    snippet: String,
    score: f64,
    locator: Locator,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
struct SearchKnowledgeOutput {
    results: Vec<SearchHit>,
    /// 语义层不可用（离线/未配置）时为 true——此时 score 为 bm25（越小越相关），
    /// 否则为 RRF 融合分（越大越相关）；跨次调用不可比（§10.3 超集字段，评审修复）
    degraded_to_keyword: bool,
    /// P0 恒空（P1 记忆系统）
    memories: Vec<serde_json::Value>,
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
            // P0 简化（评审注记）：upsert 错误绝大多数是 ensure! 校验类；罕见的
            // DB/内部错误也并入 invalid_params 上报（anyhow downcast 区分不值当）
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

    /// 混合检索（FR-208）。embed 不可用（离线/未配置）自动降级关键词——不报错。
    #[tool(description = "混合检索（关键词+语义）个人知识库，返回带 doc_id/chunk_id/char 区间 locator 的命中片段。离线或未配置 embedding 时自动降级为关键词检索。")]
    async fn search_knowledge(
        &self,
        Parameters(p): Parameters<SearchKnowledgeParams>,
    ) -> Result<Json<SearchKnowledgeOutput>, ErrorData> {
        let core = self.core.clone();
        let out = tokio::task::spawn_blocking(move || -> anyhow::Result<SearchKnowledgeOutput> {
            let top_k = p.top_k.unwrap_or(8).clamp(1, 20);
            let fin = p.filters.unwrap_or_default();
            let mut filters = mem1_core::search::fts::SearchFilters {
                sources: fin.sources,
                ..Default::default()
            };
            // ISO 日期 → uploaded_at ms 边界（date_to 含当日 → +1 天 -1ms）
            if let Some(d) = fin.date_from.as_deref().and_then(iso_date_to_ms) {
                filters.date_from_ms = Some(d);
            }
            if let Some(d) = fin.date_to.as_deref().and_then(iso_date_to_ms) {
                filters.date_to_ms = Some(d + 86_400_000 - 1);
            }
            // tags：解析第一个标签名（P0 口径）。名称不存在 → 返回空结果而非
            // 静默不过滤——调用方（LLM）请求了约束，给它全库结果是误导（评审修复 I1）
            if let Some(name) = fin.tags.first() {
                let name = name.clone();
                use rusqlite::OptionalExtension as _;
                let tag_id: Option<i64> = core.db.read(move |c| {
                    Ok(c.query_row("SELECT id FROM tags WHERE name=?1", [name], |r| r.get(0))
                        .optional()?)
                })?;
                match tag_id {
                    Some(id) => filters.tag_id = Some(id),
                    None => {
                        return Ok(SearchKnowledgeOutput {
                            results: vec![],
                            degraded_to_keyword: false,
                            memories: vec![],
                        });
                    }
                }
            }
            // 查询向量化闭包（与 rag 同款：独立 resolve，失败→内部降级关键词）
            // LRU 键 = 模型|维度|查询——维度入键自强制失效：同模型改维后旧向量
            // 复用会 KNN 维度失配（评审实证），键失配自然杜绝
            let embed = |q: &str| -> std::result::Result<Vec<f32>, mem1_core::llm::LlmError> {
                let (r, dim) = {
                    let settings = core.settings.lock().unwrap();
                    let r = mem1_core::llm::router::resolve(
                        &settings,
                        core.secrets.as_ref(),
                        mem1_core::llm::LlmTask::Embed,
                    )?;
                    (r, settings.embedding_dim)
                };
                let key = format!("{}|{dim}|{q}", r.model);
                if let Some(v) = core.query_cache.get(&key) {
                    return Ok(v);
                }
                let v = core
                    .llm
                    .embed(&r, &[q.to_string()])?
                    .into_iter()
                    .next()
                    .ok_or_else(|| mem1_core::llm::LlmError::Decode("空向量".into()))?;
                core.query_cache.put(key, v.clone());
                Ok(v)
            };
            let out = mem1_core::search::hybrid::search(
                &core.db,
                core.vec_index.as_ref(),
                &embed,
                &p.query,
                mem1_core::search::hybrid::SearchMode::Hybrid,
                &filters,
                top_k,
            )?;
            let degraded = out.degraded_to_keyword;
            let results = out
                .groups
                .into_iter()
                .map(|g| SearchHit {
                    doc_id: g.doc_id,
                    chunk_id: g.best.chunk_id,
                    title: g.title,
                    source: g.source,
                    date: ms_to_iso_date(g.uploaded_at),
                    snippet: g.best.snippet.text,
                    score: g.best.score,
                    locator: Locator { char_start: g.best.char_start, char_end: g.best.char_end },
                })
                .collect();
            let _ = p.include_memories; // P1
            Ok(SearchKnowledgeOutput { results, degraded_to_keyword: degraded, memories: vec![] })
        })
        .await
        .map_err(|e| ErrorData::internal_error(format!("检索任务异常: {e}"), None))?
        .map_err(|e| ErrorData::internal_error(format!("{e:#}"), None))?;
        Ok(Json(out))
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

/// 启动 server。绑定失败 → Err；成功返回 (实际端口, server task 句柄)。
/// 句柄 resolve = server 退出（优雅取消 → Ok(())；异常 → Err）——宿主用于健康回写（M4 备忘兑现）。
pub async fn serve(
    deps: McpDeps,
    port: u16,
    ct: CancellationToken,
) -> anyhow::Result<(u16, tokio::task::JoinHandle<anyhow::Result<()>>)> {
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
    let handle = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(async move { ct.cancelled_owned().await })
            .await
            .map_err(|e| anyhow::anyhow!("MCP server 异常退出: {e}"))
    });
    Ok((actual, handle))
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

// ── date helpers ─────────────────────────────────────────────────────────────

/// "YYYY-MM-DD" → 当日 00:00 UTC 的 epoch ms。
fn iso_date_to_ms(s: &str) -> Option<i64> {
    parse_rfc3339_ms(&format!("{}T00:00:00Z", s.trim()))
}

/// epoch ms → "YYYY-MM-DD"（civil_from_days，同 core::rag 口径）。
/// core::search::rag::epoch_ms_to_iso_date 是 pub(crate)，mcp-server 无法访问——
/// 本地复制并注明同源算法，以 ms_to_iso_date_pins 内联测试钉死正确性。
fn ms_to_iso_date(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::{iso_date_to_ms, ms_to_iso_date, parse_rfc3339_ms};

    #[test]
    fn parse_utc_zero_offset() {
        // 锚值钉死（评审修复）：外部权威实测
        // [DateTimeOffset]::Parse("2026-06-12T10:00:00Z").ToUnixTimeMilliseconds()
        let ms = parse_rfc3339_ms("2026-06-12T10:00:00Z").unwrap();
        assert_eq!(ms, 1_781_258_400_000_i64, "UTC 锚值必须精确（days_from_civil 回归哨）");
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

    #[test]
    fn ms_to_iso_date_pins() {
        // epoch 0 = 1970-01-01
        assert_eq!(ms_to_iso_date(0), "1970-01-01");
        // 2026-06-12T00:00:00Z = 1_781_222_400_000 ms
        // (1_781_258_400_000 is 10:00:00Z; subtract 10*3600*1000 = 36_000_000)
        assert_eq!(ms_to_iso_date(1_781_258_400_000 - 36_000_000), "2026-06-12");
        // round-trip: iso_date_to_ms("2026-06-12") → ms_to_iso_date should give back "2026-06-12"
        let ms = iso_date_to_ms("2026-06-12").unwrap();
        assert_eq!(ms_to_iso_date(ms), "2026-06-12");
    }

    #[test]
    fn iso_date_to_ms_epoch() {
        // 1970-01-01 00:00:00Z = 0 ms
        assert_eq!(iso_date_to_ms("1970-01-01"), Some(0));
    }
}
