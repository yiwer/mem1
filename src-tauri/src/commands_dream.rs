use crate::AppState;
use mem1_core::dream::contradiction::{self, ContradictionEstimate, ContradictionPair};
use mem1_core::dream::dedup::{self, DedupPair};
use mem1_core::dream::entity::{self, DocEntitySuggestion, EntityEstimate, RelationSuggestion};
use mem1_core::dream::rollback::{self, RollbackOutcome};
use mem1_core::dream::summary::{self, Period, SummaryEstimate};
use mem1_core::dream::{self, estimate::DreamEstimate, report::{DocSuggestion, DreamRunRow, SummaryRow}};
use tauri::State;

type CmdResult<T> = Result<T, String>;
fn err(e: impl std::fmt::Display) -> String { format!("{e:#}") }

/// 估费（缺口数 + token/费用预估，供确认弹窗）。
#[tauri::command]
pub async fn dream_estimate(state: State<'_, AppState>) -> CmdResult<DreamEstimate> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let s = core.settings.lock().unwrap().clone();
        dream::estimate::estimate(&core.db, &s)
    })
    .await
    .map_err(err)?
    .map_err(err)
}

/// 入队 dream run（已有活跃 → None）。
#[tauri::command]
pub async fn dream_run(state: State<'_, AppState>) -> CmdResult<Option<i64>> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || dream::enqueue_dream(&core.db))
        .await
        .map_err(err)?
        .map_err(err)
}

/// run 历史（最近 limit 条）。
#[tauri::command]
pub async fn dream_runs_list(state: State<'_, AppState>, limit: u32) -> CmdResult<Vec<DreamRunRow>> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || dream::report::list_runs(&core.db, limit))
        .await
        .map_err(err)?
        .map_err(err)
}

/// 某 run 报告：有新建议的文档。
#[tauri::command]
pub async fn dream_run_detail(state: State<'_, AppState>, run_id: i64) -> CmdResult<Vec<DocSuggestion>> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || dream::report::run_detail(&core.db, run_id))
        .await
        .map_err(err)?
        .map_err(err)
}

/// 周期回顾估费（窗口文档数 + token/费用预估，供确认弹窗）。
#[tauri::command]
pub async fn summary_estimate(state: State<'_, AppState>, period: Period) -> CmdResult<SummaryEstimate> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let s = core.settings.lock().unwrap().clone();
        summary::estimate_summary(&core.db, period, &s)
    })
    .await
    .map_err(err)?
    .map_err(err)
}

/// 入队周期回顾 run（已有活跃 → None）。label 为前端按本地时区算好的日期范围。
#[tauri::command]
pub async fn summary_run(state: State<'_, AppState>, period: Period, label: String) -> CmdResult<Option<i64>> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || summary::enqueue_summary(&core.db, period, &label))
        .await
        .map_err(err)?
        .map_err(err)
}

/// 周期回顾历史（最近 limit 条）。
#[tauri::command]
pub async fn summary_list(state: State<'_, AppState>, limit: u32) -> CmdResult<Vec<SummaryRow>> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || mem1_core::dream::report::list_summaries(&core.db, limit))
        .await
        .map_err(err)?
        .map_err(err)
}

/// 取消运行中/排队中的 dream run：置取消位（运行中的打标 run 在下一篇边界停），
/// 并把排队中的 dream/summary job 标 'cancelled'（不再被认领）。
#[tauri::command]
pub async fn dream_cancel(state: State<'_, AppState>) -> CmdResult<()> {
    let core = state.core.clone();
    core.dream_cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    tauri::async_runtime::spawn_blocking(move || {
        core.db.write(|c| {
            c.execute(
                "UPDATE jobs SET status='cancelled', updated_at=?1
                 WHERE kind IN ('dream','dream_summary') AND status='queued'",
                [mem1_core::jobs::now_ms()],
            )?;
            Ok(())
        })
    })
    .await
    .map_err(err)?
    .map_err(err)
}

/// 撤销一条 run 的 AI 产出（打标删窗内 suggested / 摘要删回顾文档）。
#[tauri::command]
pub async fn dream_rollback(state: State<'_, AppState>, run_id: i64) -> CmdResult<RollbackOutcome> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || rollback::rollback_run(&core, run_id))
        .await
        .map_err(err)?
        .map_err(err)
}

/// 入队 dedup run（查找重复；已有活跃 → None）。
#[tauri::command]
pub async fn dedup_run(state: State<'_, AppState>) -> CmdResult<Option<i64>> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || dedup::enqueue_dedup(&core.db))
        .await
        .map_err(err)?
        .map_err(err)
}

/// 待处理的疑似重复对（最近 limit 条）。
#[tauri::command]
pub async fn dedup_list(state: State<'_, AppState>, limit: u32) -> CmdResult<Vec<DedupPair>> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || dedup::list_dedup_suggestions(&core.db, limit))
        .await
        .map_err(err)?
        .map_err(err)
}

/// 「忽略」一对（suggested → dismissed）。
#[tauri::command]
pub async fn dedup_dismiss(state: State<'_, AppState>, id: i64) -> CmdResult<bool> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || dedup::dismiss_dedup(&core.db, id))
        .await
        .map_err(err)?
        .map_err(err)
}

/// 配置 dream 调度（auto_tag 每日打标开关；auto_summary 周期回顾 None/Week/Month）。
#[tauri::command]
pub async fn set_dream_schedule(
    state: State<'_, AppState>,
    auto_tag: bool,
    auto_summary: Option<Period>,
) -> CmdResult<()> {
    let core = state.core.clone();
    let mut s = core.settings.lock().unwrap();
    s.dream_auto_tag = auto_tag;
    s.dream_auto_summary = auto_summary;
    s.save(&core.data.settings_path()).map_err(err)
}

/// 实体抽取估费。
#[tauri::command]
pub async fn entity_estimate(state: State<'_, AppState>) -> CmdResult<EntityEstimate> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let s = core.settings.lock().unwrap().clone();
        entity::entity_estimate(&core.db, &s)
    })
    .await
    .map_err(err)?
    .map_err(err)
}

/// 入队实体抽取 run（已有活跃 → None）。
#[tauri::command]
pub async fn entity_run(state: State<'_, AppState>) -> CmdResult<Option<i64>> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || entity::enqueue_entity(&core.db))
        .await
        .map_err(err)?
        .map_err(err)
}

/// 待确认实体（按文档分组）。
#[tauri::command]
pub async fn entity_list(state: State<'_, AppState>, limit: u32) -> CmdResult<Vec<DocEntitySuggestion>> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || entity::list_entity_suggestions(&core.db, limit))
        .await
        .map_err(err)?
        .map_err(err)
}

/// 待确认关系。
#[tauri::command]
pub async fn relation_list(state: State<'_, AppState>, limit: u32) -> CmdResult<Vec<RelationSuggestion>> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || entity::list_relation_suggestions(&core.db, limit))
        .await
        .map_err(err)?
        .map_err(err)
}

/// 裁决实体建议。
#[tauri::command]
pub async fn entity_resolve(state: State<'_, AppState>, doc_id: i64, entity_id: i64, accept: bool) -> CmdResult<bool> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || entity::resolve_entity_suggestion(&core.db, doc_id, entity_id, accept))
        .await
        .map_err(err)?
        .map_err(err)
}

/// 裁决关系建议。
#[tauri::command]
pub async fn relation_resolve(state: State<'_, AppState>, rel_id: i64, accept: bool) -> CmdResult<bool> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || entity::resolve_relation_suggestion(&core.db, rel_id, accept))
        .await
        .map_err(err)?
        .map_err(err)
}

/// 矛盾检测估费。
#[tauri::command]
pub async fn contradiction_estimate(state: State<'_, AppState>) -> CmdResult<ContradictionEstimate> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let s = core.settings.lock().unwrap().clone();
        contradiction::contradiction_estimate(&core.db, &s)
    })
    .await
    .map_err(err)?
    .map_err(err)
}

/// 入队矛盾检测 run（已有活跃 → None）。
#[tauri::command]
pub async fn contradiction_run(state: State<'_, AppState>) -> CmdResult<Option<i64>> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || contradiction::enqueue_contradiction(&core.db))
        .await
        .map_err(err)?
        .map_err(err)
}

/// 待处理矛盾对。
#[tauri::command]
pub async fn contradiction_list(state: State<'_, AppState>, limit: u32) -> CmdResult<Vec<ContradictionPair>> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || contradiction::list_contradictions(&core.db, limit))
        .await
        .map_err(err)?
        .map_err(err)
}

/// 忽略一对矛盾建议。
#[tauri::command]
pub async fn contradiction_dismiss(state: State<'_, AppState>, id: i64) -> CmdResult<bool> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || contradiction::dismiss_contradiction(&core.db, id))
        .await
        .map_err(err)?
        .map_err(err)
}
