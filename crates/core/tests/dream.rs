use mem1_core::db::Db;
use mem1_core::dream::estimate;
use mem1_core::settings::{ModelBinding, Price, Settings};

fn open() -> (tempfile::TempDir, Db) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("k.db")).unwrap();
    (dir, db)
}
fn seed(db: &Db, title: &str, text: Option<&str>) -> i64 {
    let (title, text) = (title.to_string(), text.map(str::to_string));
    db.write(move |c| {
        c.execute("INSERT INTO documents(source,title,text,status,uploaded_at,created_at,updated_at)
                   VALUES ('upload',?1,?2,'ready',1000,1000,1000)", rusqlite::params![title, text])?;
        Ok(c.last_insert_rowid())
    }).unwrap()
}
fn add_tag(db: &Db, doc_id: i64, tag_id: i64, origin: &str, status: &str) {
    let (origin, status) = (origin.to_string(), status.to_string());
    db.write(move |c| {
        c.execute("INSERT OR IGNORE INTO tags(id,name,created_at) VALUES (?1,?1||'',0)", [tag_id])?;
        c.execute("INSERT INTO doc_tags(doc_id,tag_id,origin,status,created_at) VALUES (?1,?2,?3,?4,0)",
                  rusqlite::params![doc_id, tag_id, origin, status])?;
        Ok(())
    }).unwrap();
}

#[test]
fn eligible_excludes_tagged_includes_gap_and_rejected_only() {
    let (_d, db) = open();
    let gap = seed(&db, "缺口", Some("正文"));
    let confirmed = seed(&db, "已确认", Some("正文")); add_tag(&db, confirmed, 1, "user", "confirmed");
    let suggested = seed(&db, "待确认", Some("正文")); add_tag(&db, suggested, 2, "ai", "suggested");
    let rejected = seed(&db, "仅拒绝", Some("正文")); add_tag(&db, rejected, 3, "ai", "rejected");
    seed(&db, "无正文", None);
    let ids = estimate::eligible_doc_ids(&db).unwrap();
    assert!(ids.contains(&gap) && ids.contains(&rejected), "缺口与 rejected-only 应纳入: {ids:?}");
    assert!(!ids.contains(&confirmed) && !ids.contains(&suggested), "已确认/待确认应排除");
    assert_eq!(ids.len(), 2);
}

#[test]
fn estimate_counts_tokens_and_prices_when_model_known() {
    let (_d, db) = open();
    seed(&db, "a", Some(&"字".repeat(100)));
    seed(&db, "b", Some(&"字".repeat(5000)));
    let mut s = Settings::default();
    s.task_models.tagging = Some(ModelBinding { provider: "p".into(), model: "m".into() });
    s.price_table.insert("m".into(), Price { prompt_per_1m: 1000.0, completion_per_1m: 0.0 });
    let e = estimate::estimate(&db, &s).unwrap();
    assert_eq!(e.docs, 2);
    assert_eq!(e.est_tokens, (100 + 40) + (3000 + 40));
    assert_eq!(e.est_cost, Some(3180.0 / 1_000_000.0 * 1000.0));
    let mut s2 = Settings::default();
    s2.task_models.tagging = Some(ModelBinding { provider: "p".into(), model: "未知".into() });
    assert_eq!(estimate::estimate(&db, &s2).unwrap().est_cost, None);
}
