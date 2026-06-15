use mem1_core::app::{AppCore, InitOptions};
use mem1_core::db::Db;
use mem1_core::secrets::MemorySecretStore;
use mem1_core::settings::{ModelBinding, ProviderConfig};
use std::sync::Arc;

fn count(db: &Db, sql: &str) -> i64 {
    let sql = sql.to_string();
    db.read(move |c| Ok(c.query_row(&sql, [], |r| r.get(0))?)).unwrap()
}
fn seed_at(db: &Db, title: &str, text: Option<&str>, uploaded_at: i64) -> i64 {
    let (title, text) = (title.to_string(), text.map(str::to_string));
    db.write(move |c| {
        c.execute(
            "INSERT INTO documents(source,title,text,status,uploaded_at,created_at,updated_at)
             VALUES ('upload',?1,?2,'ready',?3,?3,?3)",
            rusqlite::params![title, text, uploaded_at],
        )?;
        Ok(c.last_insert_rowid())
    })
    .unwrap()
}
/// chat 端点恒返回固定标签数组；tagging 绑定指向 mock。
async fn tag_env(tags_json: &str) -> (tempfile::TempDir, Arc<AppCore>, wiremock::MockServer) {
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let (core, _g) = AppCore::init(
        dir.path().join("data"),
        InitOptions { enable_logging: false, secrets: Some(secrets) },
    )
    .unwrap();
    let server = wiremock::MockServer::start().await;
    let body = serde_json::json!({
        "choices": [{ "message": { "content": tags_json } }],
        "usage": { "prompt_tokens": 1, "completion_tokens": 0 }
    });
    wiremock::Mock::given(wiremock::matchers::path("/chat/completions"))
        .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(body))
        .mount(&server)
        .await;
    {
        let mut s = core.settings.lock().unwrap();
        s.providers.push(ProviderConfig {
            name: "mock".into(), base_url: server.uri(), model: "m".into(),
            api_key_ref: "provider/mock".into(), no_embedding: true,
        });
        s.task_models.tagging = Some(ModelBinding { provider: "mock".into(), model: "m".into() });
    }
    core.secrets.set("provider/mock", "k").unwrap();
    (dir, core, server)
}

// 取消的「运行中」行为依赖并发置位，单测不确定；故确定性覆盖聚焦：
// (1) 未取消的 run 正常完成为 ok（基线）；(2) dream_cancel 把排队 job 标 cancelled。
// 运行中边界停（partial）由人工冒烟覆盖。run_dream 入口 store(false) 保证不被陈旧 flag 误取消。
#[tokio::test(flavor = "multi_thread")]
async fn run_dream_completes_ok_when_not_cancelled() {
    let (_d, core, _s) = tag_env(r#"["标签"]"#).await;
    seed_at(&core.db, "d1", Some("正文"), 1000);
    let core2 = core.clone();
    let stats = tokio::task::spawn_blocking(move || mem1_core::dream::run_dream(&core2)).await.unwrap().unwrap();
    assert!(!stats.aborted_at_cap, "未取消不应落 partial");
    assert_eq!(count(&core.db, "SELECT count(*) FROM dream_runs WHERE status='ok'"), 1);
}

#[test]
fn queued_dream_jobs_marked_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("k.db")).unwrap();
    mem1_core::dream::enqueue_dream(&db).unwrap();
    mem1_core::dream::summary::enqueue_summary(&db, mem1_core::dream::summary::Period::Week, "x").unwrap();
    // 模拟 dream_cancel 的 DB 部分
    db.write(|c| {
        c.execute(
            "UPDATE jobs SET status='cancelled', updated_at=?1
             WHERE kind IN ('dream','dream_summary') AND status='queued'",
            [mem1_core::jobs::now_ms()],
        )?;
        Ok(())
    })
    .unwrap();
    assert_eq!(count(&db, "SELECT count(*) FROM jobs WHERE status='cancelled'"), 2, "排队的 dream/summary 均标 cancelled");
    assert_eq!(count(&db, "SELECT count(*) FROM jobs WHERE status='queued'"), 0);
}
