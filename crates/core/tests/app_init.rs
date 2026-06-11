use mem1_core::app::{AppCore, InitOptions};
use mem1_core::db::Db;
use mem1_core::jobs::{self, runner::Handler};
use mem1_core::secrets::MemorySecretStore;
use mem1_core::settings::DEFAULT_MCP_PORT;
use std::sync::Arc;
use std::time::{Duration, Instant};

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

/// M0 出口验收（端到端）：目录创建、迁移执行、默认设置、崩溃任务恢复续跑。
#[test]
fn init_creates_layout_runs_migrations_and_resumes_crashed_jobs() {
    let dir = tempfile::tempdir().unwrap();

    // 预置"崩溃现场"：上一次进程把任务跑到 running 后死掉
    let crashed_id = {
        let db = Db::open(&dir.path().join("knowledge.db")).unwrap();
        let id = jobs::enqueue(&db, "demo", &serde_json::json!({})).unwrap();
        jobs::claim_next(&db).unwrap().unwrap();
        id
    }; // Db 释放，写线程退出

    // —— 模拟重启 ——
    let (core, _guard) = AppCore::init(
        dir.path(),
        InitOptions {
            enable_logging: false, // 避免与 logging 单测争抢全局 subscriber
            secrets: Some(Arc::new(MemorySecretStore::default())),
        },
    )
    .unwrap();

    assert!(core.data.attachments().is_dir());
    assert!(core.data.logs().is_dir());
    assert_eq!(core.settings.lock().unwrap().mcp_port, DEFAULT_MCP_PORT);
    // 崩溃残留已被 recover 为 queued
    assert_eq!(jobs::get(&core.db, crashed_id).unwrap().status, "queued");

    // 注册 handler 并启动 worker → 续跑成功
    let h: Handler = Arc::new(|_ctx, _job| Ok(()));
    core.jobs.lock().unwrap().register("demo", h);
    core.start_workers(1);
    wait_until(
        || jobs::get(&core.db, crashed_id).unwrap().status == "succeeded",
        "崩溃任务应续跑成功",
    );
}
