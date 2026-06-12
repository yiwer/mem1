use crate::db::documents::DateDim;
use crate::db::Db;
use crate::ingest::tokenize;
use anyhow::Result;
use serde::{Deserialize, Serialize};

/// ContentDate 维度的日期过滤走 date_from_iso/date_to_iso（日历日语义，ISO 字典序
/// 即日期序，无时区折算）；其余维度走 date_from_ms/date_to_ms（Unix ms 数值列）。
/// 与 documents::DocFilters 分流模式对齐（评审记录 M1-1）。
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct SearchFilters {
    pub sources: Vec<String>,
    pub tag_id: Option<i64>,
    pub date_dim: DateDim,
    pub date_from_ms: Option<i64>,
    pub date_to_ms: Option<i64>,
    /// 仅 ContentDate 维度使用：日历日 ISO 串（含边界）
    pub date_from_iso: Option<String>,
    pub date_to_iso: Option<String>,
}

impl Default for SearchFilters {
    fn default() -> Self {
        Self {
            sources: vec![],
            tag_id: None,
            date_dim: DateDim::Uploaded,
            date_from_ms: None,
            date_to_ms: None,
            date_from_iso: None,
            date_to_iso: None,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Snippet {
    pub text: String,
    /// snippet 内的高亮区间（char 计数，半开区间）
    pub highlights: Vec<(usize, usize)>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FtsHit {
    pub chunk_id: i64,
    /// keyword 模式: bm25（越小越相关）；semantic/hybrid 模式: RRF 融合分（越大越相关）
    pub score: f64,
    pub char_start: i64,
    pub char_end: i64,
    pub snippet: Snippet,
}

/// 搜索结果按文档聚合（FR-303 检索页形态；设计 §7.3）。
#[derive(Debug, Clone, Serialize)]
pub struct DocGroup {
    pub doc_id: i64,
    pub title: String,
    pub source: String,
    pub uploaded_at: i64,
    pub best: FtsHit,
    pub total_hits: i64,
    /// 本次结果是否来自 AND→OR 降级（UI 提示「已放宽匹配」）
    pub fallback_or: bool,
}

/// chunk 级命中（FTS 与向量共用的中间形态）
#[derive(Debug, Clone)]
pub(crate) struct ChunkHit {
    pub chunk_id: i64,
    pub doc_id: i64,
    pub text: String,
    pub char_start: i64,
    pub char_end: i64,
    /// keyword: bm25（小优）；hybrid/semantic: RRF（大优）——见 aggregate_groups better
    pub score: f64,
    pub title: String,
    pub source: String,
    pub uploaded_at: i64,
}

pub fn search(db: &Db, query: &str, filters: &SearchFilters, limit: u32) -> Result<Vec<DocGroup>> {
    let tokens = tokenize::query_tokens(query);
    if tokens.is_empty() {
        return Ok(vec![]);
    }
    let (hits, fallback_or) = chunk_hits_for_query(db, query, filters)?;
    Ok(aggregate_groups(hits, &tokens, limit, fallback_or, |a, b| a < b))
}

/// AND→OR 降级逻辑：分词→AND 查询→零结果时 OR 降级。
/// 返回 (chunk_hits, fallback_or)。聚合由调用方做。
pub(crate) fn chunk_hits_for_query(
    db: &Db,
    query: &str,
    filters: &SearchFilters,
) -> Result<(Vec<ChunkHit>, bool)> {
    let tokens = tokenize::query_tokens(query);
    if tokens.is_empty() {
        return Ok((vec![], false));
    }
    let and_expr = build_match(&tokens, " AND ");
    let hits = fts_chunk_hits(db, &and_expr, filters)?;
    if !hits.is_empty() || tokens.len() <= 1 {
        return Ok((hits, false));
    }
    let or_expr = build_match(&tokens, " OR ");
    let or_hits = fts_chunk_hits(db, &or_expr, filters)?;
    Ok((or_hits, true))
}

/// 按文档聚合：每文档取最优块；better(a,b) 为 true 表示 a 优于 b。
pub(crate) fn aggregate_groups(
    hits: Vec<ChunkHit>,
    tokens: &[String],
    limit: u32,
    fallback_or: bool,
    better: fn(f64, f64) -> bool,
) -> Vec<DocGroup> {
    let mut groups: Vec<DocGroup> = vec![];
    for h in hits {
        match groups.iter_mut().find(|g| g.doc_id == h.doc_id) {
            Some(g) => {
                g.total_hits += 1;
                if better(h.score, g.best.score) {
                    g.best = to_hit(&h, tokens);
                }
            }
            None => {
                if groups.len() >= limit as usize {
                    continue; // 已满：只累计已有组
                }
                groups.push(DocGroup {
                    doc_id: h.doc_id,
                    title: h.title.clone(),
                    source: h.source.clone(),
                    uploaded_at: h.uploaded_at,
                    best: to_hit(&h, tokens),
                    total_hits: 1,
                    fallback_or,
                });
            }
        }
    }
    groups
}

pub(crate) fn to_hit(h: &ChunkHit, tokens: &[String]) -> FtsHit {
    FtsHit {
        chunk_id: h.chunk_id,
        score: h.score,
        char_start: h.char_start,
        char_end: h.char_end,
        snippet: make_snippet(&h.text, tokens),
    }
}

/// FTS5 MATCH 表达式：词加双引号防语法注入（双引号本身转义为两个）。
fn build_match(tokens: &[String], joiner: &str) -> String {
    tokens
        .iter()
        .map(|t| format!("\"{}\"", t.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(joiner)
}

/// FTS 块命中查询（内部）：给定 MATCH 表达式，返回 Vec<ChunkHit>。
/// LIMIT 200 召回上限：最多扫 200 个最优块再聚合，长尾文档可能不见（M1 接受）。
fn fts_chunk_hits(
    db: &Db,
    match_expr: &str,
    f: &SearchFilters,
) -> Result<Vec<ChunkHit>> {
    let match_expr = match_expr.to_string();
    let f = f.clone();
    db.read(move |c| {
        let mut wheres = vec!["chunks_fts MATCH ?".to_string()];
        let mut params: Vec<Box<dyn rusqlite::ToSql>> = vec![Box::new(match_expr.clone())];

        if !f.sources.is_empty() {
            let ph = vec!["?"; f.sources.len()].join(",");
            wheres.push(format!("d.source IN ({ph})"));
            for s in &f.sources {
                params.push(Box::new(s.clone()));
            }
        }
        if let Some(tag) = f.tag_id {
            wheres.push(
                "EXISTS(SELECT 1 FROM doc_tags dt WHERE dt.doc_id=d.id AND dt.tag_id=? \
                 AND dt.status='confirmed')"
                    .into(),
            );
            params.push(Box::new(tag));
        }

        // 日期过滤：ContentDate 维度走 ISO 字符串比较；其余走 ms 数值列。
        // 镜像 documents::list 的分流模式（评审记录 M1-1）。
        match f.date_dim {
            DateDim::ContentDate => {
                if let Some(ref from) = f.date_from_iso {
                    wheres.push("d.content_date >= ?".into());
                    params.push(Box::new(from.clone()));
                }
                if let Some(ref to) = f.date_to_iso {
                    wheres.push("d.content_date <= ?".into());
                    params.push(Box::new(to.clone()));
                }
            }
            _ => {
                let col = f.date_dim.order_expr();
                if let Some(from) = f.date_from_ms {
                    wheres.push(format!("{col} >= ?"));
                    params.push(Box::new(from));
                }
                if let Some(to) = f.date_to_ms {
                    wheres.push(format!("{col} <= ?"));
                    params.push(Box::new(to));
                }
            }
        }

        let sql = format!(
            "SELECT ch.id, ch.doc_id, ch.text, ch.char_start, ch.char_end,
                    bm25(chunks_fts) AS score, d.title, d.source, d.uploaded_at
             FROM chunks_fts
             JOIN chunks ch ON ch.id = chunks_fts.rowid
             JOIN documents d ON d.id = ch.doc_id
             WHERE {}
             ORDER BY score LIMIT 200", // 召回上限口径：最多扫 200 个最优块再聚合
            wheres.join(" AND ")
        );
        let mut stmt = c.prepare(&sql)?;
        let rows = stmt
            .query_map(
                rusqlite::params_from_iter(params.iter().map(|p| p.as_ref())),
                |r| {
                    Ok(ChunkHit {
                        chunk_id: r.get(0)?,
                        doc_id: r.get(1)?,
                        text: r.get(2)?,
                        char_start: r.get(3)?,
                        char_end: r.get(4)?,
                        score: r.get(5)?,
                        title: r.get(6)?,
                        source: r.get(7)?,
                        uploaded_at: r.get(8)?,
                    })
                },
            )?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    })
}

/// 按 chunk id 批量取行（向量通道用）：ids 分批 500 防 SQL 变量上限。
/// score 填 0，由调用方（hybrid.rs）按 dist map 覆盖。
/// 来源/标签/日期过滤复用 DateDim 分流模式（与 fts_chunk_hits 对齐）。
pub(crate) fn chunk_rows_by_ids(
    db: &Db,
    ids: &[i64],
    f: &SearchFilters,
) -> Result<Vec<ChunkHit>> {
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let mut all: Vec<ChunkHit> = Vec::with_capacity(ids.len());
    for batch in ids.chunks(500) {
        let batch_ids = batch.to_vec();
        let f = f.clone();
        let mut batch_rows = db.read(move |c| {
            let ph_ids = vec!["?"; batch_ids.len()].join(",");
            let mut wheres = vec![format!("ch.id IN ({ph_ids})")];
            let mut params: Vec<Box<dyn rusqlite::ToSql>> =
                batch_ids.iter().map(|id| Box::new(*id) as Box<dyn rusqlite::ToSql>).collect();

            if !f.sources.is_empty() {
                let ph = vec!["?"; f.sources.len()].join(",");
                wheres.push(format!("d.source IN ({ph})"));
                for s in &f.sources {
                    params.push(Box::new(s.clone()));
                }
            }
            if let Some(tag) = f.tag_id {
                wheres.push(
                    "EXISTS(SELECT 1 FROM doc_tags dt WHERE dt.doc_id=d.id AND dt.tag_id=? \
                     AND dt.status='confirmed')"
                        .into(),
                );
                params.push(Box::new(tag));
            }

            match f.date_dim {
                DateDim::ContentDate => {
                    if let Some(ref from) = f.date_from_iso {
                        wheres.push("d.content_date >= ?".into());
                        params.push(Box::new(from.clone()));
                    }
                    if let Some(ref to) = f.date_to_iso {
                        wheres.push("d.content_date <= ?".into());
                        params.push(Box::new(to.clone()));
                    }
                }
                _ => {
                    let col = f.date_dim.order_expr();
                    if let Some(from) = f.date_from_ms {
                        wheres.push(format!("{col} >= ?"));
                        params.push(Box::new(from));
                    }
                    if let Some(to) = f.date_to_ms {
                        wheres.push(format!("{col} <= ?"));
                        params.push(Box::new(to));
                    }
                }
            }

            let sql = format!(
                "SELECT ch.id, ch.doc_id, ch.text, ch.char_start, ch.char_end,
                        d.title, d.source, d.uploaded_at
                 FROM chunks ch
                 JOIN documents d ON d.id = ch.doc_id
                 WHERE {}",
                wheres.join(" AND ")
            );
            let mut stmt = c.prepare(&sql)?;
            let rows = stmt
                .query_map(
                    rusqlite::params_from_iter(params.iter().map(|p| p.as_ref())),
                    |r| {
                        Ok(ChunkHit {
                            chunk_id: r.get(0)?,
                            doc_id: r.get(1)?,
                            text: r.get(2)?,
                            char_start: r.get(3)?,
                            char_end: r.get(4)?,
                            score: 0.0, // 由调用方按 dist map 覆盖
                            title: r.get(5)?,
                            source: r.get(6)?,
                            uploaded_at: r.get(7)?,
                        })
                    },
                )?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(rows)
        })?;
        all.append(&mut batch_rows);
    }
    Ok(all)
}

/// 保长度的小写折叠：每个 char 只取其小写展开的首字符。
/// to_lowercase() 可能一变多（İ→i+组合点），会让 lower 与原文索引错位甚至
/// slice panic——本定位器只为「再找到已被 FTS5 匹配的词」做展示用途，
/// 丢弃展开尾部不影响功能（评审修复，含 debug_assert 锁不变量）。
fn fold_lower(s: &str) -> Vec<char> {
    s.chars().map(|c| c.to_lowercase().next().unwrap_or(c)).collect()
}

/// 应用层摘录（FTS5 snippet 基于分词列不可读，设计 §7.1）：
/// 以首个命中词为中心截窗（前 40 / 后 120 char），并标注窗内所有命中区间。
pub(crate) fn make_snippet(chunk_text: &str, tokens: &[String]) -> Snippet {
    let chars: Vec<char> = chunk_text.chars().collect();
    let lower_chars = fold_lower(chunk_text);
    debug_assert_eq!(chars.len(), lower_chars.len(), "fold_lower 必须保 char 数");

    let find_from = |tok: &str, from: usize| -> Option<(usize, usize)> {
        let tl = fold_lower(tok);
        if tl.is_empty() || lower_chars.len() < tl.len() {
            return None;
        }
        (from..=lower_chars.len() - tl.len())
            .find(|&i| lower_chars[i..i + tl.len()] == tl[..])
            .map(|i| (i, i + tl.len()))
    };

    let first = tokens.iter().filter_map(|t| find_from(t, 0)).min_by_key(|&(s, _)| s);
    let (anchor, _) = first.unwrap_or((0, 0));
    let start = anchor.saturating_sub(40);
    let end = (anchor + 120).min(chars.len());
    let window: String = chars[start..end].iter().collect();

    let mut highlights = vec![];
    for t in tokens {
        let mut from = start;
        while let Some((s, e)) = find_from(t, from) {
            if s >= end {
                break;
            }
            if e <= end {
                highlights.push((s - start, e - start));
            }
            from = e;
        }
    }
    highlights.sort_unstable();
    highlights.dedup();
    let mut text = window;
    if start > 0 {
        text = format!("…{text}");
        for h in &mut highlights {
            h.0 += 1;
            h.1 += 1;
        }
    }
    if end < chars.len() {
        text.push('…');
    }
    Snippet { text, highlights }
}
