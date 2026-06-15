//! Auto-dream SP-4a 重复内容合并建议：纯向量（零 LLM）找近重复文档对 → dedup_suggestions（建议→忽略）。
//! 复用图谱质心余弦机制。FR-404：只写自己的 AI 层表，绝不碰 documents/doc_tags/用户数据。
use std::collections::HashMap;

/// 近重复阈值：质心余弦 ≥ 此值视为疑似重复（够高才算"近重复"）。
pub const DEDUP_TAU: f32 = 0.92;

/// 近重复文档对：复用 graph::build::similar_edges 的余弦扫描，取所有 ≥ tau 的规范对 (a<b)。
/// top_k=usize::MAX → 不做 per-node 截断，返回全部高相似对（canonical 去重）。
pub fn duplicate_pairs(centroids: &HashMap<i64, Vec<f32>>, tau: f32) -> Vec<(i64, i64, f64)> {
    crate::graph::build::similar_edges(centroids, usize::MAX, tau)
}
