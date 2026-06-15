use super::router::Resolved;
use super::{record_usage, ChatMessage, LlmError};
use crate::db::Db;
use anyhow::Result;
use serde::Deserialize;
use std::io::{BufRead as _, BufReader};
use std::sync::Mutex;

/// DashScope embedding 批上限为 10（以 provider 文档为准，统一取保守值）。
pub const EMBED_BATCH: usize = 10;
const MAX_ATTEMPTS: u32 = 3;

/// OpenAI 兼容客户端（blocking——运行在 job 线程或 spawn_blocking）。
/// 全系统唯一出网点（NFR-1）；调用方必须先经 router::resolve（离线闸门）。
///
/// reqwest::blocking::Client 内部持有一个专用 OS 线程运行时。在 debug 模式下
/// `build()` 会在当前线程上短暂构造一个迷你 tokio 运行时做健康检查；当被 Drop
/// 时也需要在非 async 上下文才能 join 内部线程。因此 http 字段使用
/// Mutex<Option> 懒初始化：new() 仅建立空槽，首次实际发请求（在 spawn_blocking
/// 线程内）时才构建 Client，确保生命周期完全在 blocking 线程内。
pub struct LlmClient {
    http: Mutex<Option<reqwest::blocking::Client>>,
    db: Db,
    /// 退避策略，测试可注入 |_| 0
    pub backoff: fn(u32) -> u64,
}

#[derive(Deserialize)]
struct EmbeddingsResp {
    data: Vec<EmbeddingItem>,
    #[serde(default)]
    usage: Option<Usage>,
}
#[derive(Deserialize)]
struct EmbeddingItem {
    index: usize,
    embedding: Vec<f32>,
}
#[derive(Deserialize, Default)]
struct Usage {
    #[serde(default)]
    prompt_tokens: i64,
    #[serde(default)]
    completion_tokens: i64,
}
#[derive(Deserialize)]
struct ChatResp {
    choices: Vec<ChatChoice>,
    #[serde(default)]
    usage: Option<Usage>,
}
#[derive(Deserialize)]
struct ChatChoice {
    message: ChatMsgResp,
}
#[derive(Deserialize)]
struct ChatMsgResp {
    content: String,
}

impl Drop for LlmClient {
    /// reqwest::blocking::Client 内部持有一个迷你 Tokio runtime，在 async 上下文内 Drop
    /// 会 panic（"Cannot drop a runtime in a context where blocking is not allowed"）。
    /// 取出 Client 并在 OS 线程内 drop，保证无论调用方在 async/sync 上下文均不 panic。
    fn drop(&mut self) {
        if let Ok(mut g) = self.http.lock()
            && let Some(client) = g.take()
        {
            let _ = std::thread::spawn(move || drop(client));
        }
    }
}

impl LlmClient {
    /// 构造 LlmClient。HTTP client 懒初始化（首次 send_with_retry 时在 blocking 线程内建立）。
    pub fn new(db: Db) -> Result<Self> {
        Ok(Self { http: Mutex::new(None), db, backoff: crate::jobs::backoff_ms })
    }

    /// 取（或惰性构建）HTTP 客户端的廉价克隆（blocking::Client 内部是 Arc）。
    /// 构建在**锁外**进行；若当前处于 async 上下文，通过 OS 线程代建，
    /// 避免 reqwest::blocking::Client::build() 在 Tokio 异步上下文内 panic。
    fn http(&self) -> Result<reqwest::blocking::Client, LlmError> {
        {
            let g = self.http.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(c) = g.as_ref() {
                return Ok(c.clone());
            }
        }
        let built = Self::build_http_client()?;
        let mut g = self.http.lock().unwrap_or_else(|e| e.into_inner());
        if g.is_none() {
            *g = Some(built);
        }
        Ok(g.as_ref().expect("上一行已写入").clone())
    }

    /// reqwest::blocking::Client::build() 内部短暂启动一个迷你 Tokio runtime（握手用），
    /// 在 Tokio async 上下文内直接调用会 panic。始终通过 OS 线程代建：
    /// - async 上下文（dream 直接调用测试/Tauri 命令层）：在新线程构建，join 等结果，安全
    /// - sync job 线程（production 常态）：同样走 spawn+join，只在首次调用有极小开销（<1ms）
    fn build_http_client() -> Result<reqwest::blocking::Client, LlmError> {
        std::thread::spawn(|| {
            reqwest::blocking::Client::builder()
                .connect_timeout(std::time::Duration::from_secs(10))
                // 60s × 3 次重试 = 最坏 ~3 分钟占用一条 job 线程——M2 有意简化，
                // M3 流式落地时按任务类型分化超时预算
                .timeout(std::time::Duration::from_secs(60))
                .build()
                .map_err(|e| LlmError::Network(format!("HTTP 客户端构建失败: {e}")))
        })
        .join()
        .map_err(|_| LlmError::Network("HTTP 客户端构建线程 panic".into()))?
    }

    /// 批量向量化：分批 ≤ EMBED_BATCH，按 index 重排，**返回前 L2 归一化**
    /// （归一化向量的 L2 距离序 == cosine 序，配合 sqlite-vec 默认距离）。
    pub fn embed(&self, r: &Resolved, texts: &[String]) -> Result<Vec<Vec<f32>>, LlmError> {
        let http = self.http()?;
        let mut out: Vec<Vec<f32>> = Vec::with_capacity(texts.len());
        for batch in texts.chunks(EMBED_BATCH) {
            let body = serde_json::json!({
                "model": r.model,
                "input": batch,
                "encoding_format": "float",
            });
            let resp = self.send_with_retry(|| {
                http.post(format!("{}/embeddings", r.base_url))
                    .bearer_auth(&r.api_key)
                    .json(&body)
            })?;
            let parsed: EmbeddingsResp =
                resp.json().map_err(|e| LlmError::Decode(e.to_string()))?;
            if parsed.data.len() != batch.len() {
                return Err(LlmError::Decode(format!(
                    "返回向量数 {} 与请求条数 {} 不符",
                    parsed.data.len(),
                    batch.len()
                )));
            }
            let mut items = parsed.data;
            items.sort_by_key(|i| i.index);
            for item in items {
                out.push(normalize(item.embedding));
            }
            let usage = parsed.usage.unwrap_or_default();
            // 调用规范（M2-2 评审约定）：记账失败不阻断但必须可见
            // 已知口径：多批中途失败时前面批次已记账，调用方整体重试会多记——账面仅作估算（M2-6 重试语义定稿时复审，NFR-5 精确化在 M5）
            if let Err(e) =
                record_usage(&self.db, "embed", &r.provider, &r.model, usage.prompt_tokens, 0)
            {
                tracing::warn!("llm_usage 记账失败（不阻断业务）: {e:#}");
            }
        }
        Ok(out)
    }

    /// 单轮非流式对话（连通测试 / M3 前的最小生成路径）。task_name 用于用量记账归类。
    pub fn chat_once(
        &self,
        r: &Resolved,
        task_name: &str,
        messages: &[ChatMessage],
        max_tokens: Option<u32>,
    ) -> Result<String, LlmError> {
        let http = self.http()?;
        let mut body = serde_json::json!({
            "model": r.model,
            "messages": messages,
            "stream": false,
        });
        if let Some(m) = max_tokens {
            body["max_tokens"] = m.into();
        }
        let resp = self.send_with_retry(|| {
            http.post(format!("{}/chat/completions", r.base_url))
                .bearer_auth(&r.api_key)
                .json(&body)
        })?;
        let parsed: ChatResp = resp.json().map_err(|e| LlmError::Decode(e.to_string()))?;
        let usage = parsed.usage.unwrap_or_default();
        if let Err(e) = record_usage(
            &self.db,
            task_name,
            &r.provider,
            &r.model,
            usage.prompt_tokens,
            usage.completion_tokens,
        ) {
            tracing::warn!("llm_usage 记账失败（不阻断业务）: {e:#}");
        }
        parsed
            .choices
            .into_iter()
            .next()
            .map(|c| c.message.content)
            .ok_or_else(|| LlmError::Decode("choices 为空".into()))
    }

    /// 重试策略（NFR-4 网络韧性）：429/5xx/超时/连接错误退避重试，4xx 配置错误直接报。
    /// 错误 body 截断后原样透传（NFR-8 内容审核可见性）。
    fn send_with_retry(
        &self,
        build: impl Fn() -> reqwest::blocking::RequestBuilder,
    ) -> Result<reqwest::blocking::Response, LlmError> {
        let mut attempt = 0u32;
        loop {
            attempt += 1;
            match build().send() {
                Ok(resp) => {
                    let status = resp.status();
                    if status.is_success() {
                        return Ok(resp);
                    }
                    // Retry-After 头未尊重——M2 有意简化（固定退避足够单用户场景）
                    let retryable = status.as_u16() == 429 || status.is_server_error();
                    let body: String =
                        resp.text().unwrap_or_default().chars().take(500).collect();
                    if retryable && attempt < MAX_ATTEMPTS {
                        std::thread::sleep(std::time::Duration::from_millis(
                            (self.backoff)(attempt),
                        ));
                        continue;
                    }
                    return Err(LlmError::Http { status: status.as_u16(), body });
                }
                Err(e) if e.is_timeout() => {
                    if attempt < MAX_ATTEMPTS {
                        std::thread::sleep(std::time::Duration::from_millis(
                            (self.backoff)(attempt),
                        ));
                        continue;
                    }
                    return Err(LlmError::Timeout);
                }
                Err(e) => {
                    if e.is_connect() && attempt < MAX_ATTEMPTS {
                        std::thread::sleep(std::time::Duration::from_millis(
                            (self.backoff)(attempt),
                        ));
                        continue;
                    }
                    return Err(LlmError::Network(e.to_string()));
                }
            }
        }
    }
}

// ─── SSE 流式结构（仅在本模块使用）─────────────────────────────────────────────

#[derive(Deserialize)]
struct StreamChunk {
    #[serde(default)]
    choices: Vec<StreamChoice>,
    #[serde(default)]
    usage: Option<Usage>,
}
#[derive(Deserialize)]
struct StreamChoice {
    #[serde(default)]
    delta: StreamDelta,
}
#[derive(Deserialize, Default)]
struct StreamDelta {
    #[serde(default)]
    content: Option<String>,
}

impl LlmClient {
    /// SSE 流式对话（M3 问答主路径）。on_delta 返回 false 表示消费方已断开
    /// （如 UI Channel 失效）→ 立即停读，返回已累积文本（Ok，非错误）。
    /// 超时口径：300s 为**每次读取的空闲上限**（reqwest blocking 每次 read 重新起算，
    /// 按请求覆盖 client 默认 60s）——非整体预算：provider 持续吐字节就不超时，
    /// 长答案不被掐断；服务端完全停顿 300s 才判超时 → Network 错误（评审实证口径）；
    /// 状态码错误仍走 send_with_retry（重试发生在读流之前，无分片重复风险）。
    /// usage：请求 include_usage；provider 不回传时仅 warn 不记账（M5 统一精确化）。
    pub fn chat_stream(
        &self,
        r: &Resolved,
        task_name: &str,
        messages: &[ChatMessage],
        temperature: Option<f32>,
        on_delta: &mut dyn FnMut(&str) -> bool,
    ) -> Result<String, LlmError> {
        let http = self.http()?;
        let mut body = serde_json::json!({
            "model": r.model,
            "messages": messages,
            "stream": true,
            "stream_options": { "include_usage": true },
        });
        if let Some(t) = temperature {
            body["temperature"] = serde_json::json!(t);
        }
        let resp = self.send_with_retry(|| {
            http.post(format!("{}/chat/completions", r.base_url))
                .bearer_auth(&r.api_key)
                .timeout(std::time::Duration::from_secs(300))
                .json(&body)
        })?;

        let mut full = String::new();
        let mut usage: Option<Usage> = None;
        let mut aborted = false;
        let reader = BufReader::new(resp);
        for line in reader.lines() {
            let line = match line {
                Ok(l) => l,
                Err(e) => {
                    // 中途断流：已发出的分片不可撤回——向上抛网络错误，
                    // 调用方负责把已累积文本与错误一起呈现
                    return Err(LlmError::Network(format!("流读取中断: {e}")));
                }
            };
            let Some(payload) = line.strip_prefix("data:").map(str::trim_start) else {
                continue; // 空行（事件边界）/ 注释行
            };
            if payload == "[DONE]" {
                break;
            }
            let chunk: StreamChunk = match serde_json::from_str(payload) {
                Ok(c) => c,
                Err(e) => return Err(LlmError::Decode(format!("SSE 分片解析失败: {e}"))),
            };
            if let Some(u) = chunk.usage {
                usage = Some(u);
            }
            if let Some(content) = chunk.choices.first().and_then(|c| c.delta.content.as_deref())
                && !content.is_empty()
            {
                full.push_str(content);
                if !on_delta(content) {
                    aborted = true;
                    break;
                }
            }
        }
        match usage {
            Some(u) => {
                if let Err(e) = record_usage(
                    &self.db,
                    task_name,
                    &r.provider,
                    &r.model,
                    u.prompt_tokens,
                    u.completion_tokens,
                ) {
                    tracing::warn!("llm_usage 记账失败（不阻断业务）: {e:#}");
                }
            }
            None if !aborted => {
                tracing::warn!(
                    task = task_name,
                    "流式响应未含 usage（provider 不支持 include_usage），本次未记账"
                );
            }
            None => {} // 主动中止时 usage 缺失是预期内
        }
        Ok(full)
    }
}

/// L2 归一化；零向量原样返回（不可除零）。
fn normalize(mut v: Vec<f32>) -> Vec<f32> {
    let norm: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > f32::EPSILON {
        for x in &mut v {
            *x /= norm;
        }
    }
    v
}
