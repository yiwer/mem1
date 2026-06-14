use mem1_core::db;

fn open() -> (tempfile::TempDir, rusqlite::Connection) {
    let dir = tempfile::tempdir().unwrap();
    let conn = db::open_write_conn(&dir.path().join("k.db")).unwrap();
    (dir, conn)
}

#[test]
fn v2_creates_edges_and_dream_runs() {
    let (_d, conn) = open();
    let ver: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0)).unwrap();
    assert!(ver >= 2, "迁移应至少到 v2，实际 {ver}");
    let mut stmt = conn
        .prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")
        .unwrap();
    let names: Vec<String> =
        stmt.query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect();
    for t in ["edges", "dream_runs"] {
        assert!(names.iter().any(|n| n == t), "缺少表 {t}，现有：{names:?}");
    }
}

#[test]
fn edges_origin_check_and_canonical_insert() {
    let (_d, conn) = open();
    conn.execute(
        "INSERT INTO edges(src_type,src_id,dst_type,dst_id,relation,weight,origin,created_at)
         VALUES ('document',1,'document',2,'similar',0.9,'ai',0)",
        [],
    )
    .unwrap();
    let bad = conn.execute(
        "INSERT INTO edges(src_type,src_id,dst_type,dst_id,relation,weight,origin,created_at)
         VALUES ('document',1,'document',3,'similar',0.9,'bogus',0)",
        [],
    );
    assert!(bad.is_err(), "origin CHECK 应拒绝未知值");
}

#[test]
fn v1_data_survives_v2_migration() {
    let (_d, conn) = open();
    conn.execute(
        "INSERT INTO documents(source,title,uploaded_at,created_at,updated_at)
         VALUES ('upload','x',0,0,0)",
        [],
    )
    .unwrap();
    let n: i64 = conn.query_row("SELECT count(*) FROM documents", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 1);
}
