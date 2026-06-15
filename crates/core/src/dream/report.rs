use crate::db::Db;
use anyhow::Result;
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct DreamRunRow {
    pub id: i64,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub status: String,
    pub stats: Option<String>,
    pub cost: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct DocSuggestion {
    pub doc_id: i64,
    pub title: String,
    pub tags: Vec<String>,
}

/// 最近 limit 条 dream run（id 降序）。
pub fn list_runs(db: &Db, limit: u32) -> Result<Vec<DreamRunRow>> {
    let limit = limit.min(200);
    db.read(move |c| {
        let mut s = c.prepare(
            "SELECT id, started_at, finished_at, status, stats, cost_estimate
             FROM dream_runs ORDER BY id DESC LIMIT ?1",
        )?;
        let rows = s
            .query_map([limit], |r| {
                Ok(DreamRunRow {
                    id: r.get(0)?,
                    started_at: r.get(1)?,
                    finished_at: r.get(2)?,
                    status: r.get(3)?,
                    stats: r.get(4)?,
                    cost: r.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    })
}

/// 某 run 期间产生、仍待确认的新建议（created_at >= run.started_at 的 ai/suggested）。
pub fn run_detail(db: &Db, run_id: i64) -> Result<Vec<DocSuggestion>> {
    db.read(move |c| {
        let started: i64 =
            c.query_row("SELECT started_at FROM dream_runs WHERE id=?1", [run_id], |r| r.get(0))?;
        let mut s = c.prepare(
            "SELECT d.id, d.title,
                    (SELECT group_concat(t.name) FROM doc_tags dt JOIN tags t ON t.id=dt.tag_id
                     WHERE dt.doc_id=d.id AND dt.origin='ai' AND dt.status='suggested' AND dt.created_at >= ?1)
             FROM documents d
             WHERE EXISTS (SELECT 1 FROM doc_tags dt WHERE dt.doc_id=d.id
                           AND dt.origin='ai' AND dt.status='suggested' AND dt.created_at >= ?1)
             ORDER BY d.id",
        )?;
        let rows = s
            .query_map([started], |r| {
                let names: Option<String> = r.get(2)?;
                Ok(DocSuggestion {
                    doc_id: r.get(0)?,
                    title: r.get(1)?,
                    tags: names
                        .map(|n| n.split(',').map(str::to_string).collect())
                        .unwrap_or_default(),
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    })
}
