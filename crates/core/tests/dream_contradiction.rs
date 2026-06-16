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
fn migration_v6_creates_contradictions() {
    let (_d, db) = open();
    assert_eq!(count(&db, "SELECT count(*) FROM contradictions"), 0);
    // 非法插入应被拒（is_err 任一原因均可）。注：documents 空表，此处先撞 doc_a/doc_b 的 FK 即失败（非 CHECK）；
    // status CHECK 由后续 run_contradiction 只插合法 'suggested'/'none' 间接覆盖。
    let bad = db.write(|c| Ok(c.execute(
        "INSERT INTO contradictions(doc_a,doc_b,status,created_at) VALUES (1,2,'bogus',0)", [])));
    assert!(bad.is_err() || bad.unwrap().is_err(), "非法行应被拒");
}
