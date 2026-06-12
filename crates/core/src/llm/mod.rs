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

#[derive(Debug, serde::Serialize)]
pub struct UsageRow {
    pub task: String,
    pub model: String,
    pub calls: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
}

/// 用量聚合（NFR-5）。口径：含 job 重试重复计费——上界估算，非账单（M2 记账备忘）。
pub fn usage_stats(db: &Db, since_ms: Option<i64>) -> Result<Vec<UsageRow>> {
    db.read(move |c| {
        let mut stmt = c.prepare(
            "SELECT task, model, count(*), SUM(prompt_tokens), SUM(completion_tokens)
             FROM llm_usage WHERE ts >= ?1 GROUP BY task, model ORDER BY task, model",
        )?;
        let rows = stmt
            .query_map([since_ms.unwrap_or(0)], |r| {
                Ok(UsageRow {
                    task: r.get(0)?,
                    model: r.get(1)?,
                    calls: r.get(2)?,
                    prompt_tokens: r.get(3)?,
                    completion_tokens: r.get(4)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_stats_aggregates_by_task_model_with_since() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::Db::open(&dir.path().join("k.db")).unwrap();
        record_usage(&db, "qa", "p", "m1", 100, 50).unwrap();
        record_usage(&db, "qa", "p", "m1", 10, 5).unwrap();
        record_usage(&db, "embed", "p", "m2", 7, 0).unwrap();
        let rows = usage_stats(&db, None).unwrap();
        let qa = rows.iter().find(|r| r.task == "qa").unwrap();
        assert_eq!((qa.calls, qa.prompt_tokens, qa.completion_tokens), (2, 110, 55));
        assert_eq!(qa.model, "m1");
        assert!(rows.iter().any(|r| r.task == "embed" && r.prompt_tokens == 7));
        // since 过滤：未来时间戳 → 空
        let none = usage_stats(&db, Some(i64::MAX)).unwrap();
        assert!(none.is_empty());
    }
}
