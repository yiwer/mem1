use crate::db::Db;
use anyhow::Result;
use rusqlite::Connection;
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct DocTag {
    pub tag_id: i64,
    pub name: String,
    pub origin: String,
    pub status: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct TagCount {
    pub id: i64,
    pub name: String,
    pub count: i64,
}

/// 标签名规范化：半角/全角逗号替换为空格，trim，去重保序。
/// 两个写入入口（user_set_tags / ai_suggest_tags）共用此函数。
/// 动机：documents::list 用 group_concat 逗号拼接标签——名称中若含逗号会撕裂展示。
fn normalize_names(names: &[String]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    names
        .iter()
        .map(|s| s.trim().replace([',', '，'], " ").trim().to_string())
        .filter(|s| !s.is_empty() && seen.insert(s.clone()))
        .collect()
}

fn ensure_tag(c: &Connection, name: &str) -> rusqlite::Result<i64> {
    c.execute(
        "INSERT OR IGNORE INTO tags(name, created_at) VALUES (?1, ?2)",
        rusqlite::params![name, crate::jobs::now_ms()],
    )?;
    c.query_row("SELECT id FROM tags WHERE name = ?1", [name], |r| r.get(0))
}

/// 用户路径（FR-104）：声明式覆盖 origin='user' 的标签集合。
/// 这是唯一能删改 user 行的入口；评审红线：任何新增 SQL 不得
/// UPDATE/DELETE doc_tags WHERE origin='user'（本函数除外）。
pub fn user_set_tags(db: &Db, doc_id: i64, names: &[String]) -> Result<()> {
    let names = normalize_names(names);
    db.write(move |c| {
        let t = crate::jobs::now_ms();
        let tx = c.transaction()?;
        let ids: Vec<i64> = names
            .iter()
            .map(|n| ensure_tag(&tx, n))
            .collect::<rusqlite::Result<_>>()?;
        // 删除不在声明集合中的 user 行。
        // 空集合时直接删全部 user 行（NOT IN (NULL) 在 SQL 中不成立，故单独处理）。
        if ids.is_empty() {
            tx.execute(
                "DELETE FROM doc_tags WHERE doc_id=?1 AND origin='user'",
                rusqlite::params![doc_id],
            )?;
        } else {
            let ph = vec!["?"; ids.len()].join(",");
            let mut params: Vec<Box<dyn rusqlite::ToSql>> = vec![Box::new(doc_id)];
            for id in &ids {
                params.push(Box::new(*id));
            }
            tx.execute(
                &format!(
                    "DELETE FROM doc_tags WHERE doc_id=? AND origin='user' AND tag_id NOT IN ({ph})"
                ),
                rusqlite::params_from_iter(params.iter().map(|p| p.as_ref())),
            )?;
        }
        // 插入缺失的 user/confirmed 行
        for id in &ids {
            tx.execute(
                "INSERT OR IGNORE INTO doc_tags(doc_id, tag_id, origin, status, created_at)
                 VALUES (?1, ?2, 'user', 'confirmed', ?3)",
                rusqlite::params![doc_id, id, t],
            )?;
        }
        // 用户显式设置的标签若有同名 AI 待确认建议，视为已确认（用户裁决权）
        for id in &ids {
            tx.execute(
                "UPDATE doc_tags SET status='confirmed'
                 WHERE doc_id=?1 AND tag_id=?2 AND origin='ai' AND status='suggested'",
                rusqlite::params![doc_id, id],
            )?;
        }
        tx.commit()?;
        Ok(())
    })
}

/// AI 路径（FR-104 不变量）：只能 INSERT (ai, suggested)；
/// 同名标签已有 user 行时静默跳过（设计 §5.4）。返回实际新增数。
pub fn ai_suggest_tags(db: &Db, doc_id: i64, names: &[String]) -> Result<usize> {
    let names = normalize_names(names);
    db.write(move |c| {
        let t = crate::jobs::now_ms();
        let tx = c.transaction()?;
        let mut added = 0usize;
        for n in &names {
            let tag_id = ensure_tag(&tx, n)?;
            let user_exists: i64 = tx.query_row(
                "SELECT count(*) FROM doc_tags WHERE doc_id=?1 AND tag_id=?2 AND origin='user'",
                rusqlite::params![doc_id, tag_id],
                |r| r.get(0),
            )?;
            if user_exists > 0 {
                continue;
            }
            // PK(doc,tag,'ai') 已存在（含 rejected）时静默跳过——用户拒绝过的建议
            // 不会因重摄取复活（有意行为）
            added += tx.execute(
                "INSERT OR IGNORE INTO doc_tags(doc_id, tag_id, origin, status, created_at)
                 VALUES (?1, ?2, 'ai', 'suggested', ?3)",
                rusqlite::params![doc_id, tag_id, t],
            )?;
        }
        tx.commit()?;
        Ok(added)
    })
}

/// 用户对 AI 建议的裁决：confirmed / rejected（仅作用于 ai 行）。
/// 返回 true 表示实际命中了一行（ai 行存在且状态已更新），false 表示无匹配行（陈旧 UI 误点）。
pub fn user_resolve_suggestion(db: &Db, doc_id: i64, tag_id: i64, accept: bool) -> Result<bool> {
    db.write(move |c| {
        let n = c.execute(
            "UPDATE doc_tags SET status = ?3
             WHERE doc_id=?1 AND tag_id=?2 AND origin='ai' AND status='suggested'",
            rusqlite::params![doc_id, tag_id, if accept { "confirmed" } else { "rejected" }],
        )?;
        Ok(n > 0)
    })
}

pub fn tags_of_doc(db: &Db, doc_id: i64) -> Result<Vec<DocTag>> {
    db.read(|c| {
        let mut stmt = c.prepare(
            "SELECT dt.tag_id, t.name, dt.origin, dt.status
             FROM doc_tags dt JOIN tags t ON t.id = dt.tag_id
             WHERE dt.doc_id = ?1 ORDER BY t.name",
        )?;
        let v = stmt
            .query_map([doc_id], |r| {
                Ok(DocTag {
                    tag_id: r.get(0)?,
                    name: r.get(1)?,
                    origin: r.get(2)?,
                    status: r.get(3)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(v)
    })
}

/// 标签全集 + 已确认使用数（标签视图与过滤下拉用）。
/// count=0 的孤儿标签不返回（未来的标签管理视图另立函数）。
pub fn all_tags(db: &Db) -> Result<Vec<TagCount>> {
    db.read(|c| {
        let mut stmt = c.prepare(
            "SELECT id, name, n FROM (
                SELECT t.id, t.name,
                       (SELECT count(*) FROM doc_tags dt
                        WHERE dt.tag_id = t.id AND dt.status='confirmed') AS n
                FROM tags t
             ) WHERE n > 0 ORDER BY n DESC, name",
        )?;
        let v = stmt
            .query_map([], |r| {
                Ok(TagCount { id: r.get(0)?, name: r.get(1)?, count: r.get(2)? })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(v)
    })
}
