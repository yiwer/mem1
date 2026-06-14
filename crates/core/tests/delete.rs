use mem1_core::db::documents::{self, DateDim, DocFilters, NewUpload};
use mem1_core::db::Db;
use mem1_core::delete;
use mem1_core::paths::DataDir;
use mem1_core::search::fts::{self, SearchFilters};
use mem1_core::search::vector::{SqliteVecIndex, VectorIndex};

fn setup() -> (tempfile::TempDir, DataDir, Db) {
    let dir = tempfile::tempdir().unwrap();
    let data = DataDir::init(dir.path().join("data")).unwrap();
    let db = Db::open(&data.db_path()).unwrap();
    (dir, data, db)
}

/// 造一份「已摄取」上传文档：documents(upload, ready) + 1 个 chunk（真实 jieba 切词）。
fn seed_ingested(db: &Db, title: &str, chunk_text: &str) -> i64 {
    use mem1_core::ingest::tokenize;
    let (title, text) = (title.to_string(), chunk_text.to_string());
    let toks = tokenize::fts_tokens(chunk_text);
    db.write(move |c| {
        c.execute(
            "INSERT INTO documents(source, title, status, uploaded_at, created_at, updated_at)
             VALUES ('upload', ?1, 'ready', 1000, 1000, 1000)",
            [&title],
        )?;
        let id = c.last_insert_rowid();
        let len = text.chars().count() as i64;
        c.execute(
            "INSERT INTO chunks(doc_id, seq, text, fts_tokens, char_start, char_end)
             VALUES (?1, 0, ?2, ?3, 0, ?4)",
            rusqlite::params![id, text, toks, len],
        )?;
        Ok(id)
    })
    .unwrap()
}

fn seed_upload(db: &Db, title: &str, hash: &str) -> i64 {
    documents::insert_upload(
        db,
        NewUpload {
            title: title.into(),
            file_name: format!("{title}.md"),
            file_ext: "md".into(),
            content_hash: hash.into(),
            attachment_path: format!("attachments/aa/{hash}.md"),
            file_created_at: None,
            uploaded_at: 1000,
        },
    )
    .unwrap()
}

fn seed_source(db: &Db, title: &str, source: &str) -> i64 {
    let (title, source) = (title.to_string(), source.to_string());
    db.write(move |c| {
        c.execute(
            "INSERT INTO documents(source, title, status, uploaded_at, created_at, updated_at)
             VALUES (?1, ?2, 'ready', 1000, 1000, 1000)",
            rusqlite::params![source, title],
        )?;
        Ok(c.last_insert_rowid())
    })
    .unwrap()
}

fn no_filters() -> SearchFilters {
    SearchFilters { date_dim: DateDim::Uploaded, ..Default::default() }
}

fn count(db: &Db, sql: &str, id: i64) -> i64 {
    let sql = sql.to_string();
    db.read(move |c| Ok(c.query_row(&sql, [id], |r| r.get(0))?)).unwrap()
}

#[test]
fn delete_document_cascades_and_clears_fts() {
    let (_d, data, db) = setup();
    let doc_id = seed_ingested(&db, "向量检索笔记", "向量检索的原理是相似度计算。");
    db.write(move |c| {
        c.execute("INSERT INTO tags(name, created_at) VALUES ('rust', 0)", [])?;
        c.execute(
            "INSERT INTO doc_tags(doc_id, tag_id, origin, status, created_at)
             VALUES (?1, 1, 'user', 'confirmed', 0)",
            [doc_id],
        )?;
        Ok(())
    })
    .unwrap();
    let vi = SqliteVecIndex::new(db.clone());
    vi.ensure_ready(4).unwrap();
    let chunk_id = count(&db, "SELECT id FROM chunks WHERE doc_id=?1", doc_id);
    vi.upsert_doc(doc_id, &[(chunk_id, vec![1.0, 0.0, 0.0, 0.0])]).unwrap();

    assert_eq!(fts::search(&db, "向量", &no_filters(), 10).unwrap().len(), 1);
    assert_eq!(vi.count().unwrap(), 1);

    assert!(delete::delete_document(&db, &data, doc_id).unwrap());

    assert_eq!(count(&db, "SELECT count(*) FROM documents WHERE id=?1", doc_id), 0);
    assert_eq!(count(&db, "SELECT count(*) FROM chunks WHERE doc_id=?1", doc_id), 0);
    assert_eq!(count(&db, "SELECT count(*) FROM doc_tags WHERE doc_id=?1", doc_id), 0);
    assert!(
        fts::search(&db, "向量", &no_filters(), 10).unwrap().is_empty(),
        "FTS 不得残留幽灵行（recursive_triggers 陷阱回归）"
    );
    assert_eq!(vi.count().unwrap(), 0, "向量应清空");
}

#[test]
fn delete_conversation_document_removes_messages_and_conversation() {
    let (_d, data, db) = setup();
    let (doc_id, conv_id) = db
        .write(|c| {
            c.execute(
                "INSERT INTO conversations(source, external_id, created_at)
                 VALUES ('claude_code','ext1',0)",
                [],
            )?;
            let conv = c.last_insert_rowid();
            c.execute(
                "INSERT INTO messages(conversation_id, seq, role, content, dedup_key)
                 VALUES (?1,0,'user','hi','k0'),(?1,1,'assistant','yo','k1')",
                [conv],
            )?;
            c.execute(
                "INSERT INTO documents(source, title, status, uploaded_at, created_at,
                     updated_at, conversation_id)
                 VALUES ('claude_code','会话doc','ready',1000,1000,1000,?1)",
                [conv],
            )?;
            let doc = c.last_insert_rowid();
            c.execute(
                "INSERT INTO chunks(doc_id, seq, text, fts_tokens, char_start, char_end)
                 VALUES (?1,0,'hi yo','hi yo',0,5)",
                [doc],
            )?;
            Ok((doc, conv))
        })
        .unwrap();

    assert!(delete::delete_document(&db, &data, doc_id).unwrap());
    assert_eq!(count(&db, "SELECT count(*) FROM messages WHERE conversation_id=?1", conv_id), 0,
        "会话消息应级联删除");
    assert_eq!(count(&db, "SELECT count(*) FROM conversations WHERE id=?1", conv_id), 0,
        "无其他文档引用 → 会话应删除");
}

#[test]
fn delete_removes_attachment_blob() {
    let (_d, data, db) = setup();
    let rel = "attachments/aa/deadbeef.md";
    let abs = data.root().join(rel);
    std::fs::create_dir_all(abs.parent().unwrap()).unwrap();
    std::fs::write(&abs, b"content").unwrap();
    let doc_id = documents::insert_upload(
        &db,
        NewUpload {
            title: "有附件".into(), file_name: "a.md".into(), file_ext: "md".into(),
            content_hash: "deadbeef".into(), attachment_path: rel.into(),
            file_created_at: None, uploaded_at: 1000,
        },
    )
    .unwrap();

    assert!(abs.exists());
    assert!(delete::delete_document(&db, &data, doc_id).unwrap());
    assert!(!abs.exists(), "附件文件应被删除");
}

#[test]
fn delete_tolerates_missing_blob() {
    let (_d, data, db) = setup();
    let doc_id = documents::insert_upload(
        &db,
        NewUpload {
            title: "缺附件".into(), file_name: "a.md".into(), file_ext: "md".into(),
            content_hash: "h".into(), attachment_path: "attachments/zz/missing.md".into(),
            file_created_at: None, uploaded_at: 1000,
        },
    )
    .unwrap();
    assert!(delete::delete_document(&db, &data, doc_id).unwrap(), "缺文件不应报错");
}

#[test]
fn delete_clears_queued_ingest_job_keeps_running() {
    let (_d, data, db) = setup();
    let doc_id = seed_ingested(&db, "有任务", "正文");
    let other = seed_ingested(&db, "他文", "正文二");
    db.write(move |c| {
        c.execute("INSERT INTO jobs(kind,payload,status,created_at,updated_at)
                   VALUES ('ingest',json_object('doc_id',?1),'queued',0,0)", [doc_id])?;
        c.execute("INSERT INTO jobs(kind,payload,status,created_at,updated_at)
                   VALUES ('ingest',json_object('doc_id',?1),'running',0,0)", [doc_id])?;
        c.execute("INSERT INTO jobs(kind,payload,status,created_at,updated_at)
                   VALUES ('ingest',json_object('doc_id',?1),'queued',0,0)", [other])?;
        Ok(())
    })
    .unwrap();

    delete::delete_document(&db, &data, doc_id).unwrap();

    assert_eq!(count(&db,
        "SELECT count(*) FROM jobs WHERE json_extract(payload,'$.doc_id')=?1 AND status='queued'",
        doc_id), 0, "queued 任务应清除");
    assert_eq!(count(&db,
        "SELECT count(*) FROM jobs WHERE json_extract(payload,'$.doc_id')=?1 AND status='running'",
        doc_id), 1, "running 任务应保留");
    assert_eq!(count(&db,
        "SELECT count(*) FROM jobs WHERE json_extract(payload,'$.doc_id')=?1", other),
        1, "他文任务不受影响");
}

#[test]
fn delete_missing_is_noop_and_idempotent() {
    let (_d, data, db) = setup();
    assert!(!delete::delete_document(&db, &data, 99999).unwrap(), "不存在 → false");
    let id = seed_ingested(&db, "一次", "正文");
    assert!(delete::delete_document(&db, &data, id).unwrap(), "首删 → true");
    assert!(!delete::delete_document(&db, &data, id).unwrap(), "重删安全 → false");
}

#[test]
fn batch_deletes_all_and_counts() {
    let (_d, data, db) = setup();
    let a = seed_ingested(&db, "a", "x");
    let b = seed_ingested(&db, "b", "y");
    let out = delete::delete_documents(&db, &data, &[a, b]).unwrap();
    assert_eq!(out.deleted, 2);
    assert!(out.failed.is_empty());
    assert_eq!(count(&db, "SELECT count(*) FROM documents WHERE id=?1", a), 0, "a 已删");
    assert_eq!(count(&db, "SELECT count(*) FROM documents WHERE id=?1", b), 0, "b 已删");
}

#[test]
fn batch_skips_missing_without_failing() {
    let (_d, data, db) = setup();
    let a = seed_ingested(&db, "a", "x");
    let out = delete::delete_documents(&db, &data, &[a, 99999]).unwrap();
    assert_eq!(out.deleted, 1, "缺失 id 不计入 deleted");
    assert!(out.failed.is_empty(), "缺失 id 是 no-op，不算失败");
}

#[test]
fn delete_by_filter_only_matches() {
    let (_d, data, db) = setup();
    seed_upload(&db, "上传", "h1"); // source=upload
    seed_source(&db, "笔记", "note"); // source=note
    let f = DocFilters { sources: vec!["upload".into()], ..Default::default() };
    let out = delete::delete_by_filter(&db, &data, DateDim::Uploaded, &f).unwrap();
    assert_eq!(out.deleted, 1);
    let remaining: i64 =
        db.read(|c| Ok(c.query_row("SELECT count(*) FROM documents", [], |r| r.get(0))?)).unwrap();
    assert_eq!(remaining, 1, "仅 upload 被删，note 保留");
}

#[test]
fn delete_by_filter_rejects_empty() {
    let (_d, data, db) = setup();
    seed_ingested(&db, "x", "y");
    let err = delete::delete_by_filter(&db, &data, DateDim::Uploaded, &DocFilters::default())
        .unwrap_err();
    assert!(format!("{err:#}").contains("至少一个筛选"), "空筛选必须拒绝");
    let n: i64 =
        db.read(|c| Ok(c.query_row("SELECT count(*) FROM documents", [], |r| r.get(0))?)).unwrap();
    assert_eq!(n, 1, "拒绝后零删除");
}

#[test]
fn ids_by_filter_matches_list_total() {
    let (_d, _data, db) = setup();
    seed_upload(&db, "u1", "h1");
    seed_upload(&db, "u2", "h2");
    let f = DocFilters { sources: vec!["upload".into()], ..Default::default() };
    let ids = documents::ids_by_filter(&db, DateDim::Uploaded, &f).unwrap();
    let (_, total) = documents::list(&db, DateDim::Uploaded, &f, 1, 10).unwrap();
    assert_eq!(ids.len() as i64, total, "ids_by_filter 必须与 list.total 同集合");
}

#[test]
fn delete_by_filter_rejects_date_field_wrong_dim() {
    // date_from_iso 只在 ContentDate 维度生效；配 Uploaded 维度 → 无效筛选，
    // 护栏必须拒绝（否则会匹配全库）。评审 I1 回归。
    let (_d, data, db) = setup();
    seed_ingested(&db, "x", "y");
    let f = DocFilters { date_from_iso: Some("2026-01-01".into()), ..Default::default() };
    let err = delete::delete_by_filter(&db, &data, DateDim::Uploaded, &f).unwrap_err();
    assert!(format!("{err:#}").contains("至少一个筛选"), "日期字段配错维度应被拒绝");
    let n: i64 =
        db.read(|c| Ok(c.query_row("SELECT count(*) FROM documents", [], |r| r.get(0))?)).unwrap();
    assert_eq!(n, 1, "拒绝后零删除");
}

#[test]
fn ids_by_filter_matches_list_total_with_tag() {
    // 标签 EXISTS 分支：ids_by_filter 与 list.total 必须同集合（count==delete-set 不变量）。
    let (_d, _data, db) = setup();
    let tagged = seed_upload(&db, "有标签", "h1");
    seed_upload(&db, "无标签", "h2");
    db.write(move |c| {
        c.execute("INSERT INTO tags(name, created_at) VALUES ('rust', 0)", [])?;
        c.execute(
            "INSERT INTO doc_tags(doc_id, tag_id, origin, status, created_at)
             VALUES (?1, 1, 'user', 'confirmed', 0)",
            [tagged],
        )?;
        Ok(())
    })
    .unwrap();
    let f = DocFilters { tag_id: Some(1), ..Default::default() };
    let ids = documents::ids_by_filter(&db, DateDim::Uploaded, &f).unwrap();
    let (_, total) = documents::list(&db, DateDim::Uploaded, &f, 1, 10).unwrap();
    assert_eq!(ids.len() as i64, total, "标签筛选下 ids_by_filter 必须与 list.total 同集合");
    assert_eq!(ids, vec![tagged], "只应命中带标签的文档");
}

#[test]
fn delete_by_filter_purges_derived_data() {
    // 按筛选删除必须级联清派生数据（不仅删 documents 行）——经由 delete_documents→delete_document。
    let (_d, data, db) = setup();
    let id = seed_ingested(&db, "向量检索", "向量检索的原理是相似度。"); // source=upload, 含 chunk
    let f = DocFilters { sources: vec!["upload".into()], ..Default::default() };
    assert_eq!(fts::search(&db, "向量", &no_filters(), 10).unwrap().len(), 1);
    let out = delete::delete_by_filter(&db, &data, DateDim::Uploaded, &f).unwrap();
    assert_eq!(out.deleted, 1);
    assert_eq!(count(&db, "SELECT count(*) FROM chunks WHERE doc_id=?1", id), 0, "chunks 应级联删除");
    assert!(fts::search(&db, "向量", &no_filters(), 10).unwrap().is_empty(), "FTS 应无残留");
}

#[test]
fn delete_document_clears_its_edges() {
    let (_d, data, db) = setup();
    let a = seed_ingested(&db, "A", "x");
    let b = seed_ingested(&db, "B", "y");
    // 预置两条引用 a 的 ai 边（a 作为 src 与 dst 各一）
    db.write(move |c| {
        c.execute("INSERT INTO edges(src_type,src_id,dst_type,dst_id,relation,weight,origin,created_at)
                   VALUES ('document',?1,'document',?2,'similar',0.8,'ai',0)", rusqlite::params![a, b])?;
        c.execute("INSERT INTO edges(src_type,src_id,dst_type,dst_id,relation,weight,origin,created_at)
                   VALUES ('document',?1,'document',?2,'same_topic',1.0,'ai',0)", rusqlite::params![b, a])?;
        Ok(())
    }).unwrap();
    assert_eq!(count(&db, "SELECT count(*) FROM edges WHERE src_id=?1 OR dst_id=?1", a), 2);

    assert!(delete::delete_document(&db, &data, a).unwrap());
    assert_eq!(count(&db, "SELECT count(*) FROM edges WHERE src_id=?1 OR dst_id=?1", a), 0,
        "删文档应清掉引用它的边");
}
