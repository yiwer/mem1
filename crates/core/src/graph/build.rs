use crate::db::Db;
use crate::graph::{BuildStats, OVERGENERAL_TAG_DOCS, SIMILAR_TAU, SIMILAR_TOP_K};
use crate::jobs::runner::{Handler, JobCtx};
use crate::jobs::Job;
use anyhow::Result;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// 读回各文档的 chunk 向量并求归一质心。vec_chunks 不存在（从未配 embedding）→ 空表。
/// 向量以 f32 LE blob 存储（sqlite-vec vec0，探针已证可 SELECT 读回）。
pub fn doc_centroids(db: &Db) -> Result<HashMap<i64, Vec<f32>>> {
    db.read(|c| {
        let exists: i64 = c.query_row(
            "SELECT count(*) FROM sqlite_master WHERE name='vec_chunks'",
            [],
            |r| r.get(0),
        )?;
        if exists == 0 {
            return Ok(HashMap::new());
        }
        let mut stmt = c.prepare(
            "SELECT c.doc_id, v.embedding FROM chunks c JOIN vec_chunks v ON v.chunk_id = c.id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?))
        })?;
        let mut sums: HashMap<i64, (Vec<f32>, usize)> = HashMap::new();
        for row in rows {
            let (doc_id, blob) = row?;
            let v: Vec<f32> = blob
                .chunks_exact(4)
                .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                .collect();
            let entry = sums.entry(doc_id).or_insert_with(|| (vec![0.0; v.len()], 0));
            if entry.0.len() != v.len() {
                continue;
            }
            for (acc, x) in entry.0.iter_mut().zip(v.iter()) {
                *acc += x;
            }
            entry.1 += 1;
        }
        let mut out = HashMap::new();
        for (doc_id, (mut sum, n)) in sums {
            if n == 0 {
                continue;
            }
            for x in sum.iter_mut() {
                *x /= n as f32;
            }
            // 零向量质心（罕见：embedding 恰好抵消）：norm=0 时不归一，按全零插入。
            // 契约：下游相似边对全零质心点积 = 0 < TAU → 不连边；该文档仍是图节点（仅无方向信号）。
            let norm = sum.iter().map(|x| x * x).sum::<f32>().sqrt();
            if norm > 0.0 {
                for x in sum.iter_mut() {
                    *x /= norm;
                }
            }
            out.insert(doc_id, sum);
        }
        Ok(out)
    })
}

/// 质心两两 cosine（向量已归一 → 点积）。每文档取 Top-K 且 ≥ tau；
/// canonical (src<dst) 去重，weight = cosine。返回 (src, dst, weight)。
pub fn similar_edges(
    centroids: &HashMap<i64, Vec<f32>>,
    top_k: usize,
    tau: f32,
) -> Vec<(i64, i64, f64)> {
    let mut ids: Vec<i64> = centroids.keys().copied().collect();
    ids.sort();
    let mut seen: HashSet<(i64, i64)> = HashSet::new();
    let mut edges: Vec<(i64, i64, f64)> = Vec::new();
    for &a in &ids {
        let va = &centroids[&a];
        let mut sims: Vec<(i64, f32)> = ids
            .iter()
            .filter(|&&b| b != a)
            .filter_map(|&b| {
                let vb = &centroids[&b];
                if va.len() != vb.len() {
                    return None;
                }
                let dot: f32 = va.iter().zip(vb).map(|(x, y)| x * y).sum();
                Some((b, dot))
            })
            .collect();
        sims.sort_by(|x, y| y.1.partial_cmp(&x.1).unwrap_or(std::cmp::Ordering::Equal));
        for (b, sim) in sims.into_iter().take(top_k) {
            if sim < tau {
                break; // 已降序，后面更低
            }
            let pair = if a < b { (a, b) } else { (b, a) };
            if seen.insert(pair) {
                edges.push((pair.0, pair.1, sim as f64));
            }
        }
    }
    edges
}

/// 共享已确认标签的文档对连边，weight = 共享标签数。
/// 护栏：贴在 > overgeneral 篇文档上的标签视为过泛，不连边（靠节点着色表达）。
/// 同一文档即使用户轨+AI轨都确认了同名标签，也只计一次（dedup doc_id）。
/// 返回 canonical (src<dst) 对。
pub fn same_topic_edges(db: &Db, overgeneral: usize) -> Result<Vec<(i64, i64, f64)>> {
    db.read(move |c| {
        let mut stmt =
            c.prepare("SELECT tag_id, doc_id FROM doc_tags WHERE status='confirmed'")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?;
        let mut by_tag: HashMap<i64, Vec<i64>> = HashMap::new();
        for row in rows {
            let (t, d) = row?;
            by_tag.entry(t).or_default().push(d);
        }
        let mut weight: HashMap<(i64, i64), f64> = HashMap::new();
        for (_tag, mut docs) in by_tag {
            docs.sort();
            docs.dedup();
            if docs.len() > overgeneral {
                continue;
            }
            for i in 0..docs.len() {
                for j in (i + 1)..docs.len() {
                    *weight.entry((docs[i], docs[j])).or_insert(0.0) += 1.0;
                }
            }
        }
        let mut out: Vec<(i64, i64, f64)> =
            weight.into_iter().map(|((s, d), w)| (s, d, w)).collect();
        // 输出按 (src,dst) 排序：确定性输出（HashMap 迭代序随机），与 similar_edges 一致
        out.sort_by(|x, y| (x.0, x.1).cmp(&(y.0, y.1)));
        Ok(out)
    })
}

/// 构建确定性图谱：质心→相似边 + 同主题边→单写事务（记 dream_run、整体替换 ai 边）。
pub fn build_graph(db: &Db) -> Result<BuildStats> {
    let centroids = doc_centroids(db)?;
    let sim = similar_edges(&centroids, SIMILAR_TOP_K, SIMILAR_TAU);
    let topic = same_topic_edges(db, OVERGENERAL_TAG_DOCS)?;
    let documents: i64 = db.read(|c| {
        Ok(c.query_row("SELECT count(*) FROM documents WHERE text IS NOT NULL", [], |r| r.get(0))?)
    })?;
    let stats = BuildStats {
        documents: documents as usize,
        similar: sim.len(),
        same_topic: topic.len(),
    };
    let stats_json = serde_json::json!({
        "documents": stats.documents, "similar": stats.similar, "same_topic": stats.same_topic
    })
    .to_string();

    db.write(move |c| {
        let tx = c.transaction()?;
        let now = crate::jobs::now_ms();
        tx.execute(
            "INSERT INTO dream_runs(started_at, finished_at, status, stats, cost_estimate, kind)
             VALUES (?1, ?1, 'ok', ?2, 0, 'graph')",
            rusqlite::params![now, stats_json],
        )?;
        let run_id = tx.last_insert_rowid();
        tx.execute("DELETE FROM edges WHERE origin='ai'", [])?;
        {
            let mut ins = tx.prepare(
                "INSERT INTO edges(src_type,src_id,dst_type,dst_id,relation,weight,origin,run_id,created_at)
                 VALUES ('document',?1,'document',?2,?3,?4,'ai',?5,?6)",
            )?;
            for (s, d, w) in &sim {
                ins.execute(rusqlite::params![s, d, "similar", w, run_id, now])?;
            }
            for (s, d, w) in &topic {
                ins.execute(rusqlite::params![s, d, "same_topic", w, run_id, now])?;
            }
        }
        tx.commit()?;
        Ok(())
    })?;
    Ok(stats)
}

/// graph_build job handler（kind = "graph_build"）：仅需 db，从 ctx 取。
pub fn graph_build_handler() -> Handler {
    Arc::new(|ctx: &JobCtx, _job: &Job| {
        build_graph(&ctx.db)?;
        Ok(())
    })
}

/// 防重入队（同 reembed 守卫）。返回 job id；已有活跃 graph_build 时返回 None。
pub fn enqueue_graph_build(db: &Db) -> Result<Option<i64>> {
    let active: i64 = db.read(|c| {
        Ok(c.query_row(
            "SELECT count(*) FROM jobs WHERE kind='graph_build' AND status IN ('queued','running')",
            [],
            |r| r.get(0),
        )?)
    })?;
    if active > 0 {
        return Ok(None);
    }
    Ok(Some(crate::jobs::enqueue(db, "graph_build", &serde_json::json!({}))?))
}
