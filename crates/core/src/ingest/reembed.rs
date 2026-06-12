use crate::app::AppCore;
use crate::db::Db;
use crate::ingest::pipeline::embed_marker;
use crate::jobs::{self, runner::Handler};
use crate::llm::{router, LlmTask};
use crate::search::vector::VectorIndex as _;
use anyhow::{Context as _, Result};
use serde::Serialize;
use std::sync::Arc;

#[derive(Debug, Serialize)]
pub struct ReembedEstimate {
    pub chunks: i64,
    /// 粗估 token（中文 ~1 char/token 量级，est = 总字符数；FR-408 风格的提示用途）
    pub est_tokens: i64,
}

pub fn estimate(db: &Db) -> Result<ReembedEstimate> {
    db.read(|c| {
        let (chunks, est_tokens): (i64, i64) = c.query_row(
            "SELECT count(*), COALESCE(SUM(length(text)), 0) FROM chunks",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok(ReembedEstimate { chunks, est_tokens })
    })
}

/// 全量重嵌入（A9：维度/模型变更后重建）。逐文档处理：
/// ensure_ready（可能触发重建清空）→ 孤儿兜底 → 每文档全部 chunk 批量 embed → upsert →
/// stages.embed 修正为 ok、partial 且其余阶段 ok 的文档修正为 ready。
/// 幂等（全量 upsert）；job 框架重试从头跑——已成功文档会重复 embed 计费，
/// 口径同 client.rs 批间记账备忘（账面仅估算，M5 精确化）。
pub fn run(core: &AppCore) -> Result<()> {
    let (resolved, dim) = {
        let settings = core.settings.lock().unwrap();
        let r = router::resolve(&settings, core.secrets.as_ref(), LlmTask::Embed)?;
        (r, settings.embedding_dim)
    };
    core.vec_index.ensure_ready(dim)?;
    let _ = core.vec_index.reconcile_orphans(); // 兜底清孤儿——M2-5 评审

    let docs: Vec<i64> = core.db.read(|c| {
        let mut stmt = c.prepare(
            "SELECT DISTINCT doc_id FROM chunks ORDER BY doc_id",
        )?;
        let v = stmt
            .query_map([], |r| r.get(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(v)
    })?;

    for doc_id in docs {
        let chunks: Vec<(i64, String)> = core.db.read(move |c| {
            let mut stmt =
                c.prepare("SELECT id, text FROM chunks WHERE doc_id = ?1 ORDER BY seq")?;
            let v = stmt
                .query_map([doc_id], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(v)
        })?;
        if chunks.is_empty() {
            continue;
        }
        let texts: Vec<String> = chunks.iter().map(|(_, t)| t.clone()).collect();
        let vecs = core
            .llm
            .embed(&resolved, &texts)
            .with_context(|| format!("doc {doc_id} 重嵌入失败"))?;
        let items: Vec<(i64, Vec<f32>)> =
            chunks.iter().map(|(id, _)| *id).zip(vecs).collect();
        core.vec_index.upsert_doc(doc_id, &items)?;
        fix_doc_marks(&core.db, doc_id)?;
        tracing::info!(doc_id, "重嵌入完成");
    }
    Ok(())
}

/// stages.embed → ok；若所有阶段均 ok 则将 status 升回 ready。
fn fix_doc_marks(db: &Db, doc_id: i64) -> Result<()> {
    db.write(move |c| {
        let stages: String =
            c.query_row("SELECT stages FROM documents WHERE id=?1", [doc_id], |r| r.get(0))?;
        let mut v: serde_json::Value =
            serde_json::from_str(&stages).unwrap_or_else(|_| serde_json::json!({}));
        v["embed"] = serde_json::Value::String(embed_marker::OK.into());
        // M3：unconfigured 与 ok 同级（用户未启用不算降级）；offline/failed 阻止 ready
        let healthy = v
            .as_object()
            .map(|o| {
                o.values().all(|x| {
                    x.as_str()
                        .is_some_and(|m| m == "ok" || m == "unconfigured")
                })
            })
            .unwrap_or(false);
        c.execute(
            "UPDATE documents SET stages=?2, status=CASE WHEN ?3 THEN 'ready' ELSE status END,
                    updated_at=?4
             WHERE id=?1",
            rusqlite::params![doc_id, v.to_string(), healthy, jobs::now_ms()],
        )?;
        Ok(())
    })
}

/// reembed job handler（kind = "reembed"）。手动触发任务：离线/未配置直接失败可见。
pub fn reembed_handler(core: Arc<AppCore>) -> Handler {
    Arc::new(move |_ctx, _job| run(&core))
}

/// 防重入队（与 ingest retry 同款守卫）。返回 job id；已有活跃 reembed 时返回 None。
pub fn enqueue_reembed(db: &Db) -> Result<Option<i64>> {
    let active: i64 = db.read(|c| {
        Ok(c.query_row(
            "SELECT count(*) FROM jobs WHERE kind='reembed' AND status IN ('queued','running')",
            [],
            |r| r.get(0),
        )?)
    })?;
    if active > 0 {
        return Ok(None);
    }
    Ok(Some(jobs::enqueue(db, "reembed", &serde_json::json!({}))?))
}
