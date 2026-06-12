use crate::db::{documents, Db};
use crate::ingest::{attachments, chunker, parser, tokenize};
use crate::jobs::{self, runner::Handler};
use crate::paths::DataDir;
use anyhow::{Context as _, Result};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use crate::search::vector::VectorIndex as _;

/// embed 阶段标记常量——reenqueue 谓词与生成处必须字面同步，集中定义防失配
pub mod embed_marker {
    pub const OK: &str = "ok";
    pub const OFFLINE: &str = "offline";
    pub const UNCONFIGURED: &str = "unconfigured";
    pub const FAILED_PREFIX: &str = "failed: ";
    pub fn failed(msg: &str) -> String {
        format!("{FAILED_PREFIX}{msg}")
    }
}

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
    // 保留 hash 供并发竞态分支使用（insert_upload 会 move NewUpload）
    let hash_clone = stored.hash.clone();
    let doc_id = match documents::insert_upload(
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
    ) {
        Ok(id) => id,
        Err(e) => {
            // 并发同内容上传的窄竞态：UNIQUE(content_hash) 让后到者失败——转判重
            if let Some(existing) = documents::find_by_hash(db, &hash_clone)? {
                return Ok(UploadResult::Duplicate { existing_doc_id: existing });
            }
            return Err(e);
        }
    };
    jobs::enqueue(db, "ingest", &serde_json::json!({ "doc_id": doc_id }))?;
    Ok(UploadResult::Queued { doc_id })
}

/// 该文档是否已有未终态的 ingest job（防双重入队——retry 按钮与自动重试并存场景）。
fn has_active_ingest_job(db: &Db, doc_id: i64) -> Result<bool> {
    db.read(move |c| {
        let n: i64 = c.query_row(
            "SELECT count(*) FROM jobs
             WHERE kind='ingest' AND status IN ('queued','running')
               AND json_extract(payload, '$.doc_id') = ?1",
            [doc_id],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    })
}

/// 手动重试（M1 = 全量重跑；按阶段重试待 M2 非致命阶段出现后实装）。
/// upload_one 创建新文档时必然无旧 job，无需活跃 job 守卫，仅 retry 需要。
pub fn retry(db: &Db, doc_id: i64) -> Result<()> {
    if has_active_ingest_job(db, doc_id)? {
        // 已在排队/执行中，重复触发是 no-op（防状态抖动与重复全量摄取）
        return Ok(());
    }
    set_status(db, doc_id, "queued")?;
    jobs::enqueue(db, "ingest", &serde_json::json!({ "doc_id": doc_id }))?;
    Ok(())
}

/// ingest 任务 handler（注册 kind = "ingest"）。
/// M2 阶段链：parse → chunk → fts → embed（非致命三态）。
pub fn ingest_handler(core: Arc<crate::app::AppCore>) -> Handler {
    Arc::new(move |ctx, job| {
        let payload: serde_json::Value = serde_json::from_str(&job.payload)?;
        let doc_id = payload["doc_id"]
            .as_i64()
            .context("ingest payload 缺少 doc_id")?;
        let data = core.data.clone();
        run_ingest(&ctx.db, &data, doc_id, &core)
    })
}

fn run_ingest(db: &Db, data: &DataDir, doc_id: i64, core: &crate::app::AppCore) -> Result<()> {
    set_status(db, doc_id, "processing")?;
    // 重跑前清空 stages：防止重试失败时残留旧的 ok 阶段误导 UI
    db.write(move |c| {
        c.execute("UPDATE documents SET stages='{}' WHERE id=?1", [doc_id])?;
        Ok(())
    })?;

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

    // —— embed（M2：非致命；离线/未配置走 partial/ready 标记）——
    match stage_embed(core, doc_id) {
        Ok(()) => {
            set_stage(db, doc_id, "embed", embed_marker::OK)?;
        }
        Err(e) => {
            // 三态口径（全局约定）：offline=临时故障→partial；
            // unconfigured=用户选择→ready 不降级；其余失败→partial
            let (marker, status) = match e.downcast_ref::<crate::llm::LlmError>() {
                Some(crate::llm::LlmError::Offline) => (embed_marker::OFFLINE.to_string(), "partial"),
                Some(crate::llm::LlmError::MissingBinding(_)) => {
                    (embed_marker::UNCONFIGURED.to_string(), "ready")
                }
                _ => {
                    let msg: String = format!("{e:#}").chars().take(300).collect();
                    (embed_marker::failed(&msg), "partial")
                }
            };
            set_stage(db, doc_id, "embed", &marker)?;
            set_status(db, doc_id, status)?;
            tracing::warn!(doc_id, marker, "embed 阶段未完成（文档保持可检索）");
            return Ok(()); // 非致命：job 正常结束，client 内已重试
        }
    }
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
        // 防孤儿向量（M2-5 契约）+ 原子性（M2-6 评审修复）：
        // 在同一事务内先清旧向量再换 chunks——事务失败整体回滚，
        // 旧向量与旧 chunk 同存亡，不再出现「向量已删而 chunk 尚在」半完成态。
        let vec_table_exists: i64 = tx.query_row(
            "SELECT count(*) FROM sqlite_master WHERE name='vec_chunks'",
            [],
            |r| r.get(0),
        )?;
        if vec_table_exists > 0 {
            let old_ids: Vec<i64> = {
                let mut stmt = tx.prepare("SELECT id FROM chunks WHERE doc_id = ?1")?;
                stmt.query_map([doc_id], |r| r.get(0))?
                    .collect::<std::result::Result<Vec<_>, _>>()?
            };
            let mut del = tx.prepare("DELETE FROM vec_chunks WHERE chunk_id = ?1")?;
            for id in &old_ids {
                del.execute([id])?;
            }
        }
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

fn stage_embed(core: &crate::app::AppCore, doc_id: i64) -> Result<()> {
    use crate::llm::{router, LlmTask};

    let (resolved, dim) = {
        let settings = core.settings.lock().unwrap();
        let r = router::resolve(&settings, core.secrets.as_ref(), LlmTask::Embed)?;
        (r, settings.embedding_dim)
    }; // 锁在网络调用前释放

    core.vec_index.ensure_ready(dim)?;
    let chunks: Vec<(i64, String)> = core.db.read(move |c| {
        let mut stmt =
            c.prepare("SELECT id, text FROM chunks WHERE doc_id = ?1 ORDER BY seq")?;
        let v = stmt
            .query_map([doc_id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(v)
    })?;
    anyhow::ensure!(!chunks.is_empty(), "无 chunk 可向量化");
    let texts: Vec<String> = chunks.iter().map(|(_, t)| t.clone()).collect();
    let vecs = core.llm.embed(&resolved, &texts)?;
    let items: Vec<(i64, Vec<f32>)> =
        chunks.iter().map(|(id, _)| *id).zip(vecs).collect();
    core.vec_index.upsert_doc(doc_id, &items)?;
    Ok(())
}

/// 离线/未配置/瞬态失败期间落 partial 的文档批量重新入队（恢复在线/完成配置后调用，§11.3 实装口径）。
/// 覆盖三类缺漏：离线、未配置、瞬态失败（failed: 前缀的 partial）——retry 幂等且有活跃守卫，扩大范围无害。
pub fn reenqueue_pending_embeds(db: &Db) -> Result<usize> {
    let offline_marker = embed_marker::OFFLINE;
    let unconfigured_marker = embed_marker::UNCONFIGURED;
    let failed_prefix_pattern = format!("{}%", embed_marker::FAILED_PREFIX);
    let pending: Vec<i64> = db.read(move |c| {
        let mut stmt = c.prepare(
            "SELECT id FROM documents
             WHERE json_extract(stages, '$.embed') IN (?1, ?2)
                OR (status = 'partial'
                    AND json_extract(stages, '$.embed') LIKE ?3)",
        )?;
        let v = stmt
            .query_map(rusqlite::params![offline_marker, unconfigured_marker, failed_prefix_pattern], |r| r.get(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(v)
    })?;
    let mut n = 0;
    for doc_id in pending {
        retry(db, doc_id)?; // 含活跃 job 守卫
        n += 1;
    }
    Ok(n)
}

/// 致命阶段失败：记录阶段错误 + 文档置 failed，向 job 框架返回 Err（触发退避重试）。
/// 错误信息按**字符数**截断而非字节数：String::truncate(n) 要求 n 落在 char 边界，
/// 中文/日文等多字节路径下字节 500 几乎必然落在字符中间 → panic → set_status(failed)
/// 永远不执行 → 文档卡死 processing。chars().take(300) 不可能 panic。
fn fail_stage(db: &Db, doc_id: i64, stage: &str, e: anyhow::Error) -> Result<()> {
    let msg: String = format!("{e:#}").chars().take(300).collect();
    set_stage(db, doc_id, stage, &format!("failed: {msg}"))?;
    set_status(db, doc_id, "failed")?;
    Err(e.context(format!("摄取阶段 {stage} 失败 (doc {doc_id})")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Db;

    #[test]
    fn fail_stage_handles_long_chinese_error_without_panic() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("k.db")).unwrap();
        let doc_id = db
            .write(|c| {
                c.execute(
                    "INSERT INTO documents(source, title, uploaded_at, created_at, updated_at)
                     VALUES ('upload', 'x', 0, 0, 0)",
                    [],
                )?;
                Ok(c.last_insert_rowid())
            })
            .unwrap();
        // 远超 500 字节的纯中文错误——旧实现 truncate(500) 必 panic
        let e = anyhow::anyhow!("解析失败：{}", "损坏的扫描件路径段。".repeat(80));
        let r = fail_stage(&db, doc_id, "parse", e);
        assert!(r.is_err(), "fail_stage 应返回 Err 触发重试");
        let doc = crate::db::documents::get(&db, doc_id).unwrap();
        assert_eq!(doc.status, "failed", "文档必须落入 failed 而非卡死 processing");
        let stages: serde_json::Value = serde_json::from_str(&doc.stages).unwrap();
        assert!(stages["parse"].as_str().unwrap().starts_with("failed:"));
    }
}
