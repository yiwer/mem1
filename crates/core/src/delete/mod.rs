//! 文档 / 会话删除（子项目1）：硬删除，单写事务清库 + 提交后删附件。
//! 关键不变量：recursive_triggers=OFF，故必须显式 DELETE chunks 维护 FTS，
//! 不可依赖 documents 的 ON DELETE CASCADE 连带删 chunks（级联不触发 chunks_ad）。

use crate::db::documents::{DateDim, DocFilters};
use crate::db::Db;
use crate::paths::DataDir;
use anyhow::Result;
use rusqlite::OptionalExtension;
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct DeleteFailure {
    pub doc_id: i64,
    pub error: String,
}

#[derive(Debug, Default, Serialize)]
pub struct DeleteOutcome {
    pub deleted: usize,
    pub failed: Vec<DeleteFailure>,
}

/// 删除单篇文档及其全部派生数据。库内操作在一个写事务内原子完成；
/// 附件文件在事务提交后尽力删除（失败仅告警）。
/// 返回 true=确有该文档并已删除；false=文档不存在（幂等 no-op）。
pub fn delete_document(db: &Db, data: &DataDir, doc_id: i64) -> Result<bool> {
    // 库内全部删除在一个写事务内原子完成；返回需在事务外删除的附件相对路径。
    // 外层 Option=文档是否存在；内层 Option=是否有附件。
    let attachment: Option<Option<String>> = db.write(move |c| {
        let tx = c.transaction()?;

        // 1. 删行前捕获 conversation_id + attachment_path；不存在 → no-op
        let meta: Option<(Option<i64>, Option<String>)> = tx
            .query_row(
                "SELECT conversation_id, attachment_path FROM documents WHERE id=?1",
                [doc_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((conv_id, attachment_path)) = meta else {
            return Ok(None);
        };

        // 2. 枚举 chunk ids（vec0 不支持子查询 DELETE，先取列表）
        let chunk_ids: Vec<i64> = {
            let mut s = tx.prepare("SELECT id FROM chunks WHERE doc_id=?1")?;
            s.query_map([doc_id], |r| r.get(0))?
                .collect::<std::result::Result<Vec<i64>, _>>()?
        };

        // 3. 删向量（vec_chunks 可能不存在——从未配置 embedding）
        let vec_exists: i64 = tx.query_row(
            "SELECT count(*) FROM sqlite_master WHERE name='vec_chunks'",
            [],
            |r| r.get(0),
        )?;
        if vec_exists > 0 {
            let mut del = tx.prepare("DELETE FROM vec_chunks WHERE chunk_id=?1")?;
            for id in &chunk_ids {
                del.execute([id])?;
            }
        }

        // 4. 显式删 chunks → 触发 chunks_ad → FTS 自动清干净。
        //    关键：不可依赖 documents 的 ON DELETE CASCADE（recursive_triggers=OFF 时
        //    级联删不触发本触发器 → 会留 FTS 幽灵行）。
        tx.execute("DELETE FROM chunks WHERE doc_id=?1", [doc_id])?;

        // 5. 删文档行 → FK cascade 自动删 doc_tags（无触发器，级联无碍）
        tx.execute("DELETE FROM documents WHERE id=?1", [doc_id])?;

        // 清理引用该文档的图谱边（知识图谱子项目兑现删除 §9 预留点）。
        tx.execute(
            "DELETE FROM edges WHERE (src_type='document' AND src_id=?1) \
             OR (dst_type='document' AND dst_id=?1)",
            [doc_id],
        )?;

        // 6. 会话文档：无其他文档引用该会话时删会话 → cascade messages
        //    （documents.conversation_id 默认 NO ACTION，必须先删 document）
        if let Some(cid) = conv_id {
            let others: i64 = tx.query_row(
                "SELECT count(*) FROM documents WHERE conversation_id=?1",
                [cid],
                |r| r.get(0),
            )?;
            if others == 0 {
                tx.execute("DELETE FROM conversations WHERE id=?1", [cid])?;
            }
        }

        // 7. 清该文档 queued/paused 的 ingest 任务（running 不动，任其优雅失败）。
        //    json_valid 守卫：极个别损坏/遗留的非法 JSON payload 行不应阻断整篇删除。
        tx.execute(
            "DELETE FROM jobs WHERE kind='ingest' \
             AND json_valid(payload) AND json_extract(payload,'$.doc_id')=?1 \
             AND status IN ('queued','paused')",
            [doc_id],
        )?;

        tx.commit()?;
        Ok(Some(attachment_path))
    })?;

    // 事务外：删附件文件（best-effort；文件系统不可回滚 → 放提交后，残留无害）
    match attachment {
        None => Ok(false),
        Some(rel) => {
            if let Some(rel) = rel {
                let path = data.root().join(&rel);
                if let Err(e) = std::fs::remove_file(&path)
                    && e.kind() != std::io::ErrorKind::NotFound
                {
                    tracing::warn!(
                        path = %path.display(), error = %e,
                        "删除附件文件失败（库已一致，残留无害）"
                    );
                }
            }
            Ok(true)
        }
    }
}

/// 批量删除：逐条事务，单篇失败不影响其余，汇总结果。
/// 缺失 id 为 no-op（不计入 deleted，也不算 failed）。
pub fn delete_documents(db: &Db, data: &DataDir, ids: &[i64]) -> Result<DeleteOutcome> {
    let mut out = DeleteOutcome::default();
    for &id in ids {
        match delete_document(db, data, id) {
            Ok(true) => out.deleted += 1,
            Ok(false) => {}
            Err(e) => out.failed.push(DeleteFailure { doc_id: id, error: format!("{e:#}") }),
        }
    }
    Ok(out)
}

/// 按筛选删全部匹配（跨页）。空筛选 → Err（match-all 护栏后端兜底，杜绝清空全库）。
/// 收集匹配 id 为快照；收集后新增的文档不在内，不会误删。
pub fn delete_by_filter(
    db: &Db,
    data: &DataDir,
    dim: DateDim,
    filters: &DocFilters,
) -> Result<DeleteOutcome> {
    if filters.is_empty(dim) {
        anyhow::bail!("拒绝：删除全部匹配需至少一个筛选条件");
    }
    let ids = crate::db::documents::ids_by_filter(db, dim, filters)?;
    delete_documents(db, data, &ids)
}
