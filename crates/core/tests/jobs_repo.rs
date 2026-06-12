use mem1_core::db::Db;
use mem1_core::jobs;

fn open_db() -> (tempfile::TempDir, Db) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("k.db")).unwrap();
    (dir, db)
}

#[test]
fn enqueue_then_claim_marks_running_and_increments_attempts() {
    let (_d, db) = open_db();
    let id = jobs::enqueue(&db, "ingest", &serde_json::json!({"doc_id": 1})).unwrap();

    let job = jobs::claim_next(&db).unwrap().expect("应取到任务");
    assert_eq!(job.id, id);
    assert_eq!(job.kind, "ingest");
    assert_eq!(job.attempts, 1);

    let row = jobs::get(&db, id).unwrap();
    assert_eq!(row.status, "running");
    // 队列已空
    assert!(jobs::claim_next(&db).unwrap().is_none());
}

#[test]
fn claim_skips_jobs_scheduled_in_future() {
    let (_d, db) = open_db();
    let id = jobs::enqueue(&db, "ingest", &serde_json::json!({})).unwrap();
    let future = jobs::now_ms() + 60_000;
    db.write(move |c| {
        c.execute(
            "UPDATE jobs SET next_retry_at = ?2 WHERE id = ?1",
            rusqlite::params![id, future],
        )?;
        Ok(())
    })
    .unwrap();
    assert!(jobs::claim_next(&db).unwrap().is_none(), "未到期任务不应被取出");
}

#[test]
fn complete_marks_succeeded() {
    let (_d, db) = open_db();
    let id = jobs::enqueue(&db, "ingest", &serde_json::json!({})).unwrap();
    let job = jobs::claim_next(&db).unwrap().unwrap();
    jobs::complete(&db, job.id).unwrap();
    assert_eq!(jobs::get(&db, id).unwrap().status, "succeeded");
}

#[test]
fn fail_below_max_requeues_with_backoff() {
    let (_d, db) = open_db();
    let id = jobs::enqueue(&db, "ingest", &serde_json::json!({})).unwrap();
    let job = jobs::claim_next(&db).unwrap().unwrap(); // attempts = 1
    let before = jobs::now_ms();
    jobs::fail(&db, job.id, job.attempts, "网络超时").unwrap();

    let row = jobs::get(&db, id).unwrap();
    assert_eq!(row.status, "queued");
    assert_eq!(row.error.as_deref(), Some("网络超时"));
    let retry_at = row.next_retry_at.expect("应有重试时间");
    // 第 1 次失败：1s ± 20%
    assert!(retry_at >= before + 800 && retry_at <= before + 1_200 + 100,
        "retry_at 偏差过大: {}", retry_at - before);
}

#[test]
fn fail_at_max_attempts_marks_failed() {
    let (_d, db) = open_db();
    let id = jobs::enqueue(&db, "ingest", &serde_json::json!({})).unwrap();
    jobs::fail(&db, id, jobs::MAX_ATTEMPTS, "彻底失败").unwrap();
    let row = jobs::get(&db, id).unwrap();
    assert_eq!(row.status, "failed");
    assert!(row.next_retry_at.is_none());
}

#[test]
fn recover_running_resets_to_queued() {
    let (_d, db) = open_db();
    let id = jobs::enqueue(&db, "ingest", &serde_json::json!({})).unwrap();
    jobs::claim_next(&db).unwrap().unwrap(); // → running（模拟崩溃前状态）
    let n = jobs::recover_running(&db).unwrap();
    assert_eq!(n, 1);
    assert_eq!(jobs::get(&db, id).unwrap().status, "queued");
    // 恢复后可再次取出
    assert!(jobs::claim_next(&db).unwrap().is_some());
}

#[test]
fn backoff_schedule_is_1s_4s_16s_with_jitter() {
    for (attempt, base) in [(1u32, 1_000u64), (2, 4_000), (3, 16_000)] {
        let ms = jobs::backoff_ms(attempt);
        let span = base / 5;
        assert!(ms >= base - span && ms <= base + span,
            "attempt {attempt}: {ms} 不在 {base}±{span} 内");
    }
}

#[test]
fn resume_paused_requeues() {
    let (_d, db) = open_db();
    let id = jobs::enqueue(&db, "ingest", &serde_json::json!({})).unwrap();
    db.write(move |c| {
        c.execute(
            "UPDATE jobs SET status='paused', paused_reason='offline' WHERE id=?1",
            [id],
        )?;
        Ok(())
    })
    .unwrap();
    assert!(jobs::claim_next(&db).unwrap().is_none(), "paused 不可被认领");
    let n = jobs::resume_paused(&db).unwrap();
    assert_eq!(n, 1);
    let row = jobs::get(&db, id).unwrap();
    assert_eq!(row.status, "queued");
    assert!(jobs::claim_next(&db).unwrap().is_some());
}
