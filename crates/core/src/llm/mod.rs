pub mod client;
pub mod connectivity;
pub mod query_cache;
pub mod router;

use crate::db::Db;
use anyhow::Result;
use serde::{Deserialize, Serialize};

/// LLM 子系统的类型化错误（NFR-8：云端审核/HTTP 错误原样透传 body 摘要）。
#[derive(Debug, thiserror::Error)]
pub enum LlmError {
    #[error("离线模式已开启，外发调用被禁用")]
    Offline,
    #[error("任务「{0}」未配置模型绑定（设置 → 任务模型映射）")]
    MissingBinding(&'static str),
    #[error("provider「{0}」未配置 API key")]
    MissingKey(String),
    #[error("provider「{0}」不存在")]
    UnknownProvider(String),
    #[error("密钥读取失败: {0}")]
    Secret(String),
    #[error("HTTP {status}: {body}")]
    Http { status: u16, body: String },
    #[error("请求超时")]
    Timeout,
    #[error("网络错误: {0}")]
    Network(String),
    #[error("响应解析失败: {0}")]
    Decode(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LlmTask {
    Qa,
    Summary,
    Tagging,
    Embed,
}

impl LlmTask {
    pub fn name(self) -> &'static str {
        match self {
            LlmTask::Qa => "qa",
            LlmTask::Summary => "summary",
            LlmTask::Tagging => "tagging",
            LlmTask::Embed => "embed",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

/// 用量记账（NFR-5）。cost_estimate 留 NULL，价目表与汇总展示在 M5。
///
/// **调用规范**：记账失败不应阻断业务，但不可 `let _ =` 静默丢弃——
/// 调用方应 `if let Err(e) = ... { tracing::warn!(...) }`（评审约定）。
pub fn record_usage(
    db: &Db,
    task: &str,
    provider: &str,
    model: &str,
    prompt_tokens: i64,
    completion_tokens: i64,
) -> Result<()> {
    let (task, provider, model) = (task.to_string(), provider.to_string(), model.to_string());
    db.write(move |c| {
        c.execute(
            "INSERT INTO llm_usage(ts, task, provider, model, prompt_tokens, completion_tokens)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![crate::jobs::now_ms(), task, provider, model, prompt_tokens, completion_tokens],
        )?;
        Ok(())
    })
}
