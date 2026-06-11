use mem1_core::db;
use rusqlite::Connection;

fn open() -> (tempfile::TempDir, Connection) {
    let dir = tempfile::tempdir().unwrap();
    let conn = db::open_write_conn(&dir.path().join("k.db")).unwrap();
    (dir, conn)
}

/// 插入一条最小合法 documents 行，返回 id
fn insert_doc(conn: &Connection) -> i64 {
    conn.execute(
        "INSERT INTO documents(source, title, uploaded_at, created_at, updated_at)
         VALUES ('upload', '测试文档', 0, 0, 0)",
        [],
    )
    .unwrap();
    conn.last_insert_rowid()
}

#[test]
fn all_tables_exist() {
    let (_d, conn) = open();
    let mut stmt = conn
        .prepare("SELECT name FROM sqlite_master WHERE type IN ('table','view') ORDER BY name")
        .unwrap();
    let names: Vec<String> = stmt
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    for t in [
        "meta", "documents", "chunks", "chunks_fts", "tags", "doc_tags",
        "conversations", "messages", "jobs", "llm_usage",
    ] {
        assert!(names.iter().any(|n| n == t), "缺少表 {t}，现有：{names:?}");
    }
    // vec_chunks 由 M2 运行时创建，v1 不应存在
    assert!(!names.iter().any(|n| n == "vec_chunks"));
}

#[test]
fn source_check_constraint_rejects_bad_value() {
    let (_d, conn) = open();
    let err = conn.execute(
        "INSERT INTO documents(source, title, uploaded_at, created_at, updated_at)
         VALUES ('email', 'x', 0, 0, 0)",
        [],
    );
    assert!(err.is_err(), "CHECK 约束应拒绝未知 source");
}

#[test]
fn content_hash_unique_allows_multiple_nulls() {
    let (_d, conn) = open();
    insert_doc(&conn);
    insert_doc(&conn); // 两个 NULL hash 共存
    conn.execute(
        "UPDATE documents SET content_hash = 'abc' WHERE id = 1",
        [],
    )
    .unwrap();
    let dup = conn.execute(
        "UPDATE documents SET content_hash = 'abc' WHERE id = 2",
        [],
    );
    assert!(dup.is_err(), "相同 content_hash 应被部分唯一索引拒绝");
}

#[test]
fn chunks_fts_triggers_sync_on_insert_update_delete() {
    let (_d, conn) = open();
    let doc = insert_doc(&conn);
    conn.execute(
        "INSERT INTO chunks(doc_id, seq, text, fts_tokens, char_start, char_end)
         VALUES (?1, 0, '向量检索原理', '向量 检索 原理', 0, 6)",
        [doc],
    )
    .unwrap();
    let hit: i64 = conn
        .query_row(
            "SELECT count(*) FROM chunks_fts WHERE chunks_fts MATCH '检索'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(hit, 1, "插入后 FTS 应可命中");

    conn.execute(
        "UPDATE chunks SET fts_tokens = '语义 匹配' WHERE doc_id = ?1",
        [doc],
    )
    .unwrap();
    let old: i64 = conn
        .query_row(
            "SELECT count(*) FROM chunks_fts WHERE chunks_fts MATCH '检索'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(old, 0, "更新后旧词不应命中");

    conn.execute("DELETE FROM chunks WHERE doc_id = ?1", [doc]).unwrap();
    let gone: i64 = conn
        .query_row(
            "SELECT count(*) FROM chunks_fts WHERE chunks_fts MATCH '语义'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(gone, 0, "删除后 FTS 应清空");
}

#[test]
fn chunks_cascade_on_document_delete() {
    let (_d, conn) = open();
    let doc = insert_doc(&conn);
    conn.execute(
        "INSERT INTO chunks(doc_id, seq, text, fts_tokens, char_start, char_end)
         VALUES (?1, 0, 'x', 'x', 0, 1)",
        [doc],
    )
    .unwrap();
    conn.execute("DELETE FROM documents WHERE id = ?1", [doc]).unwrap();
    let n: i64 = conn
        .query_row("SELECT count(*) FROM chunks", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0, "删文档应级联删 chunks");
}

#[test]
fn conversation_unique_key() {
    let (_d, conn) = open();
    conn.execute(
        "INSERT INTO conversations(source, external_id, created_at)
         VALUES ('claude_code', 'sess-1', 0)",
        [],
    )
    .unwrap();
    let dup = conn.execute(
        "INSERT INTO conversations(source, external_id, created_at)
         VALUES ('claude_code', 'sess-1', 0)",
        [],
    );
    assert!(dup.is_err(), "(source, external_id) 唯一键应生效");
}

#[test]
fn message_dedup_key_unique_within_conversation() {
    let (_d, conn) = open();
    conn.execute(
        "INSERT INTO conversations(source, external_id, created_at)
         VALUES ('claude_code', 's', 0)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO messages(conversation_id, seq, role, content, dedup_key)
         VALUES (1, 0, 'user', 'hi', 'k1')",
        [],
    )
    .unwrap();
    let dup = conn.execute(
        "INSERT INTO messages(conversation_id, seq, role, content, dedup_key)
         VALUES (1, 1, 'user', 'hi again', 'k1')",
        [],
    );
    assert!(dup.is_err(), "同会话内 dedup_key 应唯一");
}

#[test]
fn doc_tags_allows_user_and_ai_rows_for_same_tag() {
    let (_d, conn) = open();
    let doc = insert_doc(&conn);
    conn.execute("INSERT INTO tags(name, created_at) VALUES ('rust', 0)", [])
        .unwrap();
    conn.execute(
        "INSERT INTO doc_tags(doc_id, tag_id, origin, status, created_at)
         VALUES (?1, 1, 'user', 'confirmed', 0)",
        [doc],
    )
    .unwrap();
    // 同一标签的 AI 建议行可并存（双轨，PK 含 origin）
    conn.execute(
        "INSERT INTO doc_tags(doc_id, tag_id, origin, status, created_at)
         VALUES (?1, 1, 'ai', 'suggested', 0)",
        [doc],
    )
    .unwrap();
}
