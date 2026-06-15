use mem1_core::db::Db;

fn open() -> (tempfile::TempDir, Db) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("k.db")).unwrap();
    (dir, db)
}

#[test]
fn migration_v3_adds_kind_column_with_default() {
    let (_d, db) = open(); // 新库迁移到最新（含 v3）
    let id = db
        .write(|c| {
            c.execute("INSERT INTO dream_runs(started_at, status) VALUES (1000, 'ok')", [])?;
            Ok(c.last_insert_rowid())
        })
        .unwrap();
    let kind: String = db
        .read(move |c| Ok(c.query_row("SELECT kind FROM dream_runs WHERE id=?1", [id], |r| r.get(0))?))
        .unwrap();
    assert_eq!(kind, "tagging", "kind 列存在且默认 'tagging'");
}
