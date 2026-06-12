use crate::AppState;
use mem1_core::db::documents::{self, DateDim, DocFilters, DocListItem, Document};
use mem1_core::db::tags::{self, DocTag, TagCount};
use mem1_core::ingest::pipeline::{self, UploadOutcome};
use serde::Serialize;
use std::path::PathBuf;
use tauri::State;

type CmdResult<T> = Result<T, String>;

fn err(e: impl std::fmt::Display) -> String {
    format!("{e:#}")
}

/// 上传（对话框选择或拖拽都汇聚到这里）。
/// 全文件读取 + blake3 哈希是真阻塞 IO（大 PDF × 批量可达秒级）——
/// 必须走 spawn_blocking，不得占用 tokio async worker（评审修复）。
/// 注意：本命令恒返回 Ok——单文件失败封装在 UploadOutcome.result 里
///（部分成功语义），前端按 result.kind 逐文件提示。
#[tauri::command]
pub async fn upload_files(
    state: State<'_, AppState>,
    paths: Vec<String>,
) -> CmdResult<Vec<UploadOutcome>> {
    let core = state.core.clone();
    let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    tauri::async_runtime::spawn_blocking(move || {
        pipeline::upload_files(&core.db, &core.data, &paths)
    })
    .await
    .map_err(err)
}

#[derive(Serialize)]
pub struct DocPage {
    pub items: Vec<DocListItem>,
    pub total: i64,
}

#[tauri::command]
pub async fn list_documents(
    state: State<'_, AppState>,
    dim: DateDim,
    filters: DocFilters,
    page: u32,
    page_size: u32,
) -> CmdResult<DocPage> {
    // 命令面防御：前端固定 20，但任意调用方传巨值会让 LIMIT 全表返回
    let page_size = page_size.min(200);
    let (items, total) =
        documents::list(&state.core.db, dim, &filters, page, page_size).map_err(err)?;
    Ok(DocPage { items, total })
}

#[derive(Serialize)]
pub struct DocDetail {
    #[serde(flatten)]
    pub doc: Document,
    pub tags: Vec<DocTag>,
}

#[tauri::command]
pub async fn get_document(state: State<'_, AppState>, id: i64) -> CmdResult<DocDetail> {
    let doc = documents::get(&state.core.db, id).map_err(err)?;
    let tags = tags::tags_of_doc(&state.core.db, id).map_err(err)?;
    Ok(DocDetail { doc, tags })
}

#[tauri::command]
pub async fn set_document_meta(
    state: State<'_, AppState>,
    id: i64,
    title: String,
    content_date: Option<String>,
    note: Option<String>,
) -> CmdResult<()> {
    documents::set_meta(
        &state.core.db,
        id,
        &title,
        content_date.as_deref(),
        note.as_deref(),
    )
    .map_err(err)
}

#[tauri::command]
pub async fn set_user_tags(
    state: State<'_, AppState>,
    id: i64,
    tag_names: Vec<String>,
) -> CmdResult<()> {
    tags::user_set_tags(&state.core.db, id, &tag_names).map_err(err)
}

#[tauri::command]
pub async fn list_all_tags(state: State<'_, AppState>) -> CmdResult<Vec<TagCount>> {
    tags::all_tags(&state.core.db).map_err(err)
}

#[derive(Serialize)]
pub struct IngestJobRow {
    pub job_id: i64,
    pub doc_id: Option<i64>,
    pub doc_title: Option<String>,
    pub status: String,
    pub attempts: u32,
    pub error: Option<String>,
    pub updated_at: i64,
}

/// 任务中心列表：最近 N 条 ingest 任务，关联文档标题。
#[tauri::command]
pub async fn list_ingest_jobs(
    state: State<'_, AppState>,
    limit: u32,
) -> CmdResult<Vec<IngestJobRow>> {
    let limit = limit.min(500);
    state
        .core
        .db
        .read(move |c| {
            // LEFT JOIN + json_extract 一次取齐，避免 N+1 标题查询（评审修复）。
            // 含 reembed：设置页「重建任务已入队（任务中心可见）」承诺由此兑现，
            // reembed 行无 doc_id，UI 文档列显示「—」（M2-9 评审裁决）
            let mut stmt = c.prepare(
                "SELECT j.id, json_extract(j.payload, '$.doc_id'), d.title,
                        j.status, j.attempts, j.error, j.updated_at
                 FROM jobs j
                 LEFT JOIN documents d ON d.id = json_extract(j.payload, '$.doc_id')
                 WHERE j.kind IN ('ingest', 'reembed')
                 ORDER BY j.id DESC LIMIT ?1",
            )?;
            let rows = stmt
                .query_map([limit as i64], |r| {
                    Ok(IngestJobRow {
                        job_id: r.get(0)?,
                        doc_id: r.get(1)?,
                        doc_title: r.get(2)?,
                        status: r.get(3)?,
                        attempts: r.get(4)?,
                        error: r.get(5)?,
                        updated_at: r.get(6)?,
                    })
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .map_err(err)
}

/// 重试摄取。from_stage 缺省 = 全量重跑；"embed"/"tag"/"summary" = 按阶段重试（M3）。
#[tauri::command]
pub async fn retry_ingest(
    state: State<'_, AppState>,
    doc_id: i64,
    from_stage: Option<String>,
) -> CmdResult<()> {
    pipeline::retry_from(&state.core.db, doc_id, from_stage.as_deref()).map_err(err)
}

/// AI 建议标签裁决（FR-104 用户路径）。返回 false = 建议行已不存在（陈旧 UI）。
#[tauri::command]
pub async fn resolve_tag_suggestion(
    state: State<'_, AppState>,
    doc_id: i64,
    tag_id: i64,
    accept: bool,
) -> CmdResult<bool> {
    tags::user_resolve_suggestion(&state.core.db, doc_id, tag_id, accept).map_err(err)
}
