use super::fts::{self, ChunkHit, DocGroup, SearchFilters};
use super::vector::VectorIndex;
use crate::db::Db;
use crate::ingest::tokenize;
use crate::llm::LlmError;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchMode {
    Keyword,
    Semantic,
    Hybrid,
}

#[derive(Debug, Serialize)]
pub struct SearchOutput {
    pub groups: Vec<DocGroup>,
    /// Hybrid 请求但 embed 不可用时自动退化为 Keyword（UI 提示）
    pub degraded_to_keyword: bool,
}

const RRF_K: f64 = 60.0;
const FUSE_POOL: u32 = 200; // 与 FTS 召回上限对齐（§7.3/7.4）

/// 三模式检索入口。embed 为注入的查询向量化闭包（含 LRU 与离线闸门，调用方组装）。
/// 空查询：tokenize 后为空 tokens——Keyword 路径 fts::search 返回空；
/// Semantic/Hybrid 仍会进入 embed——加 guard：query.trim() 为空直接返回空结果。
pub fn search(
    db: &Db,
    vec_index: &dyn VectorIndex,
    embed: &dyn Fn(&str) -> Result<Vec<f32>, LlmError>,
    query: &str,
    mode: SearchMode,
    filters: &SearchFilters,
    limit: u32,
) -> Result<SearchOutput> {
    // 空查询 guard（Semantic/Hybrid 路径——避免对空串调 embed）
    if query.trim().is_empty() {
        return Ok(SearchOutput { groups: vec![], degraded_to_keyword: false });
    }

    match mode {
        SearchMode::Keyword => Ok(SearchOutput {
            groups: fts::search(db, query, filters, limit)?,
            degraded_to_keyword: false,
        }),
        SearchMode::Semantic => {
            let qv = embed(query).map_err(|e| anyhow::anyhow!("语义检索不可用：{e}"))?;
            let hits = vector_hits(db, vec_index, &qv, filters)?;
            let ranked = rrf_single(hits);
            let tokens = tokenize::query_tokens(query);
            Ok(SearchOutput {
                groups: fts::aggregate_groups(ranked, &tokens, limit, false, |a, b| a > b),
                degraded_to_keyword: false,
            })
        }
        SearchMode::Hybrid => {
            let qv = match embed(query) {
                Ok(v) => v,
                Err(_) => {
                    // 降级：embed 不可用（离线/未配置/网络）→ 纯关键词
                    // fallback_or 标记由 fts::search 内部的 AND→OR 降级决定，保留原值
                    let out = fts::search(db, query, filters, limit)?;
                    return Ok(SearchOutput { groups: out, degraded_to_keyword: true });
                }
            };
            // 并行：FTS 在新线程，向量在当前线程
            let (db2, q2, f2) = (db.clone(), query.to_string(), filters.clone());
            let fts_handle = std::thread::spawn(move || fts::chunk_hits_for_query(&db2, &q2, &f2));
            let vhits = vector_hits(db, vec_index, &qv, filters)?;
            let (fts_hits, fallback_or) =
                fts_handle.join().map_err(|_| anyhow::anyhow!("FTS 线程 panic"))??;

            let fused = rrf_fuse(fts_hits, vhits);
            let tokens = tokenize::query_tokens(query);
            Ok(SearchOutput {
                groups: fts::aggregate_groups(fused, &tokens, limit, fallback_or, |a, b| a > b),
                degraded_to_keyword: false,
            })
        }
    }
}

/// 向量通道：KNN 放大取 FUSE_POOL，join chunks/documents 取展示字段并应用过滤。
fn vector_hits(
    db: &Db,
    vec_index: &dyn VectorIndex,
    qv: &[f32],
    filters: &SearchFilters,
) -> Result<Vec<ChunkHit>> {
    let knn = vec_index.knn(qv, FUSE_POOL)?;
    if knn.is_empty() {
        return Ok(vec![]);
    }
    let ids: Vec<i64> = knn.iter().map(|(id, _)| *id).collect();
    let dist: HashMap<i64, f64> = knn.into_iter().collect();
    let rows = fts::chunk_rows_by_ids(db, &ids, filters)?; // 过滤下推（来源/标签/日期）
    let mut hits: Vec<ChunkHit> = rows
        .into_iter()
        .map(|mut h| {
            h.score = -dist.get(&h.chunk_id).copied().unwrap_or(f64::MAX); // 距离取负→大优
            h
        })
        .collect();
    // KNN 返回任意序——按 score desc 重排（-dist 大优）
    hits.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
    Ok(hits)
}

/// 单通道 RRF（语义模式）：rank → 1/(K+rank)
fn rrf_single(hits: Vec<ChunkHit>) -> Vec<ChunkHit> {
    hits.into_iter()
        .enumerate()
        .map(|(i, mut h)| {
            h.score = 1.0 / (RRF_K + (i + 1) as f64);
            h
        })
        .collect()
}

/// chunk 级混合检索（RAG 上下文用，§8.1 hybrid top N）：
/// 返回融合排序前 limit 个 chunk + degraded（embed 不可用退化为纯关键词）标记。
/// 与 search() 的差异：不做按文档聚合——同一文档的多个相关块都可入选上下文。
#[allow(dead_code)] // M3-3 接入后移除
pub(crate) fn fused_top_chunks(
    db: &Db,
    vec_index: &dyn VectorIndex,
    embed: &dyn Fn(&str) -> Result<Vec<f32>, LlmError>,
    query: &str,
    filters: &SearchFilters,
    limit: usize,
) -> Result<(Vec<ChunkHit>, bool)> {
    if query.trim().is_empty() {
        return Ok((vec![], false));
    }
    match embed(query) {
        Ok(qv) => {
            let (db2, q2, f2) = (db.clone(), query.to_string(), filters.clone());
            let fts_handle = std::thread::spawn(move || fts::chunk_hits_for_query(&db2, &q2, &f2));
            let vhits = vector_hits(db, vec_index, &qv, filters)?;
            let (fts_hits, _fallback) =
                fts_handle.join().map_err(|_| anyhow::anyhow!("FTS 线程 panic"))??;
            let mut fused = rrf_fuse(fts_hits, vhits);
            fused.truncate(limit);
            Ok((fused, false))
        }
        Err(_) => {
            // 关键词降级：bm25 越小越相关 → 升序排序后截断
            let (mut hits, _fallback) = fts::chunk_hits_for_query(db, query, filters)?;
            hits.sort_by(|a, b| a.score.partial_cmp(&b.score).unwrap_or(std::cmp::Ordering::Equal));
            hits.truncate(limit);
            Ok((hits, true))
        }
    }
}

/// 双通道 RRF 融合（§7.3）：score = Σ 1/(60+rank_i)，按 chunk 合并。
fn rrf_fuse(fts_hits: Vec<ChunkHit>, vec_hits: Vec<ChunkHit>) -> Vec<ChunkHit> {
    let mut acc: HashMap<i64, ChunkHit> = HashMap::new();
    for (rank, h) in fts_hits.into_iter().enumerate() {
        let s = 1.0 / (RRF_K + (rank + 1) as f64);
        acc.entry(h.chunk_id)
            .and_modify(|e| e.score += s)
            .or_insert_with(|| {
                let mut h2 = h;
                h2.score = s;
                h2
            });
    }
    for (rank, h) in vec_hits.into_iter().enumerate() {
        let s = 1.0 / (RRF_K + (rank + 1) as f64);
        acc.entry(h.chunk_id)
            .and_modify(|e| e.score += s)
            .or_insert_with(|| {
                let mut h2 = h;
                h2.score = s;
                h2
            });
    }
    let mut fused: Vec<ChunkHit> = acc.into_values().collect();
    fused.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
    fused
}
