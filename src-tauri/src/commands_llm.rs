use crate::AppState;
use mem1_core::ingest::{pipeline, reembed};
use mem1_core::jobs;
use mem1_core::llm::connectivity::{test_provider, ConnectivityReport};
use mem1_core::llm::{router, LlmError, LlmTask};
use mem1_core::search::fts::SearchFilters;
use mem1_core::search::hybrid::{self, SearchMode, SearchOutput};
use mem1_core::settings::{
    dashscope_preset, deepseek_preset, ModelBinding, ProviderConfig, TaskModels,
};
use serde::Serialize;
use tauri::State;

type CmdResult<T> = Result<T, String>;

fn err(e: impl std::fmt::Display) -> String {
    format!("{e:#}")
}

#[derive(Serialize)]
pub struct ProviderView {
    pub name: String,
    pub base_url: String,
    pub model: String,
    pub no_embedding: bool,
    pub has_key: bool,
}

#[derive(Serialize)]
pub struct SettingsOverview {
    pub offline: bool,
    pub embedding_dim: u32,
    pub task_models: TaskModels,
    pub providers: Vec<ProviderView>,
    pub dream_auto_tag: bool,
    pub dream_auto_summary: Option<mem1_core::dream::summary::Period>,
}

#[tauri::command]
pub async fn get_settings_overview(state: State<'_, AppState>) -> CmdResult<SettingsOverview> {
    let core = state.core.clone();
    let s = core.settings.lock().unwrap().clone();
    let providers = s
        .providers
        .iter()
        .map(|p| ProviderView {
            name: p.name.clone(),
            base_url: p.base_url.clone(),
            model: p.model.clone(),
            no_embedding: p.no_embedding,
            has_key: core
                .secrets
                .get(&p.api_key_ref)
                .ok()
                .flatten()
                .is_some(),
        })
        .collect();
    Ok(SettingsOverview {
        offline: s.offline,
        embedding_dim: s.embedding_dim,
        task_models: s.task_models,
        providers,
        dream_auto_tag: s.dream_auto_tag,
        dream_auto_summary: s.dream_auto_summary,
    })
}

/// 保存（新增或覆盖）provider；api_key 为 Some 时写入凭据库（None 不动旧 key）。
#[tauri::command]
pub async fn save_provider(
    state: State<'_, AppState>,
    name: String,
    base_url: String,
    model: String,
    no_embedding: bool,
    api_key: Option<String>,
) -> CmdResult<()> {
    let name = name.trim().to_string();
    if name.is_empty() {
        return Err("provider 名称不能为空".into());
    }
    let core = state.core.clone();
    let key_ref = format!("provider/{name}");
    let wrote_key = if let Some(k) = api_key.filter(|k| !k.trim().is_empty()) {
        core.secrets.set(&key_ref, k.trim()).map_err(err)?;
        true
    } else {
        false
    };
    let mut s = core.settings.lock().unwrap();
    let cfg = ProviderConfig {
        name: name.clone(),
        base_url: base_url.trim().trim_end_matches('/').to_string(),
        model: model.trim().to_string(),
        api_key_ref: key_ref.clone(),
        no_embedding,
    };
    match s.providers.iter_mut().find(|p| p.name == name) {
        Some(p) => *p = cfg,
        None => s.providers.push(cfg),
    }
    if let Err(e) = s.save(&core.data.settings_path()) {
        // settings 落盘失败时回滚刚写入的 key——尽力保持「凭据库无孤儿」（评审修复）
        if wrote_key {
            let _ = core.secrets.delete(&key_ref);
        }
        return Err(err(e));
    }
    Ok(())
}

#[tauri::command]
pub async fn delete_provider(state: State<'_, AppState>, name: String) -> CmdResult<()> {
    let core = state.core.clone();
    let mut s = core.settings.lock().unwrap();
    s.providers.retain(|p| p.name != name);
    // 清掉引用该 provider 的绑定（防悬挂）——逐字段展开，规避 borrow checker 限制
    if s.task_models.qa.as_ref().is_some_and(|m| m.provider == name) {
        s.task_models.qa = None;
    }
    if s.task_models.summary.as_ref().is_some_and(|m| m.provider == name) {
        s.task_models.summary = None;
    }
    if s.task_models.tagging.as_ref().is_some_and(|m| m.provider == name) {
        s.task_models.tagging = None;
    }
    if s.task_models.embed.as_ref().is_some_and(|m| m.provider == name) {
        s.task_models.embed = None;
    }
    if let Err(e) = core.secrets.delete(&format!("provider/{name}")) {
        // 删除失败留日志：settings 引用已清，凭据库残留孤儿条目可手动清理（评审修复）
        tracing::warn!(provider = %name, "删除 keyring 条目失败（孤儿凭据残留）: {e:#}");
    }
    s.save(&core.data.settings_path()).map_err(err)
}

#[tauri::command]
pub async fn apply_preset(state: State<'_, AppState>, preset: String) -> CmdResult<()> {
    let cfg = match preset.as_str() {
        "dashscope" => dashscope_preset(),
        "deepseek" => deepseek_preset(),
        other => return Err(format!("未知预设: {other}")),
    };
    let core = state.core.clone();
    let mut s = core.settings.lock().unwrap();
    match s.providers.iter_mut().find(|p| p.name == cfg.name) {
        Some(p) => {
            // 覆盖端点与默认模型，不动 key
            p.base_url = cfg.base_url;
            p.model = cfg.model;
            p.no_embedding = cfg.no_embedding;
        }
        None => s.providers.push(cfg),
    }
    s.save(&core.data.settings_path()).map_err(err)
}

#[tauri::command]
pub async fn test_provider_connectivity(
    state: State<'_, AppState>,
    name: String,
) -> CmdResult<ConnectivityReport> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let s = core.settings.lock().unwrap().clone(); // 快照后释放锁再联网
        test_provider(&core.llm, &s, core.secrets.as_ref(), &name).map_err(err)
    })
    .await
    .map_err(err)?
}

#[tauri::command]
pub async fn set_task_models(
    state: State<'_, AppState>,
    task_models: TaskModels,
) -> CmdResult<()> {
    let core = state.core.clone();
    let mut s = core.settings.lock().unwrap();
    s.task_models = task_models;
    s.save(&core.data.settings_path()).map_err(err)
}

#[tauri::command]
pub async fn set_embedding_dim(state: State<'_, AppState>, dim: u32) -> CmdResult<()> {
    if !(64..=4096).contains(&dim) {
        return Err("维度需在 64..=4096".into());
    }
    let core = state.core.clone();
    let mut s = core.settings.lock().unwrap();
    s.embedding_dim = dim;
    s.save(&core.data.settings_path()).map_err(err)
    // 注意：仅保存设置；索引重建在 start_reembed 的 ensure_ready 中发生（A9）
}

#[derive(Serialize)]
pub struct OfflineToggleResult {
    pub offline: bool,
    pub resumed_jobs: usize,
    pub reenqueued_docs: usize,
}

/// 离线开关（FR-604）。关闭离线时恢复挂起任务并补全 embed 缺漏。
#[tauri::command]
pub async fn set_offline(
    state: State<'_, AppState>,
    offline: bool,
) -> CmdResult<OfflineToggleResult> {
    let core = state.core.clone();
    {
        let mut s = core.settings.lock().unwrap();
        s.offline = offline;
        s.save(&core.data.settings_path()).map_err(err)?;
    }
    let (resumed, reenq) = if offline {
        (0, 0)
    } else {
        (
            jobs::resume_paused(&core.db).map_err(err)?,
            pipeline::reenqueue_pending_embeds(&core.db).map_err(err)?,
        )
    };
    Ok(OfflineToggleResult { offline, resumed_jobs: resumed, reenqueued_docs: reenq })
}

#[tauri::command]
pub async fn estimate_reembed(
    state: State<'_, AppState>,
) -> CmdResult<reembed::ReembedEstimate> {
    reembed::estimate(&state.core.db).map_err(err)
}

#[derive(Serialize)]
pub struct StartReembedResult {
    pub job_id: Option<i64>, // None = 已有活跃 reembed
}

#[tauri::command]
pub async fn start_reembed(state: State<'_, AppState>) -> CmdResult<StartReembedResult> {
    Ok(StartReembedResult {
        job_id: reembed::enqueue_reembed(&state.core.db).map_err(err)?,
    })
}

/// 统一检索入口（取代 M1 的 search_fts）。语义/混合在 spawn_blocking（含网络）。
#[tauri::command]
pub async fn search_docs(
    state: State<'_, AppState>,
    query: String,
    mode: SearchMode,
    filters: SearchFilters,
) -> CmdResult<SearchOutput> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let embed = |q: &str| -> Result<Vec<f32>, LlmError> {
            let (resolved, dim) = {
                let s = core.settings.lock().unwrap();
                let r = router::resolve(&s, core.secrets.as_ref(), LlmTask::Embed)?;
                (r, s.embedding_dim)
            };
            // 键含维度：同模型改维后旧向量复用会 KNN 维度失配（评审实证），键失配自然杜绝
            let cache_key = format!("{}|{dim}|{q}", resolved.model);
            if let Some(v) = core.query_cache.get(&cache_key) {
                return Ok(v);
            }
            let v = core
                .llm
                .embed(&resolved, &[q.to_string()])?
                .into_iter()
                .next()
                .ok_or_else(|| LlmError::Decode("空向量".into()))?;
            core.query_cache.put(cache_key, v.clone());
            Ok(v)
        };
        hybrid::search(
            &core.db,
            core.vec_index.as_ref(),
            &embed,
            &query,
            mode,
            &filters,
            20,
        )
        .map_err(err)
    })
    .await
    .map_err(err)?
}

#[derive(Serialize)]
pub struct PrivacyRow {
    pub task: String,
    pub provider: Option<String>,
    pub base_url: Option<String>,
    pub payload_desc: String,
}

#[derive(Serialize)]
pub struct UsageView {
    pub task: String,
    pub model: String,
    pub calls: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    /// 模型不在价格表 → None（UI 显示 —）
    pub cost_estimate: Option<f64>,
}

#[derive(Serialize)]
pub struct UsageSummary {
    pub rows: Vec<UsageView>,
    /// 仅累计有价格的行
    pub total_cost: f64,
    /// 有几行因缺价格未计入总额
    pub unpriced_rows: usize,
}

/// 用量统计（NFR-5）。days = 正向回溯天数；None=全部历史；Some(0) 等价「过去 0 天」→空
///（UI 以 0 哨兵映射 null，不会传 Some(0)）。口径：含重试重复计费的上界估算。
#[tauri::command]
pub async fn usage_stats(
    state: State<'_, AppState>,
    days: Option<u32>,
) -> CmdResult<UsageSummary> {
    let core = state.core.clone();
    let since = days.map(|d| jobs::now_ms() - (d as i64) * 86_400_000);
    let rows = mem1_core::llm::usage_stats(&core.db, since).map_err(err)?;
    let prices = core.settings.lock().unwrap().price_table.clone();
    let mut total = 0f64;
    let mut unpriced = 0usize;
    let views = rows
        .into_iter()
        .map(|r| {
            let cost = prices.get(&r.model).map(|p| {
                r.prompt_tokens as f64 / 1e6 * p.prompt_per_1m
                    + r.completion_tokens as f64 / 1e6 * p.completion_per_1m
            });
            match cost {
                Some(c) => total += c,
                None => unpriced += 1,
            }
            UsageView {
                task: r.task,
                model: r.model,
                calls: r.calls,
                prompt_tokens: r.prompt_tokens,
                completion_tokens: r.completion_tokens,
                cost_estimate: cost,
            }
        })
        .collect();
    Ok(UsageSummary { rows: views, total_cost: total, unpriced_rows: unpriced })
}

/// 隐私面板数据（FR-604/NFR-1）：实时来自任务映射，非硬编码文案。
#[tauri::command]
pub async fn privacy_manifest(state: State<'_, AppState>) -> CmdResult<Vec<PrivacyRow>> {
    let core = state.core.clone();
    let s = core.settings.lock().unwrap();
    let find = |b: &Option<ModelBinding>| -> (Option<String>, Option<String>) {
        match b {
            None => (None, None),
            Some(m) => (
                Some(m.provider.clone()),
                s.providers
                    .iter()
                    .find(|p| p.name == m.provider)
                    .map(|p| p.base_url.clone()),
            ),
        }
    };
    let rows = [
        ("embed（摄取/检索向量化）", &s.task_models.embed, "文档分块文本、搜索查询词"),
        ("qa（问答，M3）", &s.task_models.qa, "问题与命中片段上下文"),
        ("summary（摘要，M3）", &s.task_models.summary, "文档正文片段"),
        ("tagging（建议标签，M3）", &s.task_models.tagging, "文档正文片段"),
    ]
    .into_iter()
    .map(|(task, b, desc)| {
        let (provider, base_url) = find(b);
        PrivacyRow {
            task: task.to_string(),
            provider,
            base_url,
            payload_desc: desc.to_string(),
        }
    })
    .collect();
    Ok(rows)
}

