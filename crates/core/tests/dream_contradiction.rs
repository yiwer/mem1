use mem1_core::db::Db;
use mem1_core::dream::contradiction::{self, Verdict};
use mem1_core::search::vector::{SqliteVecIndex, VectorIndex};
use mem1_core::settings::{ModelBinding, Price, Settings};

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

fn seed_doc(db: &Db, title: &str) -> i64 {
    let title = title.to_string();
    db.write(move |c| {
        c.execute("INSERT INTO documents(source,title,text,status,uploaded_at,created_at,updated_at)
                   VALUES ('upload',?1,'正文','ready',1000,1000,1000)", [&title])?;
        Ok(c.last_insert_rowid())
    }).unwrap()
}
/// 给文档造一个 chunk + 指定 4 维向量（镜像 dream_dedup.rs embed_doc）。
fn embed_doc(db: &Db, vi: &SqliteVecIndex, doc: i64, v: Vec<f32>) {
    let chunk: i64 = db.write(move |c| {
        c.execute("INSERT INTO chunks(doc_id,seq,text,fts_tokens,char_start,char_end) VALUES (?1,0,'t','t',0,1)", [doc])?;
        Ok(c.last_insert_rowid())
    }).unwrap();
    vi.upsert_doc(doc, &[(chunk, v)]).unwrap();
}

#[test]
fn parse_verdict_handles_plain_fenced_and_bad() {
    let p = contradiction::parse_verdict(r#"{"contradicts":true,"confidence":0.8,"summary":"甲说X乙说非X"}"#).unwrap();
    assert_eq!(p, Verdict { contradicts: true, confidence: 0.8, summary: "甲说X乙说非X".into() });
    // ```json 围栏 + 缺字段（serde default）
    let f = contradiction::parse_verdict("```json\n{\"contradicts\":false}\n```").unwrap();
    assert_eq!(f, Verdict { contradicts: false, confidence: 0.0, summary: String::new() });
    // 坏 JSON / 空 → None
    assert!(contradiction::parse_verdict("不是 JSON").is_none());
    assert!(contradiction::parse_verdict("").is_none());
}

#[test]
fn candidate_pairs_picks_similar_excludes_judged() {
    let (_d, db) = open();
    let vi = SqliteVecIndex::new(db.clone());
    vi.ensure_ready(4).unwrap();
    let a = seed_doc(&db, "甲");
    let b = seed_doc(&db, "乙");
    let c = seed_doc(&db, "丙");
    embed_doc(&db, &vi, a, vec![1.0, 0.0, 0.0, 0.0]);
    embed_doc(&db, &vi, b, vec![0.99, 0.14, 0.0, 0.0]); // 与甲余弦≈0.99 ≥0.80
    embed_doc(&db, &vi, c, vec![0.0, 0.0, 1.0, 0.0]);   // 不相似
    let pairs = contradiction::candidate_pairs(&db).unwrap();
    assert_eq!(pairs.len(), 1, "仅甲乙同主题: {pairs:?}");
    assert_eq!((pairs[0].0, pairs[0].1), (a, b), "canonical a<b");
    // 标记该对已判 → 不再候选
    db.write(move |c| {
        c.execute("INSERT INTO contradictions(doc_a,doc_b,status,created_at) VALUES (?1,?2,'none',0)",
            rusqlite::params![a, b])?;
        Ok(())
    }).unwrap();
    assert!(contradiction::candidate_pairs(&db).unwrap().is_empty(), "已判对排除");
}

#[test]
fn contradiction_estimate_counts_and_prices() {
    let (_d, db) = open();
    let vi = SqliteVecIndex::new(db.clone());
    vi.ensure_ready(4).unwrap();
    let a = seed_doc(&db, "甲");
    let b = seed_doc(&db, "乙");
    embed_doc(&db, &vi, a, vec![1.0, 0.0, 0.0, 0.0]);
    embed_doc(&db, &vi, b, vec![0.99, 0.14, 0.0, 0.0]);
    let mut s = Settings::default();
    s.task_models.tagging = Some(ModelBinding { provider: "p".into(), model: "m".into() });
    s.price_table.insert("m".into(), Price { prompt_per_1m: 1000.0, completion_per_1m: 0.0 });
    let e = contradiction::contradiction_estimate(&db, &s).unwrap();
    assert_eq!(e.pairs, 1);
    assert!(e.est_tokens > 0);
    assert!(e.est_cost.is_some());
    // 无定价 → None
    let mut s2 = Settings::default();
    s2.task_models.tagging = Some(ModelBinding { provider: "p".into(), model: "未知".into() });
    assert_eq!(contradiction::contradiction_estimate(&db, &s2).unwrap().est_cost, None);
}

#[test]
fn candidate_pairs_sorted_by_similarity_desc() {
    // T3 的「配对上限优先判高价值对」依赖降序——此处锁住排序。
    let (_d, db) = open();
    let vi = SqliteVecIndex::new(db.clone());
    vi.ensure_ready(4).unwrap();
    let a = seed_doc(&db, "甲");
    let b = seed_doc(&db, "乙");
    let e = seed_doc(&db, "丁");
    embed_doc(&db, &vi, a, vec![1.0, 0.0, 0.0, 0.0]);
    embed_doc(&db, &vi, b, vec![0.99, 0.14, 0.0, 0.0]); // 甲乙≈0.99
    embed_doc(&db, &vi, e, vec![0.9, 0.436, 0.0, 0.0]); // 甲丁≈0.9（均 ≥0.80，构成多对）
    let pairs = contradiction::candidate_pairs(&db).unwrap();
    assert!(pairs.len() >= 2, "应有多个候选对: {pairs:?}");
    for w in pairs.windows(2) {
        assert!(w[0].2 >= w[1].2, "按相似度降序: {pairs:?}");
    }
}
