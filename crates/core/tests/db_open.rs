use mem1_core::db;

#[test]
fn open_creates_db_with_pragmas_and_migrations() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("knowledge.db");

    let conn = db::open_write_conn(&path).unwrap();

    let journal: String = conn
        .pragma_query_value(None, "journal_mode", |r| r.get(0))
        .unwrap();
    assert_eq!(journal, "wal");

    let fk: i64 = conn
        .pragma_query_value(None, "foreign_keys", |r| r.get(0))
        .unwrap();
    assert_eq!(fk, 1);

    let version: i64 = conn
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(version, 6);

    // meta 表存在且可写
    conn.execute(
        "INSERT INTO meta(key, value) VALUES ('schema_smoke', 'ok')",
        [],
    )
    .unwrap();
}

#[test]
fn reopen_is_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("knowledge.db");
    drop(db::open_write_conn(&path).unwrap());
    let conn = db::open_write_conn(&path).unwrap(); // 第二次打开不应重跑迁移
    let version: i64 = conn
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(version, 6);
}
