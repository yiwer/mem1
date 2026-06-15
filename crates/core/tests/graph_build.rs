use mem1_core::db::Db;
use mem1_core::graph::build;
use mem1_core::search::vector::{SqliteVecIndex, VectorIndex};
use std::collections::HashMap;

fn setup() -> (tempfile::TempDir, Db) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("k.db")).unwrap();
    (dir, db)
}

/// 造一份带正文的文档；返回 doc_id。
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

#[test]
fn centroid_is_normalized_mean_of_chunk_vectors() {
    let (_d, db) = setup();
    let vi = SqliteVecIndex::new(db.clone());
    vi.ensure_ready(4).unwrap();
    let a = seed_doc(&db, "A");
    let c1: i64 = db.write(move |c| { c.execute("INSERT INTO chunks(doc_id,seq,text,fts_tokens,char_start,char_end) VALUES (?1,0,'t','t',0,1)", [a])?; Ok(c.last_insert_rowid()) }).unwrap();
    let c2: i64 = db.write(move |c| { c.execute("INSERT INTO chunks(doc_id,seq,text,fts_tokens,char_start,char_end) VALUES (?1,1,'t','t',0,1)", [a])?; Ok(c.last_insert_rowid()) }).unwrap();
    vi.upsert_doc(a, &[(c1, vec![1.0,0.0,0.0,0.0]), (c2, vec![1.0,2.0,0.0,0.0])]).unwrap();

    let cents = build::doc_centroids(&db).unwrap();
    let v = cents.get(&a).expect("应有 A 的质心");
    // 均值=(1,1,0,0)，归一后 ≈ (1/√2, 1/√2, 0, 0)
    let expected = std::f32::consts::FRAC_1_SQRT_2;
    assert!((v[0] - expected).abs() < 1e-3, "{v:?}");
    assert!((v[1] - expected).abs() < 1e-3, "{v:?}");
    assert!(v[2].abs() < 1e-6 && v[3].abs() < 1e-6, "{v:?}");
}

#[test]
fn centroids_empty_when_no_vec_table() {
    let (_d, db) = setup();
    seed_doc(&db, "A");
    assert!(build::doc_centroids(&db).unwrap().is_empty());
}

fn cents(pairs: &[(i64, Vec<f32>)]) -> HashMap<i64, Vec<f32>> {
    pairs.iter().cloned().collect()
}

#[test]
fn similar_connects_high_cosine_and_dedups_canonically() {
    // A,B 几乎同向（高 cosine）；C 正交（低）
    let m = cents(&[
        (1, vec![1.0, 0.0, 0.0, 0.0]),
        (2, vec![0.99, 0.14, 0.0, 0.0]),
        (3, vec![0.0, 0.0, 1.0, 0.0]),
    ]);
    let edges = build::similar_edges(&m, 8, 0.55);
    // 只应有 (1,2) 一条，canonical src<dst，无 (2,1) 重复
    assert_eq!(edges.len(), 1, "{edges:?}");
    let (s, d, w) = edges[0];
    assert_eq!((s, d), (1, 2));
    assert!(w > 0.9, "weight=cosine 应高: {w}");
}

#[test]
fn similar_respects_threshold_and_topk() {
    // 4 个互不相似（全正交）→ 零边
    let m = cents(&[
        (1, vec![1.0, 0.0, 0.0, 0.0]),
        (2, vec![0.0, 1.0, 0.0, 0.0]),
        (3, vec![0.0, 0.0, 1.0, 0.0]),
        (4, vec![0.0, 0.0, 0.0, 1.0]),
    ]);
    assert!(build::similar_edges(&m, 8, 0.55).is_empty());
}

#[test]
fn similar_topk_actually_truncates_per_node() {
    // 两个紧致对：A=B（cos=1）、C=D（cos=1）；跨对 cos=0.6（≥0.55）。
    let m = cents(&[
        (1, vec![1.0, 0.0, 0.0, 0.0]), // A
        (2, vec![1.0, 0.0, 0.0, 0.0]), // B（与 A 同向）
        (3, vec![0.6, 0.8, 0.0, 0.0]), // C
        (4, vec![0.6, 0.8, 0.0, 0.0]), // D（与 C 同向）
    ]);
    // top_k=1：每点只取最近 → 双方互选才留边 → 仅紧致对 (1,2)(3,4)，跨对被截断
    assert_eq!(build::similar_edges(&m, 1, 0.55).len(), 2, "top_k=1 应截断跨对");
    // top_k=3：跨对 cos=0.6≥tau 全连 → C(4,2)=6 条
    assert_eq!(build::similar_edges(&m, 3, 0.55).len(), 6, "top_k=3 应全连");
}

#[test]
fn similar_threshold_is_exclusive_below() {
    // 单对 cos=0.6：tau=0.55 连，tau=0.65 不连（钉住 `sim < tau` 比较方向）
    let m = cents(&[
        (1, vec![1.0, 0.0, 0.0, 0.0]),
        (2, vec![0.6, 0.8, 0.0, 0.0]), // cos(1,2)=0.6
    ]);
    assert_eq!(build::similar_edges(&m, 8, 0.55).len(), 1, "0.6 ≥ 0.55 应连");
    assert!(build::similar_edges(&m, 8, 0.65).is_empty(), "0.6 < 0.65 不连");
}

/// 给文档加一个已确认标签（按 tag id 取或建 tag）。
fn confirm_tag(db: &Db, doc_id: i64, tag_id: i64, name: &str) {
    let name = name.to_string();
    db.write(move |c| {
        c.execute("INSERT OR IGNORE INTO tags(id,name,created_at) VALUES (?1,?2,0)", rusqlite::params![tag_id, name])?;
        c.execute(
            "INSERT INTO doc_tags(doc_id,tag_id,origin,status,created_at)
             VALUES (?1,?2,'user','confirmed',0)",
            rusqlite::params![doc_id, tag_id],
        )?;
        Ok(())
    })
    .unwrap();
}

#[test]
fn same_topic_connects_shared_confirmed_tags_with_count_weight() {
    let (_d, db) = setup();
    let a = seed_doc(&db, "A");
    let b = seed_doc(&db, "B");
    let c = seed_doc(&db, "C");
    confirm_tag(&db, a, 1, "rust");
    confirm_tag(&db, b, 1, "rust");
    confirm_tag(&db, a, 2, "db");
    confirm_tag(&db, b, 2, "db");   // A,B 共享 2 个标签
    confirm_tag(&db, c, 1, "rust"); // C 只与 A、B 各共享 1 个

    let edges = build::same_topic_edges(&db, 40).unwrap();
    let mut map: std::collections::HashMap<(i64, i64), f64> =
        edges.iter().map(|&(s, d, w)| ((s, d), w)).collect();
    assert_eq!(map.remove(&(a, b)), Some(2.0), "A-B 共享 2 标签");
    assert_eq!(map.remove(&(a, c)), Some(1.0));
    assert_eq!(map.remove(&(b, c)), Some(1.0));
    assert!(map.is_empty(), "不应有多余边: {map:?}");
}

#[test]
fn same_topic_skips_overgeneral_tags() {
    let (_d, db) = setup();
    let docs: Vec<i64> = (0..5).map(|i| seed_doc(&db, &format!("d{i}"))).collect();
    for &d in &docs {
        confirm_tag(&db, d, 1, "common"); // 贴在 5 篇
    }
    // 护栏阈值=4 → "common" 贴 5 篇 > 4 → 跳过，零边
    assert!(build::same_topic_edges(&db, 4).unwrap().is_empty());
    // 阈值=5 → 不超 → 连边（C(5,2)=10 条）
    assert_eq!(build::same_topic_edges(&db, 5).unwrap().len(), 10);
}

#[test]
fn same_topic_dedups_user_and_ai_confirmed_same_tag() {
    // doc_tags PK 含 origin：同一 (doc,tag) 可有 user+ai 两条 confirmed 行。
    // dedup 必须只计一次，否则 weight 翻倍且产生自环。
    let (_d, db) = setup();
    let a = seed_doc(&db, "A");
    let b = seed_doc(&db, "B");
    confirm_tag(&db, a, 1, "rust"); // a：user 轨 confirmed
    confirm_tag(&db, b, 1, "rust"); // b：user 轨 confirmed
    db.write(move |c| {
        // a 再加一条 ai 轨 confirmed（同标签）
        c.execute(
            "INSERT INTO doc_tags(doc_id,tag_id,origin,status,created_at)
             VALUES (?1,1,'ai','confirmed',0)",
            rusqlite::params![a],
        )?;
        Ok(())
    })
    .unwrap();
    // a、b 仍只共享 1 个不同标签 → 恰一条边 weight=1.0（非 2.0，无自环）
    assert_eq!(build::same_topic_edges(&db, 40).unwrap(), vec![(a, b, 1.0)]);
}

fn count_sql(db: &Db, sql: &str) -> i64 {
    let sql = sql.to_string();
    db.read(move |c| Ok(c.query_row(&sql, [], |r| r.get(0))?)).unwrap()
}

#[test]
fn build_graph_persists_edges_and_run_and_replaces() {
    let (_d, db) = setup();
    let vi = SqliteVecIndex::new(db.clone());
    vi.ensure_ready(4).unwrap();
    let a = seed_doc(&db, "A");
    let b = seed_doc(&db, "B");
    let ca: i64 = db.write(move |c| { c.execute("INSERT INTO chunks(doc_id,seq,text,fts_tokens,char_start,char_end) VALUES (?1,0,'t','t',0,1)", [a])?; Ok(c.last_insert_rowid()) }).unwrap();
    let cb: i64 = db.write(move |c| { c.execute("INSERT INTO chunks(doc_id,seq,text,fts_tokens,char_start,char_end) VALUES (?1,0,'t','t',0,1)", [b])?; Ok(c.last_insert_rowid()) }).unwrap();
    vi.upsert_doc(a, &[(ca, vec![1.0,0.0,0.0,0.0])]).unwrap();
    vi.upsert_doc(b, &[(cb, vec![0.98,0.2,0.0,0.0])]).unwrap();
    confirm_tag(&db, a, 1, "rust");
    confirm_tag(&db, b, 1, "rust");

    let stats = build::build_graph(&db).unwrap();
    assert_eq!(stats.similar, 1, "A-B 相似");
    assert_eq!(stats.same_topic, 1, "A-B 同主题");
    assert_eq!(count_sql(&db, "SELECT count(*) FROM edges WHERE origin='ai'"), 2);
    assert_eq!(count_sql(&db, "SELECT count(*) FROM dream_runs"), 1);
    assert_eq!(count_sql(&db, "SELECT count(*) FROM edges WHERE run_id IS NOT NULL AND origin='ai'"), 2);
    assert_eq!(count_sql(&db, "SELECT count(*) FROM dream_runs WHERE kind='graph'"), 1, "graph build 写 kind='graph'");

    // 再次构建：整体替换（仍 2 条边，dream_runs 增至 2）
    build::build_graph(&db).unwrap();
    assert_eq!(count_sql(&db, "SELECT count(*) FROM edges WHERE origin='ai'"), 2, "整体替换不累积");
    assert_eq!(count_sql(&db, "SELECT count(*) FROM dream_runs"), 2);
}

#[test]
fn build_graph_preserves_user_edges() {
    let (_d, db) = setup();
    db.write(|c| {
        c.execute("INSERT INTO edges(src_type,src_id,dst_type,dst_id,relation,weight,origin,created_at)
                   VALUES ('document',1,'document',2,'similar',1.0,'user',0)", [])?;
        Ok(())
    }).unwrap();
    build::build_graph(&db).unwrap();
    assert_eq!(count_sql(&db, "SELECT count(*) FROM edges WHERE origin='user'"), 1, "user 边不被清");
}

#[test]
fn enqueue_graph_build_guards_reentry() {
    let (_d, db) = setup();
    let id1 = build::enqueue_graph_build(&db).unwrap();
    assert!(id1.is_some(), "首次应入队");
    let id2 = build::enqueue_graph_build(&db).unwrap();
    assert!(id2.is_none(), "活跃任务在时不应重复入队");
}
