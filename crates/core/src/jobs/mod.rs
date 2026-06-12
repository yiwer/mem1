pub mod runner;

use crate::db::Db;
use anyhow::Result;
use rusqlite::OptionalExtension;

pub const MAX_ATTEMPTS: u32 = 3;

#[derive(Debug, Clone, PartialEq)]
pub struct Job {
    pub id: i64,
    pub kind: String,
    pub payload: String,
    pub status: String,
    pub attempts: u32,
    pub next_retry_at: Option<i64>,
    pub error: Option<String>,
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

pub fn enqueue(db: &Db, kind: &str, payload: &serde_json::Value) -> Result<i64> {
    let kind = kind.to_string();
    let payload = payload.to_string();
    db.write(move |c| {
        let t = now_ms();
        c.execute(
            "INSERT INTO jobs(kind, payload, created_at, updated_at) VALUES (?1, ?2, ?3, ?3)",
            rusqlite::params![kind, payload, t],
        )?;
        Ok(c.last_insert_rowid())
    })
}

/// 取一条到期的 queued 任务并原子地置为 running（attempts+1）。
/// 选取与置位在同一写闭包内完成，多 worker 不会重复认领。
pub fn claim_next(db: &Db) -> Result<Option<Job>> {
    db.write(move |c| {
        let t = now_ms();
        let found = c
            .query_row(
                "SELECT id, kind, payload, attempts FROM jobs
                 WHERE status = 'queued' AND (next_retry_at IS NULL OR next_retry_at <= ?1)
                 ORDER BY id LIMIT 1",
                [t],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, u32>(3)?,
                    ))
                },
            )
            .optional()?;
        let Some((id, kind, payload, attempts)) = found else {
            return Ok(None);
        };
        c.execute(
            "UPDATE jobs SET status = 'running', attempts = attempts + 1, updated_at = ?2
             WHERE id = ?1",
            rusqlite::params![id, t],
        )?;
        Ok(Some(Job {
            id,
            kind,
            payload,
            status: "running".into(),
            attempts: attempts + 1,
            next_retry_at: None,
            error: None,
        }))
    })
}

pub fn complete(db: &Db, id: i64) -> Result<()> {
    db.write(move |c| {
        c.execute(
            "UPDATE jobs SET status = 'succeeded', error = NULL, updated_at = ?2 WHERE id = ?1",
            rusqlite::params![id, now_ms()],
        )?;
        Ok(())
    })
}

/// 失败处理：未达上限 → 重新排队并按退避计划延后；达上限 → failed（NFR-4）。
///
/// 前置条件：`attempts` 必须取自刚 `claim_next` 返回的 running 任务（即 ≥1）。
/// 对未认领任务调用不会校验状态——会把 queued 任务改写为带 error 重排队。
pub fn fail(db: &Db, id: i64, attempts: u32, err: &str) -> Result<()> {
    fail_with_backoff(db, id, attempts, err, backoff_ms)
}

pub fn fail_with_backoff(
    db: &Db,
    id: i64,
    attempts: u32,
    err: &str,
    backoff: fn(u32) -> u64,
) -> Result<()> {
    let err = err.to_string();
    db.write(move |c| {
        let t = now_ms();
        if attempts >= MAX_ATTEMPTS {
            c.execute(
                "UPDATE jobs SET status = 'failed', error = ?2, next_retry_at = NULL, updated_at = ?3
                 WHERE id = ?1",
                rusqlite::params![id, err, t],
            )?;
        } else {
            let delay = backoff(attempts) as i64;
            c.execute(
                "UPDATE jobs SET status = 'queued', error = ?2, next_retry_at = ?3, updated_at = ?4
                 WHERE id = ?1",
                rusqlite::params![id, err, t + delay, t],
            )?;
        }
        Ok(())
    })
}

/// 1s / 4s / 16s ± 20% jitter。jitter 取时钟纳秒，避免引入 rand 依赖。
pub fn backoff_ms(attempt: u32) -> u64 {
    let base: u64 = match attempt {
        1 => 1_000,
        2 => 4_000,
        _ => 16_000,
    };
    let span = base / 5;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .subsec_nanos() as u64;
    base - span + nanos % (span * 2 + 1)
}

/// 恢复挂起任务：paused → queued（离线恢复等场景；§11.3）。
pub fn resume_paused(db: &Db) -> Result<usize> {
    db.write(|c| {
        let n = c.execute(
            "UPDATE jobs SET status='queued', paused_reason=NULL, next_retry_at=NULL,
                    updated_at=?1
             WHERE status='paused'",
            [now_ms()],
        )?;
        Ok(n)
    })
}

/// 启动恢复：崩溃遗留的 running → queued，立即可重跑（NFR-4）。
pub fn recover_running(db: &Db) -> Result<usize> {
    db.write(|c| {
        let n = c.execute(
            "UPDATE jobs SET status = 'queued', next_retry_at = NULL, updated_at = ?1
             WHERE status = 'running'",
            [now_ms()],
        )?;
        Ok(n)
    })
}

pub fn get(db: &Db, id: i64) -> Result<Job> {
    db.read(|c| {
        Ok(c.query_row(
            "SELECT id, kind, payload, status, attempts, next_retry_at, error
             FROM jobs WHERE id = ?1",
            [id],
            |r| {
                Ok(Job {
                    id: r.get(0)?,
                    kind: r.get(1)?,
                    payload: r.get(2)?,
                    status: r.get(3)?,
                    attempts: r.get(4)?,
                    next_retry_at: r.get(5)?,
                    error: r.get(6)?,
                })
            },
        )?)
    })
}
