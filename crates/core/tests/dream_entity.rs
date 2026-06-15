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
fn migration_v5_creates_entity_tables() {
    let (_d, db) = open();
    assert_eq!(count(&db, "SELECT count(*) FROM entities"), 0);
    assert_eq!(count(&db, "SELECT count(*) FROM doc_entities"), 0);
    assert_eq!(count(&db, "SELECT count(*) FROM entity_relations"), 0);
    // entities.name UNIQUE
    db.write(|c| { c.execute("INSERT INTO entities(name,created_at) VALUES ('Rust',0)", [])?; Ok(()) }).unwrap();
    let dup = db.write(|c| Ok(c.execute("INSERT INTO entities(name,created_at) VALUES ('Rust',0)", [])));
    assert!(dup.is_err() || dup.unwrap().is_err(), "name UNIQUE 应拒绝重复");
    // （doc_entities.status CHECK 不在此单测——裸插会先撞 doc_id/entity_id 的 FK；
    //   CHECK 是标准 SQLite 约束，由 run_entity 测试只插合法 'suggested' 间接覆盖。）
}
