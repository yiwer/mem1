use mem1_core::db::Db;
use mem1_core::dream::estimate;
use mem1_core::settings::{ModelBinding, Price, Settings};
use mem1_core::app::{AppCore, InitOptions};
use mem1_core::secrets::MemorySecretStore;
use mem1_core::settings::ProviderConfig;
use std::sync::Arc;

fn open() -> (tempfile::TempDir, Db) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("k.db")).unwrap();
    (dir, db)
}
fn seed(db: &Db, title: &str, text: Option<&str>) -> i64 {
    let (title, text) = (title.to_string(), text.map(str::to_string));
    db.write(move |c| {
        c.execute("INSERT INTO documents(source,title,text,status,uploaded_at,created_at,updated_at)
                   VALUES ('upload',?1,?2,'ready',1000,1000,1000)", rusqlite::params![title, text])?;
        Ok(c.last_insert_rowid())
    }).unwrap()
}
fn add_tag(db: &Db, doc_id: i64, tag_id: i64, origin: &str, status: &str) {
    let (origin, status) = (origin.to_string(), status.to_string());
    db.write(move |c| {
        c.execute("INSERT OR IGNORE INTO tags(id,name,created_at) VALUES (?1,?1||'',0)", [tag_id])?;
        c.execute("INSERT INTO doc_tags(doc_id,tag_id,origin,status,created_at) VALUES (?1,?2,?3,?4,0)",
                  rusqlite::params![doc_id, tag_id, origin, status])?;
        Ok(())
    }).unwrap();
}

#[test]
fn eligible_excludes_tagged_includes_gap_and_rejected_only() {
    let (_d, db) = open();
    let gap = seed(&db, "缺口", Some("正文"));
    let confirmed = seed(&db, "已确认", Some("正文")); add_tag(&db, confirmed, 1, "user", "confirmed");
    let suggested = seed(&db, "待确认", Some("正文")); add_tag(&db, suggested, 2, "ai", "suggested");
    let rejected = seed(&db, "仅拒绝", Some("正文")); add_tag(&db, rejected, 3, "ai", "rejected");
    seed(&db, "无正文", None);
    let ids = estimate::eligible_doc_ids(&db).unwrap();
    assert!(ids.contains(&gap) && ids.contains(&rejected), "缺口与 rejected-only 应纳入: {ids:?}");
    assert!(!ids.contains(&confirmed) && !ids.contains(&suggested), "已确认/待确认应排除");
    assert_eq!(ids.len(), 2);
}

#[test]
fn estimate_counts_tokens_and_prices_when_model_known() {
    let (_d, db) = open();
    seed(&db, "a", Some(&"字".repeat(100)));
    seed(&db, "b", Some(&"字".repeat(5000)));
    let mut s = Settings::default();
    s.task_models.tagging = Some(ModelBinding { provider: "p".into(), model: "m".into() });
    s.price_table.insert("m".into(), Price { prompt_per_1m: 1000.0, completion_per_1m: 0.0 });
    let e = estimate::estimate(&db, &s).unwrap();
    assert_eq!(e.docs, 2);
    assert_eq!(e.est_tokens, (100 + 40) + (3000 + 40));
    assert_eq!(e.est_cost, Some(3180.0 / 1_000_000.0 * 1000.0));
    let mut s2 = Settings::default();
    s2.task_models.tagging = Some(ModelBinding { provider: "p".into(), model: "未知".into() });
    assert_eq!(estimate::estimate(&db, &s2).unwrap().est_cost, None);
}

/// chat 端点恒返回固定标签数组 + 指定 usage tokens；tagging 绑定指向 mock。
async fn dream_env(tags_json: &str, prompt_tokens: i64) -> (tempfile::TempDir, Arc<AppCore>, wiremock::MockServer) {
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let (core, _g) = AppCore::init(dir.path().join("data"),
        InitOptions { enable_logging: false, secrets: Some(secrets) }).unwrap();
    let server = wiremock::MockServer::start().await;
    let body = serde_json::json!({
        "choices": [{ "message": { "content": tags_json } }],
        "usage": { "prompt_tokens": prompt_tokens, "completion_tokens": 0 }
    });
    wiremock::Mock::given(wiremock::matchers::path("/chat/completions"))
        .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(body))
        .mount(&server).await;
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

fn user_tag_pairs(db: &Db) -> Vec<(i64, i64)> {
    db.read(|c| {
        let mut s = c.prepare("SELECT doc_id, tag_id FROM doc_tags WHERE origin='user' ORDER BY doc_id, tag_id")?;
        Ok(s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?)
    }).unwrap()
}
fn count(db: &Db, sql: &str) -> i64 { let sql=sql.to_string(); db.read(move|c| Ok(c.query_row(&sql,[],|r|r.get(0))?)).unwrap() }

#[tokio::test(flavor = "multi_thread")]
async fn run_dream_suggests_for_gap_docs_only_and_preserves_user_tags() {
    let (_d, core, _s) = dream_env(r#"["知识管理","检索"]"#, 1).await;
    let gap = seed(&core.db, "缺口", Some("正文若干"));
    let tagged = seed(&core.db, "已治理", Some("正文若干"));
    add_tag(&core.db, tagged, 9, "user", "confirmed");
    let before = user_tag_pairs(&core.db);

    let core2 = core.clone();
    let stats = tokio::task::spawn_blocking(move || mem1_core::dream::run_dream(&core2))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stats.processed, 1, "只处理缺口文档");
    assert_eq!(stats.docs_with_suggestions, 1);
    assert!(stats.suggested >= 1);
    assert_eq!(count(&core.db,
        &format!("SELECT count(*) FROM doc_tags WHERE doc_id={gap} AND origin='ai' AND status='suggested'")), 2);
    assert_eq!(count(&core.db,
        &format!("SELECT count(*) FROM doc_tags WHERE doc_id={tagged} AND origin='ai'")), 0);
    assert_eq!(user_tag_pairs(&core.db), before, "用户标签集合必须零变化（FR-404）");
    assert_eq!(count(&core.db, "SELECT count(*) FROM dream_runs WHERE status='ok'"), 1);
    assert_eq!(count(&core.db, "SELECT count(*) FROM dream_runs WHERE kind='tagging'"), 1, "run_dream 写 kind='tagging'");
}

#[tokio::test(flavor = "multi_thread")]
async fn run_dream_aborts_at_cost_cap() {
    let (_d, core, _s) = dream_env(r#"["标签"]"#, 1).await;
    seed(&core.db, "d1", Some("正文")); seed(&core.db, "d2", Some("正文"));
    {
        let mut s = core.settings.lock().unwrap();
        s.price_table.insert("m".into(), Price { prompt_per_1m: 1000.0, completion_per_1m: 0.0 });
        s.dream_cost_cap = 0.0;
    }
    let core2 = core.clone();
    let stats = tokio::task::spawn_blocking(move || mem1_core::dream::run_dream(&core2))
        .await
        .unwrap()
        .unwrap();
    assert!(stats.aborted_at_cap, "应因超上限在边界中止");
    assert_eq!(stats.processed, 1, "第一篇后即停");
    assert_eq!(count(&core.db, "SELECT count(*) FROM dream_runs WHERE status='partial'"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn run_dream_records_failed_when_tagging_unconfigured() {
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let (core, _g) = AppCore::init(dir.path().join("data"),
        InitOptions { enable_logging: false, secrets: Some(secrets) }).unwrap();
    seed(&core.db, "d", Some("正文"));
    let core2 = core.clone();
    let stats = tokio::task::spawn_blocking(move || mem1_core::dream::run_dream(&core2))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stats.processed, 0);
    assert_eq!(count(&core.db, "SELECT count(*) FROM dream_runs WHERE status='failed'"), 1);
}

#[test]
fn enqueue_dream_guards_reentry() {
    let (_d, db) = open();
    assert!(mem1_core::dream::enqueue_dream(&db).unwrap().is_some(), "首次入队");
    assert!(mem1_core::dream::enqueue_dream(&db).unwrap().is_none(), "活跃任务在时不重复入队");
}

#[test]
fn report_list_and_detail() {
    use mem1_core::dream::report;
    let (_d, db) = open();
    db.write(|c| {
        c.execute("INSERT INTO dream_runs(started_at,finished_at,status,stats,cost_estimate) VALUES (0,10,'ok','{}',1.5)", [])?;
        c.execute("INSERT INTO dream_runs(started_at,status) VALUES (0,'running')", [])?;
        Ok(())
    }).unwrap();
    let runs = report::list_runs(&db, 50).unwrap();
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0].id, 2, "id 降序");
    assert_eq!(runs[1].cost, Some(1.5));

    let gap = seed(&db, "缺口", Some("正文"));
    add_tag(&db, gap, 1, "ai", "suggested"); // created_at=0 >= run.started_at=0
    let usr = seed(&db, "用户标注", Some("正文"));
    add_tag(&db, usr, 2, "user", "confirmed");
    let det = report::run_detail(&db, 1).unwrap();
    assert_eq!(det.len(), 1, "仅有 ai/suggested 的文档出现");
    assert_eq!(det[0].doc_id, gap);
    assert!(det[0].tags.contains(&"1".to_string()));
}
