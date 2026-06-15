//! Auto-dream SP-3 调度（FR-401）：应用启动 + 运行中每 30min tick，按 settings 检查
//! 打标/周期回顾是否到期，到期则复用 enqueue_*（自带防重入队）。两开关关时零入队、零 LLM。
use crate::app::AppCore;
use crate::db::Db;
use anyhow::Result;
use std::sync::Arc;
use std::time::Duration;

const TICK: Duration = Duration::from_secs(1800); // 30 min
const DAY_MS: i64 = 86_400_000;

/// 某类 run 是否到期：从未跑过 → true；否则 now - 上次 started_at >= period_ms。
fn due(db: &Db, kind: &str, now: i64, period_ms: i64) -> Result<bool> {
    let kind = kind.to_string();
    let last: Option<i64> = db.read(move |c| {
        Ok(c.query_row("SELECT MAX(started_at) FROM dream_runs WHERE kind = ?1", [kind], |r| r.get(0))?)
    })?;
    Ok(match last {
        None => true,
        Some(t) => now - t >= period_ms,
    })
}

/// 读 settings，按开关 + 到期入队（enqueue_* 防重入队，活跃时不重复）。
pub fn check_and_enqueue_due(core: &AppCore) -> Result<()> {
    let (auto_tag, auto_summary) = {
        let s = core.settings.lock().unwrap();
        (s.dream_auto_tag, s.dream_auto_summary)
    };
    let now = crate::jobs::now_ms();
    if auto_tag && due(&core.db, "tagging", now, DAY_MS)? {
        crate::dream::enqueue_dream(&core.db)?;
    }
    if let Some(p) = auto_summary
        && due(&core.db, "summary", now, p.days() * DAY_MS)?
    {
        crate::dream::summary::enqueue_summary(&core.db, p, &format!("最近{}天", p.days()))?;
    }
    Ok(())
}

/// 起调度线程：每 TICK 检查一次。进程退出即止（同 worker 线程模式）。
pub fn start_scheduler(core: Arc<AppCore>) {
    std::thread::Builder::new()
        .name("dream-scheduler".into())
        .spawn(move || loop {
            if let Err(e) = check_and_enqueue_due(&core) {
                tracing::warn!("dream 调度检查失败（忽略，下次再试）: {e:#}");
            }
            std::thread::sleep(TICK);
        })
        .expect("无法创建 dream 调度线程");
}
