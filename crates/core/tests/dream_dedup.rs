use mem1_core::db::Db;

fn open() -> (tempfile::TempDir, Db) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("k.db")).unwrap();
    (dir, db)
}
fn count(db: &Db, sql: &str) -> i64 {
    let sql = sql.to_string();
    db.read(move |c| Ok(c.query_row(&sql, [], |r| r.get(0))?)).unwrap()
}

#[test]
fn migration_v4_creates_dedup_suggestions() {
    let (_d, db) = open();
    assert_eq!(count(&db, "SELECT count(*) FROM dedup_suggestions"), 0);
    let bad = db.write(|c| {
        Ok(c.execute(
            "INSERT INTO dedup_suggestions(doc_a,doc_b,similarity,status,created_at) VALUES (1,2,0.9,'bogus',0)",
            [],
        ))
    });
    assert!(bad.is_err() || bad.unwrap().is_err(), "status CHECK 应拒绝非法值");
}
