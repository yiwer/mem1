use crate::db::Db;
use anyhow::Result;
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Document {
    pub id: i64,
    pub source: String,
    pub title: String,
    pub file_name: Option<String>,
    pub file_ext: Option<String>,
    pub content_hash: Option<String>,
    pub text: Option<String>,
    pub summary: Option<String>,
    pub note: Option<String>,
    pub uploaded_at: i64,
    pub file_created_at: Option<i64>,
    pub content_date: Option<String>,
    pub status: String,
    pub stages: String,
    pub attachment_path: Option<String>,
}

pub struct NewUpload {
    pub title: String,
    pub file_name: String,
    pub file_ext: String,
    pub content_hash: String,
    pub attachment_path: String,
    pub file_created_at: Option<i64>,
    pub uploaded_at: i64,
}

/// 时间线的三个排序/过滤维度（FR-103）。
///
/// **口径说明**：`content_date` 是日历日——过滤与排序均走 ISO 字符串
/// （零填充 ISO 字典序 == 日期序，刻意无时区折算；评审记录 M1-1）。
/// `Uploaded`/`FileCreated` 是 Unix 毫秒列，走数值比较。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DateDim {
    Uploaded,
    FileCreated,
    ContentDate,
}

impl DateDim {
    /// 排序表达式：数值维度用 ms 列；ContentDate 直接用 ISO 字符串列
    /// （字典序即日期序，免时区折算）。
    pub(crate) fn order_expr(self) -> &'static str {
        match self {
            DateDim::Uploaded => "d.uploaded_at",
            DateDim::FileCreated => "d.file_created_at",
            DateDim::ContentDate => "d.content_date",
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct DocFilters {
    pub sources: Vec<String>,
    pub tag_id: Option<i64>,
    pub date_from_ms: Option<i64>,
    pub date_to_ms: Option<i64>,
    /// 仅 ContentDate 维度使用：日历日 ISO 串（含边界）
    pub date_from_iso: Option<String>,
    pub date_to_iso: Option<String>,
}

impl DocFilters {
    /// 是否无「对该维度生效」的筛选条件（match-all 护栏）。
    /// 必须按 dim 选择日期字段，与 build_where 的字段选择一致——否则「日期字段
    /// 配错维度」会绕过护栏却匹配全库（评审 I1）。
    pub fn is_empty(&self, dim: DateDim) -> bool {
        let date_active = match dim {
            DateDim::ContentDate => self.date_from_iso.is_some() || self.date_to_iso.is_some(),
            _ => self.date_from_ms.is_some() || self.date_to_ms.is_some(),
        };
        self.sources.is_empty() && self.tag_id.is_none() && !date_active
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DocListItem {
    pub id: i64,
    pub title: String,
    pub source: String,
    pub status: String,
    pub file_ext: Option<String>,
    pub uploaded_at: i64,
    pub file_created_at: Option<i64>,
    pub content_date: Option<String>,
    /// 已确认标签名（用户轨 + 已确认 AI 轨），逗号串拆好
    pub tags: Vec<String>,
}

pub fn insert_upload(db: &Db, u: NewUpload) -> Result<i64> {
    db.write(move |c| {
        let t = crate::jobs::now_ms();
        c.execute(
            "INSERT INTO documents(source, title, file_name, file_ext, content_hash,
                 attachment_path, uploaded_at, file_created_at, created_at, updated_at)
             VALUES ('upload', ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
            rusqlite::params![
                u.title, u.file_name, u.file_ext, u.content_hash,
                u.attachment_path, u.uploaded_at, u.file_created_at, t
            ],
        )?;
        Ok(c.last_insert_rowid())
    })
}

pub fn find_by_hash(db: &Db, hash: &str) -> Result<Option<i64>> {
    let hash = hash.to_string();
    db.read(|c| {
        Ok(c.query_row(
            "SELECT id FROM documents WHERE content_hash = ?1",
            [&hash],
            |r| r.get(0),
        )
        .optional()?)
    })
}

pub fn get(db: &Db, id: i64) -> Result<Document> {
    db.read(|c| {
        Ok(c.query_row(
            "SELECT id, source, title, file_name, file_ext, content_hash, text, summary,
                    note, uploaded_at, file_created_at, content_date, status, stages,
                    attachment_path
             FROM documents WHERE id = ?1",
            [id],
            |r| {
                Ok(Document {
                    id: r.get(0)?,
                    source: r.get(1)?,
                    title: r.get(2)?,
                    file_name: r.get(3)?,
                    file_ext: r.get(4)?,
                    content_hash: r.get(5)?,
                    text: r.get(6)?,
                    summary: r.get(7)?,
                    note: r.get(8)?,
                    uploaded_at: r.get(9)?,
                    file_created_at: r.get(10)?,
                    content_date: r.get(11)?,
                    status: r.get(12)?,
                    stages: r.get(13)?,
                    attachment_path: r.get(14)?,
                })
            },
        )?)
    })
}

/// FR-107：仅元数据。三个字段每次全量提交（None 即清空），绝不触碰 text/chunks。
pub fn set_meta(
    db: &Db,
    id: i64,
    title: &str,
    content_date: Option<&str>,
    note: Option<&str>,
) -> Result<()> {
    let (title, content_date, note) =
        (title.to_string(), content_date.map(str::to_string), note.map(str::to_string));
    db.write(move |c| {
        c.execute(
            "UPDATE documents SET title=?2, content_date=?3, note=?4, updated_at=?5 WHERE id=?1",
            rusqlite::params![id, title, content_date, note, crate::jobs::now_ms()],
        )?;
        Ok(())
    })
}

/// 构造列表/计数/批删共用的 WHERE 子句与绑定参数。
/// `list`（分页展示）与 `ids_by_filter`（按筛选批删）共用，
/// 确保「界面看到的集合 == 删除的集合」。表别名固定为 `d`。
fn build_where(dim: DateDim, f: &DocFilters) -> (String, Vec<Box<dyn rusqlite::ToSql>>) {
    let mut wheres = vec!["1=1".to_string()];
    let mut params: Vec<Box<dyn rusqlite::ToSql>> = vec![];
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
    match dim {
        DateDim::ContentDate => {
            if let Some(from) = &f.date_from_iso {
                wheres.push("d.content_date >= ?".into());
                params.push(Box::new(from.clone()));
            }
            if let Some(to) = &f.date_to_iso {
                wheres.push("d.content_date <= ?".into());
                params.push(Box::new(to.clone()));
            }
        }
        _ => {
            let col = dim.order_expr();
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
    (wheres.join(" AND "), params)
}

/// 返回符合筛选的全部文档 id（不分页）——match-all 批删用。
pub fn ids_by_filter(db: &Db, dim: DateDim, filters: &DocFilters) -> Result<Vec<i64>> {
    let f = filters.clone();
    db.read(move |c| {
        let (where_sql, params) = build_where(dim, &f);
        let mut stmt = c.prepare(&format!("SELECT d.id FROM documents d WHERE {where_sql}"))?;
        let ids = stmt
            .query_map(rusqlite::params_from_iter(params.iter().map(|p| p.as_ref())), |r| r.get(0))?
            .collect::<std::result::Result<Vec<i64>, _>>()?;
        Ok(ids)
    })
}

/// 分页列表。page 从 1 起。返回 (items, total)。
pub fn list(
    db: &Db,
    dim: DateDim,
    filters: &DocFilters,
    page: u32,
    page_size: u32,
) -> Result<(Vec<DocListItem>, i64)> {
    let f = filters.clone();
    db.read(move |c| {
        let order = dim.order_expr();
        let (where_sql, mut params) = build_where(dim, &f);

        let total: i64 = c.query_row(
            &format!("SELECT count(*) FROM documents d WHERE {where_sql}"),
            rusqlite::params_from_iter(params.iter().map(|p| p.as_ref())),
            |r| r.get(0),
        )?;

        let sql = format!(
            "SELECT d.id, d.title, d.source, d.status, d.file_ext, d.uploaded_at,
                    d.file_created_at, d.content_date,
                    COALESCE((SELECT group_concat(DISTINCT t.name) FROM doc_tags dt
                              JOIN tags t ON t.id = dt.tag_id
                              WHERE dt.doc_id = d.id AND dt.status='confirmed'), '')
             FROM documents d WHERE {where_sql}
             ORDER BY {order} DESC NULLS LAST, d.id DESC
             LIMIT ? OFFSET ?"
        );
        params.push(Box::new(page_size as i64));
        params.push(Box::new(((page.max(1) - 1) * page_size) as i64));
        let mut stmt = c.prepare(&sql)?;
        let items = stmt
            .query_map(
                rusqlite::params_from_iter(params.iter().map(|p| p.as_ref())),
                |r| {
                    let tags: String = r.get(8)?;
                    Ok(DocListItem {
                        id: r.get(0)?,
                        title: r.get(1)?,
                        source: r.get(2)?,
                        status: r.get(3)?,
                        file_ext: r.get(4)?,
                        uploaded_at: r.get(5)?,
                        file_created_at: r.get(6)?,
                        content_date: r.get(7)?,
                        tags: if tags.is_empty() {
                            vec![]
                        } else {
                            tags.split(',').map(str::to_string).collect()
                        },
                    })
                },
            )?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok((items, total))
    })
}
