use super::{claim_next, complete, fail_with_backoff, Job};
use crate::db::Db;
use anyhow::Result;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub type Handler = Arc<dyn Fn(&JobCtx, &Job) -> Result<()> + Send + Sync>;

/// 传给 handler 的上下文。M2 在此追加 tokio Handle 与取消标记。
pub struct JobCtx {
    pub db: Db,
}

/// 专职线程轮询的任务执行器（技术设计 §6.6；M0 偏差说明见计划「全局约定」：
/// std 线程轮询而非 tokio 任务池，观测契约不变）。
pub struct JobRunner {
    db: Db,
    tick: Duration,
    handlers: HashMap<String, Handler>,
    /// 退避策略，测试可替换为 |_| 0
    pub backoff: fn(u32) -> u64,
    stop: Arc<AtomicBool>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl JobRunner {
    pub fn new(db: Db, tick: Duration) -> Self {
        Self {
            db,
            tick,
            handlers: HashMap::new(),
            backoff: super::backoff_ms,
            stop: Arc::new(AtomicBool::new(false)),
            threads: Vec::new(),
        }
    }

    /// 必须在 start 之前完成全部注册。
    pub fn register(&mut self, kind: &str, handler: Handler) {
        self.handlers.insert(kind.to_string(), handler);
    }

    pub fn start(&mut self, workers: usize) {
        assert!(self.threads.is_empty(), "JobRunner::start 只能调用一次");
        let handlers = Arc::new(self.handlers.clone());
        for i in 0..workers {
            let db = self.db.clone();
            let handlers = handlers.clone();
            let stop = self.stop.clone();
            let tick = self.tick;
            let backoff = self.backoff;
            let handle = std::thread::Builder::new()
                .name(format!("job-worker-{i}"))
                .spawn(move || worker_loop(db, handlers, stop, tick, backoff))
                .expect("无法创建 worker 线程");
            self.threads.push(handle);
        }
    }

    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

impl Drop for JobRunner {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn worker_loop(
    db: Db,
    handlers: Arc<HashMap<String, Handler>>,
    stop: Arc<AtomicBool>,
    tick: Duration,
    backoff: fn(u32) -> u64,
) {
    while !stop.load(Ordering::Relaxed) {
        match claim_next(&db) {
            Ok(Some(job)) => {
                let result = match handlers.get(&job.kind) {
                    Some(h) => {
                        // handler panic 不得杀死 worker：catch 后按失败路径走重试/failed，
                        // error 记录 panic 信息（与 db 写线程的 catch_unwind 策略对称）。
                        let h = h.clone();
                        let ctx = JobCtx { db: db.clone() };
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| h(&ctx, &job)))
                            .unwrap_or_else(|p| {
                                let msg = p
                                    .downcast_ref::<&str>()
                                    .copied()
                                    .or_else(|| p.downcast_ref::<String>().map(|s| s.as_str()))
                                    .unwrap_or("非字符串 panic");
                                Err(anyhow::anyhow!("handler panic: {msg}"))
                            })
                    }
                    None => Err(anyhow::anyhow!("未注册的任务类型: {}", job.kind)),
                };
                let outcome = match result {
                    Ok(()) => complete(&db, job.id),
                    Err(e) => fail_with_backoff(&db, job.id, job.attempts, &format!("{e:#}"), backoff),
                };
                if let Err(e) = outcome {
                    tracing::error!(job_id = job.id, "任务状态落库失败: {e:#}");
                }
            }
            Ok(None) => std::thread::sleep(tick),
            Err(e) => {
                tracing::error!("认领任务失败: {e:#}");
                std::thread::sleep(tick);
            }
        }
    }
}
