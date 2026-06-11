use super::{claim_next, complete, fail_with_backoff, Job};
use crate::db::Db;
use anyhow::Result;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub type Handler = Arc<dyn Fn(&JobCtx, &Job) -> Result<()> + Send + Sync>;

/// job 级生命周期事件（UI 实时性的数据源；core 不依赖 tauri，
/// 由宿主注入闭包转发为前端事件）。
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum JobEvent {
    Started { id: i64, kind: String },
    Finished { id: i64, kind: String, status: String, error: Option<String> },
}

pub type Observer = Arc<dyn Fn(&JobEvent) + Send + Sync>;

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
    observer: Option<Observer>,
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
            observer: None,
        }
    }

    /// 必须在 start 之前完成全部注册。
    pub fn register(&mut self, kind: &str, handler: Handler) {
        self.handlers.insert(kind.to_string(), handler);
    }

    /// 必须在 start 之前设置。
    pub fn set_observer(&mut self, obs: Observer) {
        self.observer = Some(obs);
    }

    pub fn start(&mut self, workers: usize) {
        assert!(self.threads.is_empty(), "JobRunner::start 只能调用一次");
        let handlers = Arc::new(self.handlers.clone());
        let observer = self.observer.clone();
        for i in 0..workers {
            let db = self.db.clone();
            let handlers = handlers.clone();
            let stop = self.stop.clone();
            let tick = self.tick;
            let backoff = self.backoff;
            let obs = observer.clone();
            let handle = std::thread::Builder::new()
                .name(format!("job-worker-{i}"))
                .spawn(move || worker_loop(db, handlers, stop, tick, backoff, obs))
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
    observer: Option<Observer>,
) {
    while !stop.load(Ordering::Relaxed) {
        match claim_next(&db) {
            Ok(Some(job)) => {
                // 认领成功后发 Started 事件
                if let Some(o) = &observer {
                    emit_event(o, &JobEvent::Started { id: job.id, kind: job.kind.clone() });
                }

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

                // 先计算 Finished 事件需要的字段（借用 result），再 match result 消耗它
                let finished_event = observer.as_ref().map(|_| {
                    let (status, error) = match &result {
                        Ok(()) => ("succeeded".to_string(), None),
                        Err(e) => (
                            if job.attempts >= super::MAX_ATTEMPTS { "failed" } else { "queued" }
                                .to_string(),
                            Some(format!("{e:#}")),
                        ),
                    };
                    JobEvent::Finished { id: job.id, kind: job.kind.clone(), status, error }
                });

                let outcome = match result {
                    Ok(()) => complete(&db, job.id),
                    Err(e) => fail_with_backoff(&db, job.id, job.attempts, &format!("{e:#}"), backoff),
                };
                if let Err(e) = outcome {
                    tracing::error!(job_id = job.id, "任务状态落库失败: {e:#}");
                }

                // outcome 落库之后发 Finished 事件
                if let (Some(o), Some(ev)) = (&observer, finished_event) {
                    emit_event(o, &ev);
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

/// 观察者回调的 panic 不得杀死 worker（与 handler 的 catch_unwind 策略对称）。
/// 事件是尽力而为的通知通道——吞掉 panic 但留日志。
fn emit_event(o: &Observer, ev: &JobEvent) {
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| o(ev))).is_err() {
        tracing::error!(?ev, "观察者回调 panic（已忽略）");
    }
}
