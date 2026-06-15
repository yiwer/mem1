use crate::db::{documents, Db};
use crate::ingest::{attachments, chunker, parser, tokenize};
use crate::jobs::{self, runner::Handler};
use crate::paths::DataDir;
use anyhow::{Context as _, Result};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use crate::search::vector::VectorIndex as _;

/// 非致命软阶段（embed/tag/summary）标记常量——M3 起三阶段共用本命名空间。
/// reenqueue 谓词与生成处必须字面同步，集中定义防失配。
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

/// 软阶段名 → 重试起点合法性校验用
const SOFT_STAGES: [&str; 3] = ["embed", "tag", "summary"];

/// 手动重试。from_stage=None 全量重跑；Some("embed"/"tag"/"summary") 从该软阶段起跑
/// （parse/chunk/fts 与更早的软阶段保留现状，§6.1「按阶段单独重试」）。
pub fn retry_from(db: &Db, doc_id: i64, from_stage: Option<&str>) -> Result<()> {
    if let Some(s) = from_stage {
        anyhow::ensure!(SOFT_STAGES.contains(&s), "不支持的重试起点: {s}（可选 embed/tag/summary）");
        // 前置守卫（M3-5 质量评审）：硬阶段未成功的文档禁止按阶段重试——
        // 部分重跑的 finalize_status 只聚合软阶段，会把 parse 失败档错标
        // ready/partial（掩盖致命失败）。命令层（M3-6）透传任意 from_stage，闸门设在这里。
        let doc = documents::get(db, doc_id)?;
        let stages: serde_json::Value =
            serde_json::from_str(&doc.stages).unwrap_or_else(|_| serde_json::json!({}));
        anyhow::ensure!(
            stages["parse"] == "ok",
            "文档硬阶段未成功（parse={}），请使用全量重试",
            stages["parse"]
        );
    }
    if has_active_ingest_job(db, doc_id)? {
        return Ok(()); // 已在排队/执行中，no-op
    }
    set_status(db, doc_id, "queued")?;
    let payload = match from_stage {
        Some(s) => serde_json::json!({ "doc_id": doc_id, "from_stage": s }),
        None => serde_json::json!({ "doc_id": doc_id }),
    };
    jobs::enqueue(db, "ingest", &payload)?;
    Ok(())
}

/// 全量重跑别名（既有调用方兼容）。
pub fn retry(db: &Db, doc_id: i64) -> Result<()> {
    retry_from(db, doc_id, None)
}

/// ingest 任务 handler（注册 kind = "ingest"）。
/// M3 阶段链：parse → chunk → fts → embed → tag → summary（软阶段非致命三态）。
pub fn ingest_handler(core: Arc<crate::app::AppCore>) -> Handler {
    Arc::new(move |ctx, job| {
        let payload: serde_json::Value = serde_json::from_str(&job.payload)?;
        let doc_id = payload["doc_id"].as_i64().context("ingest payload 缺少 doc_id")?;
        let from_stage = payload["from_stage"].as_str().map(|s| s.to_string());
        let data = core.data.clone();
        run_ingest(&ctx.db, &data, doc_id, &core, from_stage.as_deref())
    })
}

fn run_ingest(
    db: &Db,
    data: &DataDir,
    doc_id: i64,
    core: &crate::app::AppCore,
    from_stage: Option<&str>,
) -> Result<()> {
    set_status(db, doc_id, "processing")?;

    let (text, start_idx) = match from_stage {
        Some(stage) => {
            // 部分重跑：text 从库取（parse 不重跑）；chunks 必须已存在
            let doc = documents::get(db, doc_id)?;
            let text = doc.text.unwrap_or_default();
            let has_chunks: i64 = db.read(move |c| {
                Ok(c.query_row("SELECT count(*) FROM chunks WHERE doc_id=?1", [doc_id], |r| r.get(0))?)
            })?;
            if text.is_empty() || has_chunks == 0 {
                // 前置产物缺失 → 退化为全量重跑（防按阶段重试卡死在坏档上）
                tracing::warn!(doc_id, stage, "from_stage 前置产物缺失，退化为全量重跑");
                (run_hard_stages(db, data, doc_id)?, 0)
            } else {
                // 仅清除将重跑的软阶段标记（含之后的阶段），保留更早标记
                let idx = SOFT_STAGES.iter().position(|s| *s == stage).unwrap_or(0);
                clear_soft_markers(db, doc_id, idx)?;
                (text, idx)
            }
        }
        None => (run_hard_stages(db, data, doc_id)?, 0),
    };

    // —— 软阶段（§6.1 非致命）：embed → tag → summary ——
    if start_idx == 0 {
        run_soft_stage(db, doc_id, "embed", || stage_embed(core, doc_id))?;
    }
    if start_idx <= 1 {
        run_soft_stage(db, doc_id, "tag", || stage_tag(core, doc_id, &text))?;
    }
    if start_idx <= 2 {
        run_soft_stage(db, doc_id, "summary", || stage_summary(core, doc_id, &text))?;
    }
    finalize_status(db, doc_id)?;
    tracing::info!(doc_id, "摄取完成");
    Ok(())
}

/// 致命三阶段（parse→chunk→fts），全量路径专用；返回解析文本。
/// 注意：stages 清空动作只在这里（全量重跑语义）。
fn run_hard_stages(db: &Db, data: &DataDir, doc_id: i64) -> Result<String> {
    db.write(move |c| {
        c.execute("UPDATE documents SET stages='{}' WHERE id=?1", [doc_id])?;
        Ok(())
    })?;
    let text = match stage_parse(db, data, doc_id) {
        Ok(t) => {
            set_stage(db, doc_id, "parse", "ok")?;
            t
        }
        Err(e) => return fail_stage_t(db, doc_id, "parse", e),
    };
    if let Err(e) = stage_chunk(db, doc_id, &text) {
        return fail_stage_t(db, doc_id, "chunk", e);
    }
    set_stage(db, doc_id, "chunk", "ok")?;
    if let Err(e) = stage_fts_verify(db, doc_id) {
        return fail_stage_t(db, doc_id, "fts", e);
    }
    set_stage(db, doc_id, "fts", "ok")?;
    Ok(text)
}

/// fail_stage 的泛型返回包装（run_hard_stages 返回 String）。
fn fail_stage_t<T>(db: &Db, doc_id: i64, stage: &str, e: anyhow::Error) -> Result<T> {
    fail_stage(db, doc_id, stage, e).map(|_| unreachable!("fail_stage 恒 Err"))
}

/// 清除自 idx 起的软阶段标记（部分重跑前防陈旧 ok 误导聚合）。
fn clear_soft_markers(db: &Db, doc_id: i64, from_idx: usize) -> Result<()> {
    db.write(move |c| {
        let cur: String =
            c.query_row("SELECT stages FROM documents WHERE id=?1", [doc_id], |r| r.get(0))?;
        let mut v: serde_json::Value =
            serde_json::from_str(&cur).unwrap_or_else(|_| serde_json::json!({}));
        for s in &SOFT_STAGES[from_idx..] {
            if let Some(o) = v.as_object_mut() {
                o.remove(*s);
            }
        }
        c.execute(
            "UPDATE documents SET stages=?2 WHERE id=?1",
            rusqlite::params![doc_id, v.to_string()],
        )?;
        Ok(())
    })
}

/// 软阶段执行 + 三态标记（M2 口径推广）：Ok→ok；Offline→offline；
/// MissingBinding→unconfigured（不降级）；其余→failed:<截断>。
/// 返回 Ok(())——软阶段任何结果都不让 job 失败（job 级重试只为致命阶段保留）。
fn run_soft_stage(
    db: &Db,
    doc_id: i64,
    stage: &str,
    f: impl FnOnce() -> Result<()>,
) -> Result<()> {
    match f() {
        Ok(()) => set_stage(db, doc_id, stage, embed_marker::OK),
        Err(e) => {
            let marker = match e.downcast_ref::<crate::llm::LlmError>() {
                Some(crate::llm::LlmError::Offline) => embed_marker::OFFLINE.to_string(),
                Some(crate::llm::LlmError::MissingBinding(_)) => {
                    embed_marker::UNCONFIGURED.to_string()
                }
                _ => {
                    let msg: String = format!("{e:#}").chars().take(300).collect();
                    embed_marker::failed(&msg)
                }
            };
            tracing::warn!(doc_id, stage, marker, "软阶段未完成（文档保持可检索）");
            set_stage(db, doc_id, stage, &marker)
        }
    }
}

/// 终态集中聚合：任一软阶段 offline / failed:* → partial；否则 ready
/// （unconfigured 与 ok 同级——用户未启用不视为降级，M2 口径）。
/// from_stage 部分重跑也调用本函数：跳过阶段的历史标记同样参与聚合。
/// 读 stages + 算 + 写 status 必须在**同一个写闭包**内（write actor 串行化原子段）：
/// 拆开的 read→write 与 reembed::fix_doc_marks 并发时会基于陈旧快照写状态，
/// 产生静默错标（ready/partial 颠倒且逃出补全谓词）——评审实证，勿拆。
fn finalize_status(db: &Db, doc_id: i64) -> Result<()> {
    db.write(move |c| {
        let stages: String =
            c.query_row("SELECT stages FROM documents WHERE id=?1", [doc_id], |r| r.get(0))?;
        let v: serde_json::Value =
            serde_json::from_str(&stages).unwrap_or_else(|_| serde_json::json!({}));
        let degraded = ["embed", "tag", "summary"].iter().any(|s| {
            v[*s].as_str().is_some_and(|m| {
                // 前缀从常量派生（trim_end 去掉尾空格）——改 FAILED_PREFIX 此处不会失配
                m == embed_marker::OFFLINE
                    || m.starts_with(embed_marker::FAILED_PREFIX.trim_end())
            })
        });
        c.execute(
            "UPDATE documents SET status=?2, updated_at=?3 WHERE id=?1",
            rusqlite::params![
                doc_id,
                if degraded { "partial" } else { "ready" },
                jobs::now_ms()
            ],
        )?;
        Ok(())
    })
}

fn stage_parse(db: &Db, data: &DataDir, doc_id: i64) -> Result<String> {
    let doc = documents::get(db, doc_id)?;
    // 会话/笔记类文档无附件：text 即真理之源（archive 渲染的转写），parse 直通（§6.5）。
    // 全量重跑语义不变——chunk 起照常重建。
    let Some(rel) = doc.attachment_path else {
        let text = doc.text.unwrap_or_default();
        anyhow::ensure!(!text.is_empty(), "无附件且正文为空（归档渲染缺失？）");
        return Ok(text);
    };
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

/// LLM 输入截断上限（控制成本；标签/摘要看头部即可）
const LLM_INPUT_CHARS: usize = 3_000;

pub(crate) fn head_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// 用 LLM 为单文档补荐 ≤5 个标签（resolve 后版本，供 dream 批量复用——避免逐文档重复 resolve）。
/// 经 ai_suggest_tags 入库（FR-104 唯一 AI 标签入口）：只 INSERT ai/suggested，绝不清除任何既有行——
/// ai/confirmed 是用户裁决产物、ai/rejected 是用户否决记录，重跑一律保留（INSERT OR IGNORE + 与 user
/// 同名跳过自然合并；dream 重扫已打标文档时此不变量尤为关键）。返回新增建议数。
pub fn suggest_tags_with_resolved(
    core: &crate::app::AppCore,
    doc_id: i64,
    text: &str,
    resolved: &crate::llm::router::Resolved,
) -> Result<usize> {
    use crate::llm::ChatMessage;
    let prompt = format!(
        "从以下内容提取最多 5 个中文主题标签（每个 2~6 个字），只输出 JSON 字符串数组，\
不要任何解释或代码块标记。\n\n内容：\n{}",
        head_chars(text, LLM_INPUT_CHARS)
    );
    // 2048：推理模型（deepseek-v4-flash 等）非流式先产出 reasoning token，推理量随机波动很大——实测同一
    // 3000 字输入两次推理为 82 / 465 token，512 会被偶发推理峰值占满导致正文截断（finish_reason=length）
    // → content 空。2048 给峰值留余量；按实际 token 计费，正常仅产 ~100 token，抬高上限近乎零成本
    // （max_tokens 对推理模型只是安全上限，真实产出由「≤5 个短标签」提示词约束——验收实证）。
    let raw = core.llm.chat_once(
        resolved, "tagging",
        &[ChatMessage { role: "user".into(), content: prompt }],
        Some(2048),
    )?;
    let names = parse_tag_array(&raw).ok_or_else(|| {
        if raw.trim().is_empty() {
            anyhow::anyhow!(
                "标签模型返回空内容（多为推理型模型在 max_tokens 内未产出正文，\
                 或该模型不支持非流式输出）——可在设置改用非推理模型"
            )
        } else {
            anyhow::anyhow!("标签解析失败，模型输出: {}", head_chars(&raw, 120))
        }
    })?;
    anyhow::ensure!(!names.is_empty(), "模型未给出任何标签");
    let added = crate::db::tags::ai_suggest_tags(&core.db, doc_id, &names)?;
    Ok(added)
}

/// 单文档打标（含 resolve）——ingest 用。
pub fn suggest_tags_for_doc(core: &crate::app::AppCore, doc_id: i64, text: &str) -> Result<usize> {
    use crate::llm::{router, LlmTask};
    let resolved = {
        let settings = core.settings.lock().unwrap();
        router::resolve(&settings, core.secrets.as_ref(), LlmTask::Tagging)?
    };
    suggest_tags_with_resolved(core, doc_id, text, &resolved)
}

/// tag 阶段（FR-105）：摄取管线软阶段，委托 suggest_tags_for_doc（含 resolve）。
fn stage_tag(core: &crate::app::AppCore, doc_id: i64, text: &str) -> Result<()> {
    suggest_tags_for_doc(core, doc_id, text)?;
    Ok(())
}

/// 模型输出解析：容忍 ```json 围栏与首尾噪声——取首个 '[' 到末个 ']' 之间解析。
fn parse_tag_array(raw: &str) -> Option<Vec<String>> {
    let s = raw.trim();
    let start = s.find('[')?;
    let end = s.rfind(']')?;
    if end <= start {
        return None;
    }
    let names: Vec<String> = serde_json::from_str(&s[start..=end]).ok()?;
    let cleaned: Vec<String> = names
        .into_iter()
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty() && n.chars().count() <= 12)
        .take(5)
        .collect();
    Some(cleaned)
}

/// summary 阶段（FR-105）：≤150 字摘要 → documents.summary。
fn stage_summary(core: &crate::app::AppCore, doc_id: i64, text: &str) -> Result<()> {
    use crate::llm::{router, ChatMessage, LlmTask};
    let resolved = {
        let settings = core.settings.lock().unwrap();
        router::resolve(&settings, core.secrets.as_ref(), LlmTask::Summary)?
    };
    let prompt = format!(
        "用中文为以下内容写一段不超过 150 字的摘要，直接输出摘要正文，不要任何前缀。\n\n内容：\n{}",
        head_chars(text, LLM_INPUT_CHARS)
    );
    // 2048：同 tag——推理模型 reasoning token 随机波动大，预算须留峰值余量，否则正文
    // 被截断返回空摘要（验收实证）；按实际 token 计费，抬高上限近乎零成本。
    let summary = core.llm.chat_once(
        &resolved, "summary",
        &[ChatMessage { role: "user".into(), content: prompt }],
        Some(2048),
    )?;
    let summary = summary.trim().to_string();
    anyhow::ensure!(!summary.is_empty(), "模型返回空摘要");
    core.db.write(move |c| {
        c.execute(
            "UPDATE documents SET summary=?2, updated_at=?3 WHERE id=?1",
            rusqlite::params![doc_id, summary, jobs::now_ms()],
        )?;
        Ok(())
    })
}

/// 软阶段（embed/tag/summary）离线/未配置/瞬态失败的文档批量补全（§11.3 实装口径，M3 扩展）。
/// retry 为全量重跑且幂等（带活跃 job 守卫）；按最早缺失阶段 from_stage 重试以避免重复 embed 计费。
pub fn reenqueue_pending_embeds(db: &Db) -> Result<usize> {
    #[derive(Debug)]
    struct Pending {
        doc_id: i64,
        from: Option<String>,
    }
    let rows: Vec<Pending> = db.read(move |c| {
        let mut stmt = c.prepare(
            "SELECT id,
                    json_extract(stages, '$.embed'),
                    json_extract(stages, '$.tag'),
                    json_extract(stages, '$.summary'),
                    status
             FROM documents",
        )?;
        let v = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let needs = |m: &Option<String>, status: &str| -> bool {
            match m.as_deref() {
                Some(x) if x == embed_marker::OFFLINE || x == embed_marker::UNCONFIGURED => true,
                Some(x)
                    if status == "partial"
                        && x.starts_with(embed_marker::FAILED_PREFIX.trim_end()) =>
                {
                    true
                }
                _ => false,
            }
        };
        Ok(v.into_iter()
            .filter_map(|(id, e, t, s, status)| {
                // 最早缺失阶段决定 from_stage（embed 缺 → 从 embed；仅 tag/summary 缺 → 跳过 embed）
                let from = if needs(&e, &status) {
                    Some("embed")
                } else if needs(&t, &status) {
                    Some("tag")
                } else if needs(&s, &status) {
                    Some("summary")
                } else {
                    return None;
                };
                Some(Pending { doc_id: id, from: Some(from.unwrap().to_string()) })
            })
            .collect())
    })?;
    let mut n = 0;
    for p in rows {
        retry_from(db, p.doc_id, p.from.as_deref())?; // 最早缺失阶段起跑，避免重复 embed 计费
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
