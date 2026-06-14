//! 确定性知识图谱：文档节点 + 相似边/同主题边，纯本地计算（零 LLM）。
//! 所有边 origin='ai'，存于独立 edges 表；不触碰 doc_tags/用户结构（FR-404 天然满足）。

pub mod build;
// pub mod query;  // T7 新增

/// 每文档相似边的近邻上限。
pub const SIMILAR_TOP_K: usize = 8;
/// 相似边的最小 cosine（归一质心点积）。
pub const SIMILAR_TAU: f32 = 0.55;
/// 同主题边护栏：贴在超过此文档数的标签视为过泛，不连边（靠节点着色表达）。
pub const OVERGENERAL_TAG_DOCS: usize = 40;

#[derive(Debug, Clone, PartialEq)]
pub struct BuildStats {
    pub documents: usize,
    pub similar: usize,
    pub same_topic: usize,
}
