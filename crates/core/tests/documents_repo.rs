use mem1_core::db::documents::{self, DateDim, DocFilters, NewUpload};
use mem1_core::db::Db;

fn open_db() -> (tempfile::TempDir, Db) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("k.db")).unwrap();
    (dir, db)
}

fn upload(db: &Db, title: &str, hash: &str, uploaded_at: i64) -> i64 {
    documents::insert_upload(
        db,
        NewUpload {
            title: title.into(),
            file_name: format!("{title}.md"),
            file_ext: "md".into(),
            content_hash: hash.into(),
            attachment_path: format!("attachments/aa/{hash}.md"),
            file_created_at: Some(uploaded_at - 1_000),
            uploaded_at,
        },
    )
    .unwrap()
}

#[test]
fn insert_then_get_roundtrip() {
    let (_d, db) = open_db();
    let id = upload(&db, "笔记A", "h1", 1_000);
    let doc = documents::get(&db, id).unwrap();
    assert_eq!(doc.title, "笔记A");
    assert_eq!(doc.source, "upload");
    assert_eq!(doc.status, "queued");
    assert_eq!(doc.content_hash.as_deref(), Some("h1"));
}

#[test]
fn find_by_hash_detects_duplicate() {
    let (_d, db) = open_db();
    let id = upload(&db, "A", "same-hash", 1_000);
    assert_eq!(documents::find_by_hash(&db, "same-hash").unwrap(), Some(id));
    assert_eq!(documents::find_by_hash(&db, "other").unwrap(), None);
}

#[test]
fn list_orders_by_selected_date_dim() {
    let (_d, db) = open_db();
    let a = upload(&db, "早上传", "h1", 1_000); // file_created_at = 0
    let b = upload(&db, "晚上传", "h2", 9_000); // file_created_at = 8_000
    // content_date 只给 a 设置（ISO 串）
    documents::set_meta(&db, a, "早上传", Some("2026-06-01"), None).unwrap();

    let (items, total) =
        documents::list(&db, DateDim::Uploaded, &DocFilters::default(), 1, 10).unwrap();
    assert_eq!(total, 2);
    assert_eq!(items[0].id, b, "uploaded 维度应是新者在前");

    let (items, _) =
        documents::list(&db, DateDim::FileCreated, &DocFilters::default(), 1, 10).unwrap();
    assert_eq!(items[0].id, b);

    // content_date 维度：b 无值 → 排最后（NULLS LAST）
    let (items, _) =
        documents::list(&db, DateDim::ContentDate, &DocFilters::default(), 1, 10).unwrap();
    assert_eq!(items[0].id, a);
    assert_eq!(items[1].id, b);
}

#[test]
fn list_filters_by_source_and_date_range() {
    let (_d, db) = open_db();
    upload(&db, "早", "h1", 1_000);
    let late = upload(&db, "晚", "h2", 100_000);

    let f = DocFilters { date_from_ms: Some(50_000), ..Default::default() };
    let (items, total) = documents::list(&db, DateDim::Uploaded, &f, 1, 10).unwrap();
    assert_eq!(total, 1);
    assert_eq!(items[0].id, late);

    let f = DocFilters { sources: vec!["note".into()], ..Default::default() };
    let (_, total) = documents::list(&db, DateDim::Uploaded, &f, 1, 10).unwrap();
    assert_eq!(total, 0, "来源过滤应排除 upload");
}

#[test]
fn list_paginates_with_total() {
    let (_d, db) = open_db();
    for i in 0..5 {
        upload(&db, &format!("d{i}"), &format!("h{i}"), 1_000 + i);
    }
    let (page2, total) =
        documents::list(&db, DateDim::Uploaded, &DocFilters::default(), 2, 2).unwrap();
    assert_eq!(total, 5);
    assert_eq!(page2.len(), 2);
}

#[test]
fn set_meta_updates_fields_but_never_text_or_chunks() {
    let (_d, db) = open_db();
    let id = upload(&db, "原题", "h1", 1_000);
    // 预置正文与一个 chunk，模拟已摄取完成
    db.write(move |c| {
        c.execute("UPDATE documents SET text='正文' WHERE id=?1", [id])?;
        c.execute(
            "INSERT INTO chunks(doc_id, seq, text, fts_tokens, char_start, char_end)
             VALUES (?1, 0, '正文', '正文', 0, 2)",
            [id],
        )?;
        Ok(())
    })
    .unwrap();

    documents::set_meta(&db, id, "新题", Some("2026-01-02"), Some("备注")).unwrap();
    let doc = documents::get(&db, id).unwrap();
    assert_eq!(doc.title, "新题");
    assert_eq!(doc.content_date.as_deref(), Some("2026-01-02"));
    assert_eq!(doc.note.as_deref(), Some("备注"));
    assert_eq!(doc.text.as_deref(), Some("正文"), "FR-107：元数据编辑不得动正文");
    let n: i64 = db
        .read(|c| Ok(c.query_row("SELECT count(*) FROM chunks WHERE doc_id=?1", [id], |r| r.get(0))?))
        .unwrap();
    assert_eq!(n, 1, "FR-107：元数据编辑不得动 chunks");

    // 清空 content_date / note（传 None）
    documents::set_meta(&db, id, "新题", None, None).unwrap();
    let doc = documents::get(&db, id).unwrap();
    assert!(doc.content_date.is_none() && doc.note.is_none());
}

#[test]
fn content_date_dim_filters_by_calendar_day_string() {
    let (_d, db) = open_db();
    let a = upload(&db, "六月一日", "h1", 1_000);
    let b = upload(&db, "五月卅一", "h2", 1_000);
    documents::set_meta(&db, a, "六月一日", Some("2026-06-01"), None).unwrap();
    documents::set_meta(&db, b, "五月卅一", Some("2026-05-31"), None).unwrap();

    // 日历日过滤：from=2026-06-01 应恰好包含当日文档（无时区偏移）
    let f = DocFilters {
        date_from_iso: Some("2026-06-01".into()),
        ..Default::default()
    };
    let (items, total) = documents::list(&db, DateDim::ContentDate, &f, 1, 10).unwrap();
    assert_eq!(total, 1);
    assert_eq!(items[0].id, a);

    // 区间含两端
    let f = DocFilters {
        date_from_iso: Some("2026-05-31".into()),
        date_to_iso: Some("2026-06-01".into()),
        ..Default::default()
    };
    let (_, total) = documents::list(&db, DateDim::ContentDate, &f, 1, 10).unwrap();
    assert_eq!(total, 2);
}

#[test]
fn list_tags_dedup_across_tracks() {
    let (_d, db) = open_db();
    let id = upload(&db, "带标签", "h1", 1_000);
    db.write(move |c| {
        c.execute("INSERT INTO tags(name, created_at) VALUES ('rust', 0)", [])?;
        c.execute(
            "INSERT INTO doc_tags(doc_id, tag_id, origin, status, created_at)
             VALUES (?1, 1, 'user', 'confirmed', 0), (?1, 1, 'ai', 'confirmed', 0)",
            [id],
        )?;
        Ok(())
    })
    .unwrap();
    let (items, _) =
        documents::list(&db, DateDim::Uploaded, &DocFilters::default(), 1, 10).unwrap();
    assert_eq!(items[0].tags, vec!["rust".to_string()], "双轨同名标签应去重");
}
