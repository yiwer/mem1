use crate::AppState;
use mem1_core::db::documents::{self, DateDim, DocFilters, DocListItem, Document};
use mem1_core::db::tags::{self, DocTag, TagCount};
use mem1_core::ingest::pipeline::{self, UploadOutcome};
use mem1_core::search::fts::{self, DocGroup, SearchFilters};
use serde::Serialize;
use std::path::PathBuf;
use tauri::State;

type CmdResult<T> = Result<T, String>;

fn err(e: impl std::fmt::Display) -> String {
    format!("{e:#}")
}

/// 上传（对话框选择或拖拽都汇聚到这里）。同步阻塞部分为毫秒级 IO + 哈希，
/// 放 async 命令线程即可（不占主线程）。
#[tauri::command]
pub async fn upload_files(
    state: State<'_, AppState>,
    paths: Vec<String>,
) -> CmdResult<Vec<UploadOutcome>> {
    let core = state.core.clone();
    let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    Ok(pipeline::upload_files(&core.db, &core.data, &paths))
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

#[tauri::command]
pub async fn search_fts(
    state: State<'_, AppState>,
    query: String,
    filters: SearchFilters,
) -> CmdResult<Vec<DocGroup>> {
    fts::search(&state.core.db, &query, &filters, 20).map_err(err)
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
    state
        .core
        .db
        .read(|c| {
            let mut stmt = c.prepare(
                "SELECT j.id, j.payload, j.status, j.attempts, j.error, j.updated_at
                 FROM jobs j WHERE j.kind = 'ingest'
                 ORDER BY j.id DESC LIMIT ?1",
            )?;
            let rows = stmt
                .query_map([limit as i64], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, u32>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, i64>(5)?,
                    ))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            let mut out = vec![];
            for (job_id, payload, status, attempts, error, updated_at) in rows {
                let doc_id = serde_json::from_str::<serde_json::Value>(&payload)
                    .ok()
                    .and_then(|v| v["doc_id"].as_i64());
                let doc_title = match doc_id {
                    Some(id) => c
                        .query_row(
                            "SELECT title FROM documents WHERE id=?1",
                            [id],
                            |r| r.get(0),
                        )
                        .ok(),
                    None => None,
                };
                out.push(IngestJobRow {
                    job_id,
                    doc_id,
                    doc_title,
                    status,
                    attempts,
                    error,
                    updated_at,
                });
            }
            Ok(out)
        })
        .map_err(err)
}

#[tauri::command]
pub async fn retry_ingest(state: State<'_, AppState>, doc_id: i64) -> CmdResult<()> {
    pipeline::retry(&state.core.db, doc_id).map_err(err)
}
