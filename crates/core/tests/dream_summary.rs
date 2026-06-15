use mem1_core::db::Db;
use mem1_core::dream::summary::{estimate_summary, Period};
use mem1_core::settings::{ModelBinding, Price, Settings};

fn open() -> (tempfile::TempDir, Db) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("k.db")).unwrap();
    (dir, db)
}
/// 指定 uploaded_at 的 seed（窗口测试用）。source='upload'、status='ready'。
fn seed_at(db: &Db, title: &str, text: Option<&str>, uploaded_at: i64) -> i64 {
    let (title, text) = (title.to_string(), text.map(str::to_string));
    db.write(move |c| {
        c.execute(
            "INSERT INTO documents(source,title,text,status,uploaded_at,created_at,updated_at)
             VALUES ('upload',?1,?2,'ready',?3,?3,?3)",
            rusqlite::params![title, text, uploaded_at],
        )?;
        Ok(c.last_insert_rowid())
    })
    .unwrap()
}

#[test]
fn estimate_window_excludes_old_reviews_and_textless() {
    let (_d, db) = open();
    let now = mem1_core::jobs::now_ms();
    seed_at(&db, "窗内1", Some("正文"), now - 2 * 86_400_000);
    seed_at(&db, "窗内2", Some("正文"), now - 6 * 86_400_000);
    seed_at(&db, "窗外", Some("正文"), now - 40 * 86_400_000);
    seed_at(&db, "无正文", None, now - 86_400_000);
    let review = seed_at(&db, "上次回顾", Some("回顾正文"), now - 86_400_000);
    db.write(move |c| {
        c.execute(
            "INSERT INTO dream_runs(started_at,status,report_doc_id) VALUES (0,'ok',?1)",
            [review],
        )?;
        Ok(())
    })
    .unwrap();
    // 同时存在一条 report_doc_id 为 NULL 的 run（仿 SP-1 run_dream）——锁住 eligible_docs 的 NOT IN NULL 守卫：
    // 若守卫被删，NOT IN 子查询含 NULL 会令整个 eligible 为空，下面的 docs==2 断言即失败。
    db.write(|c| {
        c.execute("INSERT INTO dream_runs(started_at,status) VALUES (0,'ok')", [])?;
        Ok(())
    })
    .unwrap();
    let e = estimate_summary(&db, Period::Week, &Settings::default()).unwrap();
    assert_eq!(e.docs, 2, "仅窗口内、有正文、非回顾的 2 篇");
    assert!(e.est_tokens > 0);
}

#[test]
fn estimate_prices_when_summary_model_known_else_none() {
    let (_d, db) = open();
    let now = mem1_core::jobs::now_ms();
    seed_at(&db, "A", Some("正文一二三"), now - 86_400_000);
    let mut s = Settings::default();
    s.task_models.summary = Some(ModelBinding { provider: "p".into(), model: "m".into() });
    s.price_table.insert("m".into(), Price { prompt_per_1m: 1000.0, completion_per_1m: 0.0 });
    assert!(estimate_summary(&db, Period::Week, &s).unwrap().est_cost.is_some());

    let mut s2 = Settings::default();
    s2.task_models.summary = Some(ModelBinding { provider: "p".into(), model: "未知".into() });
    assert_eq!(estimate_summary(&db, Period::Week, &s2).unwrap().est_cost, None);
}

#[test]
fn estimate_empty_window_is_zero() {
    let (_d, db) = open();
    let now = mem1_core::jobs::now_ms();
    seed_at(&db, "很旧", Some("正文"), now - 99 * 86_400_000);
    let e = estimate_summary(&db, Period::Week, &Settings::default()).unwrap();
    assert_eq!(e.docs, 0);
    assert_eq!(e.est_tokens, 0);
}
