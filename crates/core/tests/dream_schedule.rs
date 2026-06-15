use mem1_core::app::{AppCore, InitOptions};
use mem1_core::db::Db;
use mem1_core::dream::schedule::check_and_enqueue_due;
use mem1_core::dream::summary::Period;
use mem1_core::secrets::MemorySecretStore;
use std::sync::Arc;

fn core_with() -> (tempfile::TempDir, Arc<AppCore>) {
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let (core, _g) = AppCore::init(
        dir.path().join("data"),
        InitOptions { enable_logging: false, secrets: Some(secrets) },
    )
    .unwrap();
    (dir, core)
}
fn count(db: &Db, sql: &str) -> i64 {
    let sql = sql.to_string();
    db.read(move |c| Ok(c.query_row(&sql, [], |r| r.get(0))?)).unwrap()
}
fn seed_run(db: &Db, kind: &str, started_at: i64) {
    let kind = kind.to_string();
    db.write(move |c| {
        c.execute(
            "INSERT INTO dream_runs(started_at, status, kind) VALUES (?1, 'ok', ?2)",
            rusqlite::params![started_at, kind],
        )?;
        Ok(())
    })
    .unwrap();
}

#[test]
fn both_off_enqueues_nothing() {
    let (_d, core) = core_with();
    check_and_enqueue_due(&core).unwrap();
    assert_eq!(count(&core.db, "SELECT count(*) FROM jobs WHERE kind IN ('dream','dream_summary')"), 0);
}

#[test]
fn auto_tag_first_time_is_due_and_enqueues() {
    let (_d, core) = core_with();
    core.settings.lock().unwrap().dream_auto_tag = true;
    check_and_enqueue_due(&core).unwrap();
    assert_eq!(count(&core.db, "SELECT count(*) FROM jobs WHERE kind='dream'"), 1, "首次到期入队");
    check_and_enqueue_due(&core).unwrap();
    assert_eq!(count(&core.db, "SELECT count(*) FROM jobs WHERE kind='dream'"), 1, "防重入队");
}

#[test]
fn auto_tag_not_due_within_a_day() {
    let (_d, core) = core_with();
    core.settings.lock().unwrap().dream_auto_tag = true;
    let now = mem1_core::jobs::now_ms();
    seed_run(&core.db, "tagging", now - 3_600_000);
    check_and_enqueue_due(&core).unwrap();
    assert_eq!(count(&core.db, "SELECT count(*) FROM jobs WHERE kind='dream'"), 0, "未过 1 天不入队");
}

#[test]
fn auto_summary_weekly_due_distinguishes_kind() {
    let (_d, core) = core_with();
    core.settings.lock().unwrap().dream_auto_summary = Some(Period::Week);
    let now = mem1_core::jobs::now_ms();
    seed_run(&core.db, "tagging", now - 8 * 86_400_000);
    check_and_enqueue_due(&core).unwrap();
    assert_eq!(count(&core.db, "SELECT count(*) FROM jobs WHERE kind='dream_summary'"), 1, "summary 首次到期");
    assert_eq!(count(&core.db, "SELECT count(*) FROM jobs WHERE kind='dream'"), 0, "tagging 开关关");
}

#[test]
fn auto_summary_not_due_within_period() {
    let (_d, core) = core_with();
    core.settings.lock().unwrap().dream_auto_summary = Some(Period::Week);
    let now = mem1_core::jobs::now_ms();
    seed_run(&core.db, "summary", now - 3 * 86_400_000);
    check_and_enqueue_due(&core).unwrap();
    assert_eq!(count(&core.db, "SELECT count(*) FROM jobs WHERE kind='dream_summary'"), 0, "未过 7 天不入队");
}
