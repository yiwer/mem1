use crate::db::Db;
use crate::jobs::{self, runner::JobRunner};
use crate::logging::WorkerGuard;
use crate::paths::DataDir;
use crate::secrets::{KeyringStore, SecretStore};
use crate::settings::Settings;
use anyhow::Result;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const APP_NAME: &str = "mem1";
const JOB_TICK: Duration = Duration::from_millis(200);

/// 核心服务集（技术设计 §3）。src-tauri 与 mcp-server 各持一个 Arc<AppCore>。
pub struct AppCore {
    pub data: DataDir,
    pub db: Db,
    pub settings: Mutex<Settings>,
    pub secrets: Arc<dyn SecretStore>,
    /// worker 停机依赖 JobRunner 的 Drop（最后一个 Arc<AppCore> 释放时触发）。
    /// Tauri 正常退出可能直接 process::exit 跳过析构——M0 可接受：任务级写入
    /// 各自落库，在跑任务由下次启动的 recover_running 续跑。
    pub jobs: Mutex<JobRunner>,
    pub vec_index: Arc<crate::search::vector::SqliteVecIndex>,
    pub llm: Arc<crate::llm::client::LlmClient>,
    /// 查询向量 LRU（§7.4 容量 256）——search_docs / answer_stream / search_knowledge 三方共享（M5-3 上提）
    pub query_cache: Arc<crate::llm::query_cache::QueryCache>,
    /// dream run 协作式取消位：dream_cancel 命令置位；run_dream 每篇 doc 后检查。
    pub dream_cancel: Arc<std::sync::atomic::AtomicBool>,
}

pub struct InitOptions {
    pub enable_logging: bool,
    /// 测试注入 MemorySecretStore；None 则用系统凭据库
    pub secrets: Option<Arc<dyn SecretStore>>,
}

impl Default for InitOptions {
    fn default() -> Self {
        Self { enable_logging: true, secrets: None }
    }
}

impl AppCore {
    /// 初始化顺序：目录 → 日志 → DB（含迁移）→ 设置 → 崩溃任务恢复。
    /// 返回的 WorkerGuard 由调用方持有至进程结束。
    pub fn init(
        root: impl Into<PathBuf>,
        opts: InitOptions,
    ) -> Result<(Arc<Self>, Option<WorkerGuard>)> {
        let data = DataDir::init(root)?;
        let log_guard = if opts.enable_logging {
            Some(crate::logging::init(&data.logs())?)
        } else {
            None
        };
        let db = Db::open(&data.db_path())?;
        let settings = Settings::load(&data.settings_path())?;
        let recovered = jobs::recover_running(&db)?;
        if recovered > 0 {
            tracing::info!(recovered, "已恢复崩溃残留任务");
        }
        let secrets: Arc<dyn SecretStore> = opts
            .secrets
            .unwrap_or_else(|| Arc::new(KeyringStore::new(APP_NAME)));
        let runner = JobRunner::new(db.clone(), JOB_TICK);
        let vec_index = Arc::new(crate::search::vector::SqliteVecIndex::new(db.clone()));
        let llm = Arc::new(crate::llm::client::LlmClient::new(db.clone())?);
        let query_cache = Arc::new(crate::llm::query_cache::QueryCache::new(256));
        let core = Arc::new(Self {
            data,
            db,
            settings: Mutex::new(settings),
            secrets,
            jobs: Mutex::new(runner),
            vec_index,
            llm,
            query_cache,
            dream_cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        });
        Ok((core, log_guard))
    }

    /// 在所有 handler 注册完成后调用（JobRunner::start 只能调用一次）。
    pub fn start_workers(&self, workers: usize) {
        self.jobs.lock().unwrap().start(workers);
    }
}
