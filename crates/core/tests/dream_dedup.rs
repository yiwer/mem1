use mem1_core::db::Db;
use mem1_core::dream::dedup;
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
