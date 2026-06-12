use super::{LlmError, LlmTask};
use crate::secrets::SecretStore;
use crate::settings::Settings;

/// 解析后的调用要素。base_url 已去尾斜杠。
///
/// **离线闸门令牌**：持有 Resolved 即证明 resolve/resolve_provider 已校验
/// offline 标志。LlmClient 的一切出网方法必须以 &Resolved 为参数、不得在
/// 方法内部自行 resolve——审计口径：grep 全部 reqwest 调用点确认持有 Resolved。
#[derive(Debug, Clone)]
pub struct Resolved {
    pub provider: String,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
}

/// 任务 → provider/model/key 解析。**离线闸门在此**（设计 §11.3）：
/// 一切外发调用必须先过 resolve，offline=true 时统一拒绝。
pub fn resolve(
    settings: &Settings,
    secrets: &dyn SecretStore,
    task: LlmTask,
) -> Result<Resolved, LlmError> {
    if settings.offline {
        return Err(LlmError::Offline);
    }
    let binding = match task {
        LlmTask::Qa => &settings.task_models.qa,
        LlmTask::Summary => &settings.task_models.summary,
        LlmTask::Tagging => &settings.task_models.tagging,
        LlmTask::Embed => &settings.task_models.embed,
    }
    .as_ref()
    .ok_or(LlmError::MissingBinding(task.name()))?;
    // resolve_provider 会再查一次 offline——有意冗余（防止它被直调时漏闸）
    resolve_provider(settings, secrets, &binding.provider, &binding.model)
}

/// 直接按 provider 解析（连通性测试用，不依赖任务绑定）。同样受离线闸门约束。
pub fn resolve_provider(
    settings: &Settings,
    secrets: &dyn SecretStore,
    provider_name: &str,
    model: &str,
) -> Result<Resolved, LlmError> {
    if settings.offline {
        return Err(LlmError::Offline);
    }
    let p = settings
        .providers
        .iter()
        .find(|p| p.name == provider_name)
        .ok_or_else(|| LlmError::UnknownProvider(provider_name.to_string()))?;
    let key = secrets
        .get(&p.api_key_ref)
        .map_err(|e| LlmError::Secret(format!("{e:#}")))?
        .ok_or_else(|| LlmError::MissingKey(p.name.clone()))?;
    Ok(Resolved {
        provider: p.name.clone(),
        base_url: p.base_url.trim_end_matches('/').to_string(),
        api_key: key,
        model: model.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::MemorySecretStore;
    use crate::settings::{dashscope_preset, ModelBinding, Settings};

    fn settings_with_binding() -> Settings {
        let mut s = Settings::default();
        s.providers.push(dashscope_preset());
        s.task_models.embed = Some(ModelBinding {
            provider: "dashscope".into(),
            model: "text-embedding-v4".into(),
        });
        s
    }

    #[test]
    fn offline_gate_blocks_everything() {
        let mut s = settings_with_binding();
        s.offline = true;
        let store = MemorySecretStore::default();
        assert!(matches!(
            resolve(&s, &store, LlmTask::Embed),
            Err(LlmError::Offline)
        ));
        assert!(matches!(
            resolve_provider(&s, &store, "dashscope", "qwen-plus"),
            Err(LlmError::Offline)
        ));
    }

    #[test]
    fn missing_binding_and_key_are_distinct_errors() {
        let s = settings_with_binding();
        let store = MemorySecretStore::default();
        assert!(matches!(
            resolve(&s, &store, LlmTask::Qa),
            Err(LlmError::MissingBinding("qa"))
        ));
        // 绑定存在但 key 缺失
        assert!(matches!(
            resolve(&s, &store, LlmTask::Embed),
            Err(LlmError::MissingKey(p)) if p == "dashscope"
        ));
    }

    #[test]
    fn resolve_happy_path_trims_trailing_slash() {
        let mut s = settings_with_binding();
        s.providers[0].base_url = "https://x.example/v1/".into();
        let store = MemorySecretStore::default();
        store.set("provider/dashscope", "sk-test").unwrap();
        let r = resolve(&s, &store, LlmTask::Embed).unwrap();
        assert_eq!(r.base_url, "https://x.example/v1");
        assert_eq!(r.api_key, "sk-test");
        assert_eq!(r.model, "text-embedding-v4");
    }
}
