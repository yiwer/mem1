use super::client::LlmClient;
use super::router::{resolve_provider, Resolved};
use super::{ChatMessage, LlmError};
use crate::secrets::SecretStore;
use crate::settings::Settings;
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct ConnectivityReport {
    pub chat_ok: bool,
    pub chat_error: Option<String>,
    /// None = 该 provider 未绑定为 embed 任务（不测）
    pub embed_ok: Option<bool>,
    pub embed_dim: Option<usize>,
    pub embed_error: Option<String>,
}

/// 连通性测试（FR-601）：chat 发一条 1 token 请求；若 embed 任务绑定到本
/// provider，再发单条短文本并回报实测维度（供 UI 与 embedding_dim 对账）。
/// 离线模式下 resolve_provider 直接拒绝（测试连通本身就是外发）。
pub fn test_provider(
    client: &LlmClient,
    settings: &Settings,
    secrets: &dyn SecretStore,
    provider_name: &str,
) -> Result<ConnectivityReport, LlmError> {
    let p_model = settings
        .providers
        .iter()
        .find(|p| p.name == provider_name)
        .map(|p| p.model.clone())
        .ok_or_else(|| LlmError::UnknownProvider(provider_name.to_string()))?;
    let chat_resolved: Resolved = resolve_provider(settings, secrets, provider_name, &p_model)?;

    let (chat_ok, chat_error) = match client.chat_once(
        &chat_resolved,
        "qa",
        &[ChatMessage { role: "user".into(), content: "ping".into() }],
        Some(1),
    ) {
        Ok(_) => (true, None),
        Err(e) => (false, Some(format!("{e}"))),
    };

    let embed_binding = settings
        .task_models
        .embed
        .as_ref()
        .filter(|b| b.provider == provider_name);
    let (embed_ok, embed_dim, embed_error) = match embed_binding {
        None => (None, None, None),
        Some(b) => {
            let r = resolve_provider(settings, secrets, provider_name, &b.model)?;
            match client.embed(&r, &["连通性测试".to_string()]) {
                Ok(vecs) => (Some(true), vecs.first().map(|v| v.len()), None),
                Err(e) => (Some(false), None, Some(format!("{e}"))),
            }
        }
    };

    Ok(ConnectivityReport { chat_ok, chat_error, embed_ok, embed_dim, embed_error })
}
