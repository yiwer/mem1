use mem1_core::db::Db;
use mem1_core::graph::build;
use mem1_core::search::vector::{SqliteVecIndex, VectorIndex};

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
