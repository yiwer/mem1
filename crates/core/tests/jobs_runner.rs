use mem1_core::db::Db;
use mem1_core::jobs::{self, runner::{JobRunner, Handler}};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn open_db() -> (tempfile::TempDir, Db) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("k.db")).unwrap();
    (dir, db)
}

/// 轮询等待条件成立，超时 panic。
fn wait_until(mut cond: impl FnMut() -> bool, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if cond() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("等待超时: {what}");
}

#[test]
fn runner_executes_job_to_success() {
    let (_d, db) = open_db();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits2 = hits.clone();

    let mut runner = JobRunner::new(db.clone(), Duration::from_millis(5));
    let h: Handler = Arc::new(move |_ctx, _job| {
        hits2.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });
    runner.register("demo", h);

    let id = jobs::enqueue(&db, "demo", &serde_json::json!({})).unwrap();
    runner.start(2);

    wait_until(|| jobs::get(&db, id).unwrap().status == "succeeded", "任务应成功");
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    runner.shutdown();
}

#[test]
fn failing_handler_retries_then_fails() {
    let (_d, db) = open_db();
    let mut runner = JobRunner::new(db.clone(), Duration::from_millis(5));
    runner.backoff = |_| 0; // 测试加速：去掉退避等待
    let h: Handler = Arc::new(|_ctx, _job| anyhow::bail!("boom"));
    runner.register("demo", h);

    let id = jobs::enqueue(&db, "demo", &serde_json::json!({})).unwrap();
    runner.start(1);

    wait_until(|| jobs::get(&db, id).unwrap().status == "failed", "重试耗尽应 failed");
    let row = jobs::get(&db, id).unwrap();
    assert_eq!(row.attempts, jobs::MAX_ATTEMPTS);
    assert!(row.error.unwrap().contains("boom"));
    runner.shutdown();
}

#[test]
fn unregistered_kind_fails_with_clear_error() {
    let (_d, db) = open_db();
    let mut runner = JobRunner::new(db.clone(), Duration::from_millis(5));
    runner.backoff = |_| 0;
    runner.start(1);

    let id = jobs::enqueue(&db, "幽灵任务", &serde_json::json!({})).unwrap();
    wait_until(|| jobs::get(&db, id).unwrap().status == "failed", "未注册类型应 failed");
    assert!(jobs::get(&db, id).unwrap().error.unwrap().contains("未注册"));
    runner.shutdown();
}

/// handler panic 应等价于一次失败尝试：重试耗尽后 failed，
/// error 记录 panic 信息，且同池 worker 存活继续处理后续任务。
#[test]
fn panicking_handler_fails_job_and_pool_survives() {
    let (_d, db) = open_db();
    let mut runner = JobRunner::new(db.clone(), Duration::from_millis(5));
    runner.backoff = |_| 0;
    let boom: Handler = Arc::new(|_ctx, _job| panic!("解析崩溃"));
    let ok: Handler = Arc::new(|_ctx, _job| Ok(()));
    runner.register("boom", boom);
    runner.register("ok", ok);

    let bad = jobs::enqueue(&db, "boom", &serde_json::json!({})).unwrap();
    runner.start(1); // 单 worker：若 panic 杀死线程，后续任务必然饿死

    wait_until(|| jobs::get(&db, bad).unwrap().status == "failed", "panic 任务应 failed");
    let row = jobs::get(&db, bad).unwrap();
    assert!(row.error.unwrap().contains("handler panic"), "error 应含 panic 信息");

    // 同一个（唯一的）worker 仍能处理新任务 → 线程没死
    let good = jobs::enqueue(&db, "ok", &serde_json::json!({})).unwrap();
    wait_until(|| jobs::get(&db, good).unwrap().status == "succeeded", "池应存活");
    runner.shutdown();
}

#[test]
fn observer_receives_started_and_finished_events() {
    use mem1_core::jobs::runner::JobEvent;
    use std::sync::Mutex;

    let (_d, db) = open_db();
    let events: Arc<Mutex<Vec<JobEvent>>> = Arc::new(Mutex::new(vec![]));
    let sink = events.clone();

    let mut runner = JobRunner::new(db.clone(), Duration::from_millis(5));
    let h: Handler = Arc::new(|_ctx, _job| Ok(()));
    runner.register("demo", h);
    runner.set_observer(Arc::new(move |e| sink.lock().unwrap().push(e.clone())));

    let id = jobs::enqueue(&db, "demo", &serde_json::json!({})).unwrap();
    runner.start(1);
    wait_until(|| jobs::get(&db, id).unwrap().status == "succeeded", "应成功");
    runner.shutdown();

    let evs = events.lock().unwrap();
    assert!(evs.iter().any(|e| matches!(e, JobEvent::Started { id: i, .. } if *i == id)));
    assert!(evs.iter().any(
        |e| matches!(e, JobEvent::Finished { id: i, status, .. } if *i == id && status == "succeeded")
    ));
}

/// 锁定双份 status 逻辑的同步：失败路径的 Finished 事件必须与落库一致——
/// 前两次失败报 queued（将重试）、耗尽后报 failed 且带错误（评审回归锚）。
#[test]
fn observer_failure_path_reports_failed_with_error() {
    use mem1_core::jobs::runner::JobEvent;
    use std::sync::Mutex;

    let (_d, db) = open_db();
    let events: Arc<Mutex<Vec<JobEvent>>> = Arc::new(Mutex::new(vec![]));
    let sink = events.clone();

    let mut runner = JobRunner::new(db.clone(), Duration::from_millis(5));
    runner.backoff = |_| 0;
    let h: Handler = Arc::new(|_ctx, _job| anyhow::bail!("观测失败"));
    runner.register("demo", h);
    runner.set_observer(Arc::new(move |e| sink.lock().unwrap().push(e.clone())));

    let id = jobs::enqueue(&db, "demo", &serde_json::json!({})).unwrap();
    runner.start(1);
    wait_until(|| jobs::get(&db, id).unwrap().status == "failed", "重试耗尽应 failed");
    runner.shutdown();

    let evs = events.lock().unwrap();
    assert!(
        evs.iter().any(|e| matches!(e, JobEvent::Finished { id: i, status, .. }
            if *i == id && status == "queued")),
        "前两次失败应报 queued（将重试）"
    );
    let last = evs
        .iter()
        .rev()
        .find(|e| matches!(e, JobEvent::Finished { .. }))
        .expect("应有 Finished 事件");
    if let JobEvent::Finished { status, error, .. } = last {
        assert_eq!(status, "failed", "最后一次应报 failed");
        assert!(error.as_deref().unwrap_or("").contains("观测失败"));
    }
}

/// M0 出口验收：模拟崩溃残留的 running 任务，重启恢复后被续跑。
#[test]
fn crashed_running_job_resumes_after_recover() {
    let (_d, db) = open_db();
    let id = jobs::enqueue(&db, "demo", &serde_json::json!({})).unwrap();
    jobs::claim_next(&db).unwrap().unwrap(); // running（模拟进程在此崩溃）

    // —— 模拟重启 ——
    let n = jobs::recover_running(&db).unwrap();
    assert_eq!(n, 1);

    let mut runner = JobRunner::new(db.clone(), Duration::from_millis(5));
    let h: Handler = Arc::new(|_ctx, _job| Ok(()));
    runner.register("demo", h);
    runner.start(1);

    wait_until(|| jobs::get(&db, id).unwrap().status == "succeeded", "恢复后应续跑成功");
    runner.shutdown();
}
