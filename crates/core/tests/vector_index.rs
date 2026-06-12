use mem1_core::db::Db;
use mem1_core::search::vector::{EnsureOutcome, SqliteVecIndex, VectorIndex};

fn open() -> (tempfile::TempDir, Db) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("k.db")).unwrap();
    (dir, db)
}

/// 造一条文档 + N 个 chunk，返回 (doc_id, chunk_ids)
fn seed_chunks(db: &Db, n: usize) -> (i64, Vec<i64>) {
    db.write(move |c| {
        c.execute(
            "INSERT INTO documents(source, title, uploaded_at, created_at, updated_at)
             VALUES ('upload', 'd', 0, 0, 0)",
            [],
        )?;
        let doc = c.last_insert_rowid();
        let mut ids = vec![];
        for i in 0..n {
            c.execute(
                "INSERT INTO chunks(doc_id, seq, text, fts_tokens, char_start, char_end)
                 VALUES (?1, ?2, 'x', 'x', 0, 1)",
                rusqlite::params![doc, i as i64],
            )?;
            ids.push(c.last_insert_rowid());
        }
        Ok((doc, ids))
    })
    .unwrap()
}

fn unit(dim: usize, hot: usize) -> Vec<f32> {
    let mut v = vec![0.0f32; dim];
    v[hot] = 1.0;
    v
}

#[test]
fn ensure_ready_is_idempotent_and_persists_dim() {
    let (_d, db) = open();
    let idx = SqliteVecIndex::new(db.clone());
    assert!(matches!(idx.ensure_ready(4).unwrap(), EnsureOutcome::Ready));
    assert!(matches!(idx.ensure_ready(4).unwrap(), EnsureOutcome::Ready));
    let dim: String = db
        .read(|c| {
            Ok(c.query_row("SELECT value FROM meta WHERE key='embedding_dim'", [], |r| r.get(0))?)
        })
        .unwrap();
    assert_eq!(dim, "4");
}

#[test]
fn dim_change_rebuilds_and_signals_reembed() {
    let (_d, db) = open();
    let idx = SqliteVecIndex::new(db.clone());
    idx.ensure_ready(4).unwrap();
    let (doc, ids) = seed_chunks(&db, 1);
    idx.upsert_doc(doc, &[(ids[0], unit(4, 0))]).unwrap();
    assert_eq!(idx.count().unwrap(), 1);

    assert!(matches!(
        idx.ensure_ready(8).unwrap(),
        EnsureOutcome::RebuiltNeedsReembed
    ));
    assert_eq!(idx.count().unwrap(), 0, "重建后向量清空");
}

#[test]
fn upsert_is_idempotent_per_doc_and_knn_orders() {
    let (_d, db) = open();
    let idx = SqliteVecIndex::new(db.clone());
    idx.ensure_ready(4).unwrap();
    let (doc, ids) = seed_chunks(&db, 3);
    let items: Vec<(i64, Vec<f32>)> = vec![
        (ids[0], unit(4, 0)),
        (ids[1], unit(4, 1)),
        (ids[2], {
            // 接近 ids[0] 的方向
            let mut v = vec![0.9f32, 0.1, 0.0, 0.0];
            let n = (0.81f32 + 0.01).sqrt();
            v.iter_mut().for_each(|x| *x /= n);
            v
        }),
    ];
    idx.upsert_doc(doc, &items).unwrap();
    idx.upsert_doc(doc, &items).unwrap(); // 重摄取场景：不得累加
    assert_eq!(idx.count().unwrap(), 3);

    let hits = idx.knn(&unit(4, 0), 2).unwrap();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].0, ids[0], "最近邻是同向单位向量");
    assert_eq!(hits[1].0, ids[2]);
    assert!(hits[0].1 <= hits[1].1, "距离升序");
}

#[test]
fn delete_doc_removes_vectors() {
    let (_d, db) = open();
    let idx = SqliteVecIndex::new(db.clone());
    idx.ensure_ready(4).unwrap();
    let (doc, ids) = seed_chunks(&db, 2);
    idx.upsert_doc(doc, &[(ids[0], unit(4, 0)), (ids[1], unit(4, 1))]).unwrap();
    idx.delete_doc(doc).unwrap();
    assert_eq!(idx.count().unwrap(), 0);
}
