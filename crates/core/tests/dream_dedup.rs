use mem1_core::db::Db;
use mem1_core::dream::dedup;
use mem1_core::search::vector::{SqliteVecIndex, VectorIndex};
use std::collections::HashMap;

fn cents(pairs: &[(i64, Vec<f32>)]) -> HashMap<i64, Vec<f32>> {
    pairs.iter().cloned().collect()
}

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

#[test]
fn duplicate_pairs_picks_high_cosine_canonical() {
    let m = cents(&[
        (1, vec![1.0, 0.0, 0.0, 0.0]),
        (2, vec![0.99, 0.14, 0.0, 0.0]),
        (3, vec![0.0, 0.0, 1.0, 0.0]),
    ]);
    let pairs = dedup::duplicate_pairs(&m, dedup::DEDUP_TAU);
    assert_eq!(pairs.len(), 1, "只 (1,2): {pairs:?}");
    assert_eq!((pairs[0].0, pairs[0].1), (1, 2), "canonical a<b");
    assert!(pairs[0].2 >= 0.92);
}

#[test]
fn duplicate_pairs_excludes_below_tau() {
    let m = cents(&[
        (1, vec![1.0, 0.0, 0.0, 0.0]),
        (2, vec![0.6, 0.8, 0.0, 0.0]),
    ]);
    assert!(dedup::duplicate_pairs(&m, dedup::DEDUP_TAU).is_empty());
}

fn seed_doc(db: &Db, title: &str) -> i64 {
    let title = title.to_string();
    db.write(move |c| {
        c.execute(
            "INSERT INTO documents(source,title,text,status,uploaded_at,created_at,updated_at)
             VALUES ('upload',?1,'正文','ready',1000,1000,1000)",
            [&title],
        )?;
        Ok(c.last_insert_rowid())
    })
    .unwrap()
}
/// 给文档造一个 chunk + 指定 4 维向量。
fn embed_doc(db: &Db, vi: &SqliteVecIndex, doc: i64, v: Vec<f32>) {
    let chunk: i64 = db
        .write(move |c| {
            c.execute(
                "INSERT INTO chunks(doc_id,seq,text,fts_tokens,char_start,char_end) VALUES (?1,0,'t','t',0,1)",
                [doc],
            )?;
            Ok(c.last_insert_rowid())
        })
        .unwrap();
    vi.upsert_doc(doc, &[(chunk, v)]).unwrap();
}

#[test]
fn run_dedup_suggests_near_duplicates_and_preserves_user_data() {
    let (_d, db) = open();
    let vi = SqliteVecIndex::new(db.clone());
    vi.ensure_ready(4).unwrap();
    let a = seed_doc(&db, "甲");
    let b = seed_doc(&db, "乙");
    let c = seed_doc(&db, "丙");
    embed_doc(&db, &vi, a, vec![1.0, 0.0, 0.0, 0.0]);
    embed_doc(&db, &vi, b, vec![0.99, 0.14, 0.0, 0.0]);
    embed_doc(&db, &vi, c, vec![0.0, 0.0, 1.0, 0.0]);
    let docs_before = count(&db, "SELECT count(*) FROM documents");
    let tags_before = count(&db, "SELECT count(*) FROM doc_tags");

    let stats = mem1_core::dream::dedup::run_dedup(&db).unwrap();
    assert_eq!(stats.pairs, 1, "仅甲乙近重复");
    assert_eq!(stats.new, 1);
    assert_eq!(count(&db, "SELECT count(*) FROM dedup_suggestions WHERE status='suggested'"), 1);
    assert_eq!(count(&db, &format!("SELECT count(*) FROM dedup_suggestions WHERE doc_a={a} AND doc_b={b}")), 1, "canonical a<b");
    assert_eq!(count(&db, "SELECT count(*) FROM dream_runs WHERE kind='dedup' AND status='ok'"), 1);
    assert_eq!(count(&db, "SELECT count(*) FROM documents"), docs_before, "FR-404: documents 零变化");
    assert_eq!(count(&db, "SELECT count(*) FROM doc_tags"), tags_before, "FR-404: doc_tags 零变化");
}

#[test]
fn run_dedup_insert_or_ignore_does_not_resurrect_dismissed() {
    let (_d, db) = open();
    let vi = SqliteVecIndex::new(db.clone());
    vi.ensure_ready(4).unwrap();
    let a = seed_doc(&db, "甲");
    let b = seed_doc(&db, "乙");
    embed_doc(&db, &vi, a, vec![1.0, 0.0, 0.0, 0.0]);
    embed_doc(&db, &vi, b, vec![0.99, 0.14, 0.0, 0.0]);
    mem1_core::dream::dedup::run_dedup(&db).unwrap();
    db.write(|c| { c.execute("UPDATE dedup_suggestions SET status='dismissed'", [])?; Ok(()) }).unwrap();
    let stats = mem1_core::dream::dedup::run_dedup(&db).unwrap();
    assert_eq!(stats.new, 0, "已存在对不重复插入");
    assert_eq!(count(&db, "SELECT count(*) FROM dedup_suggestions WHERE status='suggested'"), 0, "dismissed 不复活");
    assert_eq!(count(&db, "SELECT count(*) FROM dedup_suggestions"), 1, "仍只一行");
}

#[test]
fn enqueue_dedup_guards_reentry() {
    let (_d, db) = open();
    assert!(mem1_core::dream::dedup::enqueue_dedup(&db).unwrap().is_some());
    assert!(mem1_core::dream::dedup::enqueue_dedup(&db).unwrap().is_none());
}

#[test]
fn list_and_dismiss_dedup_suggestions() {
    let (_d, db) = open();
    let vi = SqliteVecIndex::new(db.clone());
    vi.ensure_ready(4).unwrap();
    let a = seed_doc(&db, "甲");
    let b = seed_doc(&db, "乙");
    embed_doc(&db, &vi, a, vec![1.0, 0.0, 0.0, 0.0]);
    embed_doc(&db, &vi, b, vec![0.99, 0.14, 0.0, 0.0]);
    mem1_core::dream::dedup::run_dedup(&db).unwrap();

    let list = mem1_core::dream::dedup::list_dedup_suggestions(&db, 50).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].doc_a, a);
    assert_eq!(list[0].title_a, "甲");
    assert_eq!(list[0].doc_b, b);
    assert_eq!(list[0].title_b, "乙");
    assert!(list[0].similarity >= 0.92);

    let id = list[0].id;
    assert!(mem1_core::dream::dedup::dismiss_dedup(&db, id).unwrap(), "首次 dismiss 命中");
    assert!(!mem1_core::dream::dedup::dismiss_dedup(&db, id).unwrap(), "再 dismiss 幂等返回 false");
    assert!(mem1_core::dream::dedup::list_dedup_suggestions(&db, 50).unwrap().is_empty(), "dismissed 不再列出");
}

#[test]
fn deleting_a_doc_cascades_dedup_rows() {
    let (_d, db) = open();
    let vi = SqliteVecIndex::new(db.clone());
    vi.ensure_ready(4).unwrap();
    let a = seed_doc(&db, "甲");
    let b = seed_doc(&db, "乙");
    embed_doc(&db, &vi, a, vec![1.0, 0.0, 0.0, 0.0]);
    embed_doc(&db, &vi, b, vec![0.99, 0.14, 0.0, 0.0]);
    mem1_core::dream::dedup::run_dedup(&db).unwrap();
    assert_eq!(count(&db, "SELECT count(*) FROM dedup_suggestions"), 1);
    // 删 documents 行（foreign_keys=ON）→ ON DELETE CASCADE 直接清掉该 dedup 行。
    db.write(move |c| { c.execute("DELETE FROM documents WHERE id=?1", [a])?; Ok(()) }).unwrap();
    assert_eq!(count(&db, "SELECT count(*) FROM dedup_suggestions"), 0, "删文档级联清 dedup 行");
}
