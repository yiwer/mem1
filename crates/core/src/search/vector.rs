use crate::db::Db;
use anyhow::Result;
use rusqlite::OptionalExtension;

/// 向量索引抽象（设计 §7.2）：sqlite-vec 为定案实现；
/// trait 保留 BLOB 暴扫等兜底实现的替换缝（需求分析 §5.6）。
pub trait VectorIndex: Send + Sync {
    /// 确保 vec_chunks 虚表存在且维度一致；维度变更时整表重建。
    fn ensure_ready(&self, dim: u32) -> Result<EnsureOutcome>;
    /// 整文档向量替换。幂等前提：chunks 表当前行即该文档全部块——重摄取**必须先调 delete_doc**
    /// （趁旧 chunk 行尚在）再替换 chunks（M2-6 管线契约），否则缩块会泄漏孤儿
    /// （reconcile_orphans 兜底）。
    fn upsert_doc(&self, doc_id: i64, items: &[(i64, Vec<f32>)]) -> Result<()>;
    fn delete_doc(&self, doc_id: i64) -> Result<()>;
    /// KNN：返回 (chunk_id, L2 距离) 升序。过滤在调用方做（k 放大后过滤——§7.4）。
    fn knn(&self, query: &[f32], k: u32) -> Result<Vec<(i64, f64)>>;
    fn count(&self) -> Result<i64>;
}

#[derive(Debug, PartialEq)]
pub enum EnsureOutcome {
    Ready,
    /// 维度变更触发了重建：旧向量已清空，需要 reembed（A9）
    RebuiltNeedsReembed,
}

pub struct SqliteVecIndex {
    db: Db,
}

impl SqliteVecIndex {
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    /// 清理孤儿向量：chunk 已不存在但向量残留（重摄取缩块泄漏的兜底）。
    /// 调用时机：reembed 起始（M2-7）；返回清理数。
    ///
    /// 实现说明：vec0 不支持子查询 DELETE，且 LEFT JOIN 在 vec0 虚表上不可靠——
    /// 退化为「SELECT chunk_id FROM vec_chunks」+「SELECT id FROM chunks」两集合内存差集。
    pub fn reconcile_orphans(&self) -> Result<usize> {
        self.db.write(|c| {
            let exists: i64 = c.query_row(
                "SELECT count(*) FROM sqlite_master WHERE name='vec_chunks'",
                [],
                |r| r.get(0),
            )?;
            if exists == 0 {
                return Ok(0);
            }
            // vec0 不支持子查询 DELETE / LEFT JOIN——枚举两侧集合取内存差集
            let vec_ids: Vec<i64> = {
                let mut stmt = c.prepare("SELECT chunk_id FROM vec_chunks")?;
                stmt.query_map([], |r| r.get(0))?
                    .collect::<std::result::Result<Vec<_>, _>>()?
            };
            let chunk_ids: std::collections::HashSet<i64> = {
                let mut stmt = c.prepare("SELECT id FROM chunks")?;
                stmt.query_map([], |r| r.get(0))?
                    .collect::<std::result::Result<std::collections::HashSet<_>, _>>()?
            };
            let orphans: Vec<i64> =
                vec_ids.into_iter().filter(|id| !chunk_ids.contains(id)).collect();
            let mut del = c.prepare("DELETE FROM vec_chunks WHERE chunk_id = ?1")?;
            for id in &orphans {
                del.execute([id])?;
            }
            Ok(orphans.len())
        })
    }
}

fn to_bytes(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|f| f.to_le_bytes()).collect()
}

impl VectorIndex for SqliteVecIndex {
    fn ensure_ready(&self, dim: u32) -> Result<EnsureOutcome> {
        self.db.write(move |c| {
            let existing: Option<String> = c
                .query_row("SELECT value FROM meta WHERE key='embedding_dim'", [], |r| r.get(0))
                .optional()?;
            let table_exists: bool = c
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE name='vec_chunks'",
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .map(|n| n > 0)?;

            let same_dim = existing.as_deref() == Some(&dim.to_string());
            if table_exists && same_dim {
                return Ok(EnsureOutcome::Ready);
            }
            // 注意：崩溃恰断在 DROP 与 CREATE 之间时，下次 ensure 看到表缺失 → 返回 Ready 而非
            // RebuiltNeedsReembed（信号不抗崩溃；表自愈、向量由 reembed 手动恢复——M2-7）。
            let rebuilt = table_exists; // 存在但维度不同（或 meta 缺失）→ 重建
            if table_exists {
                c.execute_batch("DROP TABLE vec_chunks;")?;
            }
            c.execute_batch(&format!(
                "CREATE VIRTUAL TABLE vec_chunks USING vec0(
                     chunk_id INTEGER PRIMARY KEY,
                     embedding FLOAT[{dim}]
                 );"
            ))?;
            c.execute(
                "INSERT INTO meta(key, value) VALUES ('embedding_dim', ?1)
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                [dim.to_string()],
            )?;
            Ok(if rebuilt {
                EnsureOutcome::RebuiltNeedsReembed
            } else {
                EnsureOutcome::Ready
            })
        })
    }

    fn upsert_doc(&self, doc_id: i64, items: &[(i64, Vec<f32>)]) -> Result<()> {
        let items: Vec<(i64, Vec<u8>)> =
            items.iter().map(|(id, v)| (*id, to_bytes(v))).collect();
        self.db.write(move |c| {
            let tx = c.transaction()?;
            {
                // vec0 不支持子查询 DELETE——先取 chunk_id 列表再逐条删
                let ids: Vec<i64> = {
                    let mut stmt =
                        tx.prepare("SELECT id FROM chunks WHERE doc_id = ?1")?;
                    stmt
                        .query_map([doc_id], |r| r.get(0))?
                        .collect::<std::result::Result<Vec<i64>, _>>()?
                };
                let mut del = tx.prepare("DELETE FROM vec_chunks WHERE chunk_id = ?1")?;
                for id in ids {
                    del.execute([id])?;
                }
                let mut ins = tx.prepare(
                    "INSERT INTO vec_chunks(chunk_id, embedding) VALUES (?1, ?2)",
                )?;
                for (id, bytes) in &items {
                    ins.execute(rusqlite::params![id, bytes])?;
                }
            }
            tx.commit()?;
            Ok(())
        })
    }

    fn delete_doc(&self, doc_id: i64) -> Result<()> {
        self.upsert_doc(doc_id, &[])
    }

    fn knn(&self, query: &[f32], k: u32) -> Result<Vec<(i64, f64)>> {
        let q = to_bytes(query);
        self.db.read(move |c| {
            // 表未建（从未配置 embedding）时返回空而非报错
            let table_exists: bool = c
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE name='vec_chunks'",
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .map(|n| n > 0)?;
            if !table_exists {
                return Ok(vec![]);
            }
            let mut stmt = c.prepare(
                "SELECT chunk_id, distance FROM vec_chunks
                 WHERE embedding MATCH ?1 AND k = ?2 ORDER BY distance",
            )?;
            let v = stmt
                .query_map(rusqlite::params![q, k], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(v)
        })
    }

    fn count(&self) -> Result<i64> {
        self.db.read(|c| {
            let exists: i64 = c.query_row(
                "SELECT count(*) FROM sqlite_master WHERE name='vec_chunks'",
                [],
                |r| r.get(0),
            )?;
            if exists == 0 {
                return Ok(0);
            }
            Ok(c.query_row("SELECT count(*) FROM vec_chunks", [], |r| r.get(0))?)
        })
    }
}
