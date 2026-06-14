use crate::db::documents::{self, DateDim, DocFilters};
use crate::db::Db;
use anyhow::Result;
use serde::Serialize;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Serialize)]
pub struct GraphNode {
    pub id: i64,
    pub title: String,
    pub source: String,
    pub tags: Vec<String>,
    pub uploaded_at: i64,
    pub content_date: Option<String>,
    pub degree: usize,
}

#[derive(Debug, Serialize)]
pub struct GraphEdge {
    pub src: i64,
    pub dst: i64,
    pub relation: String,
    pub weight: f64,
}

#[derive(Debug, Serialize)]
pub struct GraphData {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
    pub built_at: Option<i64>,
    pub stats: Option<serde_json::Value>,
}

/// 取符合筛选的文档为节点（复用 ids_by_filter），其间的 ai 边为连边。
/// 两端都在节点集内的边才保留（丢弃悬挂边）。degree 由保留边累计。
pub fn graph_data(db: &Db, dim: DateDim, filters: &DocFilters) -> Result<GraphData> {
    let ids = documents::ids_by_filter(db, dim, filters)?;
    let idset: HashSet<i64> = ids.iter().copied().collect();
    if idset.is_empty() {
        return Ok(GraphData { nodes: vec![], edges: vec![], built_at: None, stats: None });
    }

    db.read(move |c| {
        // 节点：加载全部文档明细，保留在 idset 内者（≤2000，内存过滤简单可靠）
        let mut nstmt = c.prepare(
            "SELECT d.id, d.title, d.source, d.uploaded_at, d.content_date,
                    COALESCE((SELECT group_concat(DISTINCT t.name) FROM doc_tags dt
                              JOIN tags t ON t.id = dt.tag_id
                              WHERE dt.doc_id = d.id AND dt.status='confirmed'), '')
             FROM documents d",
        )?;
        let mut nodes: Vec<GraphNode> = nstmt
            .query_map([], |r| {
                // tag 名经 normalize_names 去逗号（tags.rs），故 group_concat 后 split(',') 不撕裂
                let tags: String = r.get(5)?;
                Ok(GraphNode {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    source: r.get(2)?,
                    uploaded_at: r.get(3)?,
                    content_date: r.get(4)?,
                    tags: if tags.is_empty() { vec![] } else { tags.split(',').map(str::to_string).collect() },
                    degree: 0,
                })
            })?
            // 传播反序列化错误而非静默丢行（UI 读路径不应悄悄丢节点）——评审 M1
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .filter(|n| idset.contains(&n.id))
            .collect();

        // 边：全部 ai 边，两端都在 idset
        let mut estmt = c.prepare(
            "SELECT src_id, dst_id, relation, weight FROM edges WHERE origin='ai'",
        )?;
        let edges: Vec<GraphEdge> = estmt
            .query_map([], |r| {
                Ok(GraphEdge { src: r.get(0)?, dst: r.get(1)?, relation: r.get(2)?, weight: r.get(3)? })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .filter(|e| idset.contains(&e.src) && idset.contains(&e.dst))
            .collect();

        // degree
        let mut deg: HashMap<i64, usize> = HashMap::new();
        for e in &edges {
            *deg.entry(e.src).or_insert(0) += 1;
            *deg.entry(e.dst).or_insert(0) += 1;
        }
        for n in nodes.iter_mut() {
            n.degree = deg.get(&n.id).copied().unwrap_or(0);
        }

        // 最近构建
        let last: Option<(i64, String)> = c
            .query_row(
                "SELECT started_at, COALESCE(stats,'') FROM dream_runs ORDER BY id DESC LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok();
        let (built_at, stats) = match last {
            Some((t, s)) => (Some(t), serde_json::from_str(&s).ok()),
            None => (None, None),
        };

        Ok(GraphData { nodes, edges, built_at, stats })
    })
}
