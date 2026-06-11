use crate::db::{documents, Db};
use crate::ingest::{attachments, chunker, parser, tokenize};
use crate::jobs::{self, runner::Handler};
use crate::paths::DataDir;
use anyhow::{Context as _, Result};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, Serialize)]
pub struct UploadOutcome {
    pub file: String,
    pub result: UploadResult,
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UploadResult {
    Queued { doc_id: i64 },
    Duplicate { existing_doc_id: i64 },
    Error { message: String },
}

/// 上传入口（FR-101/106）：逐文件 哈希→判重→落附件→建档→入队。
/// 单文件失败不影响其余文件。
pub fn upload_files(db: &Db, data: &DataDir, paths: &[PathBuf]) -> Vec<UploadOutcome> {
    paths
        .iter()
        .map(|p| UploadOutcome {
            file: p.display().to_string(),
            result: upload_one(db, data, p).unwrap_or_else(|e| UploadResult::Error {
                message: format!("{e:#}"),
            }),
        })
        .collect()
}

fn upload_one(db: &Db, data: &DataDir, src: &Path) -> Result<UploadResult> {
    let ext = src
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if !parser::SUPPORTED_EXTS.contains(&ext.as_str()) {
        anyhow::bail!("不支持的格式: .{ext}（支持 md/txt/pdf/docx）");
    }
    let stored = attachments::store(data, src)?;
    if let Some(existing) = documents::find_by_hash(db, &stored.hash)? {
        return Ok(UploadResult::Duplicate { existing_doc_id: existing });
    }
    let file_name = src
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "未命名".into());
    let title = src
        .file_stem()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| file_name.clone());
    let doc_id = documents::insert_upload(
        db,
        documents::NewUpload {
            title,
            file_name,
            file_ext: ext,
            content_hash: stored.hash,
            attachment_path: stored.rel_path,
            file_created_at: stored.file_created_at,
            uploaded_at: jobs::now_ms(),
        },
    )?;
    jobs::enqueue(db, "ingest", &serde_json::json!({ "doc_id": doc_id }))?;
    Ok(UploadResult::Queued { doc_id })
}

/// 手动重试（M1 = 全量重跑；按阶段重试待 M2 非致命阶段出现后实装）。
pub fn retry(db: &Db, doc_id: i64) -> Result<()> {
    set_status(db, doc_id, "queued")?;
    jobs::enqueue(db, "ingest", &serde_json::json!({ "doc_id": doc_id }))?;
    Ok(())
}

/// ingest 任务 handler（注册 kind = "ingest"）。
/// M1 阶段链：parse → chunk → fts，全部致命（失败 → failed + job 重试退避）。
pub fn ingest_handler(data: DataDir) -> Handler {
    Arc::new(move |ctx, job| {
        let payload: serde_json::Value = serde_json::from_str(&job.payload)?;
        let doc_id = payload["doc_id"]
            .as_i64()
            .context("ingest payload 缺少 doc_id")?;
        run_ingest(&ctx.db, &data, doc_id)
    })
}

fn run_ingest(db: &Db, data: &DataDir, doc_id: i64) -> Result<()> {
    set_status(db, doc_id, "processing")?;

    // —— parse ——
    let text = match stage_parse(db, data, doc_id) {
        Ok(t) => {
            set_stage(db, doc_id, "parse", "ok")?;
            t
        }
        Err(e) => return fail_stage(db, doc_id, "parse", e),
    };
    // —— chunk ——
    if let Err(e) = stage_chunk(db, doc_id, &text) {
        return fail_stage(db, doc_id, "chunk", e);
    }
    set_stage(db, doc_id, "chunk", "ok")?;
    // —— fts（影子表由触发器同步，此处校验非空文档确有索引行）——
    if let Err(e) = stage_fts_verify(db, doc_id) {
        return fail_stage(db, doc_id, "fts", e);
    }
    set_stage(db, doc_id, "fts", "ok")?;

    set_status(db, doc_id, "ready")?;
    tracing::info!(doc_id, "摄取完成");
    Ok(())
}

fn stage_parse(db: &Db, data: &DataDir, doc_id: i64) -> Result<String> {
    let doc = documents::get(db, doc_id)?;
    let rel = doc.attachment_path.context("文档无附件路径")?;
    let ext = doc.file_ext.unwrap_or_default();
    let parsed = parser::parse_file(&data.root().join(&rel), &ext)?;
    let text = parsed.text;
    let title_guess = parsed.title_guess;
    let t2 = text.clone();
    db.write(move |c| {
        c.execute(
            "UPDATE documents SET text = ?2 WHERE id = ?1",
            rusqlite::params![doc_id, t2],
        )?;
        if let Some(t) = &title_guess {
            c.execute(
                "UPDATE documents SET title = ?2 WHERE id = ?1",
                rusqlite::params![doc_id, t],
            )?;
        }
        Ok(())
    })?;
    Ok(text)
}

fn stage_chunk(db: &Db, doc_id: i64, text: &str) -> Result<()> {
    let pieces = chunker::chunk(text);
    anyhow::ensure!(!pieces.is_empty(), "正文为空，无可索引内容");
    db.write(move |c| {
        let tx = c.transaction()?;
        tx.execute("DELETE FROM chunks WHERE doc_id = ?1", [doc_id])?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO chunks(doc_id, seq, text, fts_tokens, char_start, char_end)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for p in &pieces {
                stmt.execute(rusqlite::params![
                    doc_id,
                    p.seq,
                    p.text,
                    tokenize::fts_tokens(&p.text),
                    p.char_start,
                    p.char_end
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    })
}

fn stage_fts_verify(db: &Db, doc_id: i64) -> Result<()> {
    let n: i64 = db.read(|c| {
        Ok(c.query_row(
            "SELECT count(*) FROM chunks WHERE doc_id = ?1 AND fts_tokens <> ''",
            [doc_id],
            |r| r.get(0),
        )?)
    })?;
    anyhow::ensure!(n > 0, "FTS 索引为空（分词结果异常）");
    Ok(())
}

fn set_status(db: &Db, doc_id: i64, status: &str) -> Result<()> {
    let status = status.to_string();
    db.write(move |c| {
        c.execute(
            "UPDATE documents SET status = ?2, updated_at = ?3 WHERE id = ?1",
            rusqlite::params![doc_id, status, jobs::now_ms()],
        )?;
        Ok(())
    })
}

/// stages JSON 合并写入（值 "ok" 或 "failed: <截断的原因>"）。
fn set_stage(db: &Db, doc_id: i64, stage: &str, value: &str) -> Result<()> {
    let (stage, value) = (stage.to_string(), value.to_string());
    db.write(move |c| {
        let cur: String =
            c.query_row("SELECT stages FROM documents WHERE id = ?1", [doc_id], |r| r.get(0))?;
        let mut v: serde_json::Value =
            serde_json::from_str(&cur).unwrap_or_else(|_| serde_json::json!({}));
        v[&stage] = serde_json::Value::String(value.clone());
        c.execute(
            "UPDATE documents SET stages = ?2 WHERE id = ?1",
            rusqlite::params![doc_id, v.to_string()],
        )?;
        Ok(())
    })
}

/// 致命阶段失败：记录阶段错误 + 文档置 failed，向 job 框架返回 Err（触发退避重试）。
fn fail_stage(db: &Db, doc_id: i64, stage: &str, e: anyhow::Error) -> Result<()> {
    let mut msg = format!("{e:#}");
    msg.truncate(500);
    set_stage(db, doc_id, stage, &format!("failed: {msg}"))?;
    set_status(db, doc_id, "failed")?;
    Err(e.context(format!("摄取阶段 {stage} 失败 (doc {doc_id})")))
}
