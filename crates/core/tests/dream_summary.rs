use mem1_core::app::{AppCore, InitOptions};
use mem1_core::db::Db;
use mem1_core::dream::summary::{estimate_summary, Period};
use mem1_core::secrets::MemorySecretStore;
use mem1_core::settings::{ModelBinding, Price, ProviderConfig, Settings};
use std::sync::Arc;

fn open() -> (tempfile::TempDir, Db) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("k.db")).unwrap();
    (dir, db)
}
/// 指定 uploaded_at 的 seed（窗口测试用）。source='upload'、status='ready'。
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

#[test]
fn estimate_window_excludes_old_reviews_and_textless() {
    let (_d, db) = open();
    let now = mem1_core::jobs::now_ms();
    seed_at(&db, "窗内1", Some("正文"), now - 2 * 86_400_000);
    seed_at(&db, "窗内2", Some("正文"), now - 6 * 86_400_000);
    seed_at(&db, "窗外", Some("正文"), now - 40 * 86_400_000);
    seed_at(&db, "无正文", None, now - 86_400_000);
    let review = seed_at(&db, "上次回顾", Some("回顾正文"), now - 86_400_000);
    db.write(move |c| {
        c.execute(
            "INSERT INTO dream_runs(started_at,status,report_doc_id) VALUES (0,'ok',?1)",
            [review],
        )?;
        Ok(())
    })
    .unwrap();
    // 同时存在一条 report_doc_id 为 NULL 的 run（仿 SP-1 run_dream）——锁住 eligible_docs 的 NOT IN NULL 守卫：
    // 若守卫被删，NOT IN 子查询含 NULL 会令整个 eligible 为空，下面的 docs==2 断言即失败。
    db.write(|c| {
        c.execute("INSERT INTO dream_runs(started_at,status) VALUES (0,'ok')", [])?;
        Ok(())
    })
    .unwrap();
    let e = estimate_summary(&db, Period::Week, &Settings::default()).unwrap();
    assert_eq!(e.docs, 2, "仅窗口内、有正文、非回顾的 2 篇");
    assert!(e.est_tokens > 0);
}

#[test]
fn estimate_prices_when_summary_model_known_else_none() {
    let (_d, db) = open();
    let now = mem1_core::jobs::now_ms();
    seed_at(&db, "A", Some("正文一二三"), now - 86_400_000);
    let mut s = Settings::default();
    s.task_models.summary = Some(ModelBinding { provider: "p".into(), model: "m".into() });
    s.price_table.insert("m".into(), Price { prompt_per_1m: 1000.0, completion_per_1m: 0.0 });
    assert!(estimate_summary(&db, Period::Week, &s).unwrap().est_cost.is_some());

    let mut s2 = Settings::default();
    s2.task_models.summary = Some(ModelBinding { provider: "p".into(), model: "未知".into() });
    assert_eq!(estimate_summary(&db, Period::Week, &s2).unwrap().est_cost, None);
}

#[test]
fn estimate_empty_window_is_zero() {
    let (_d, db) = open();
    let now = mem1_core::jobs::now_ms();
    seed_at(&db, "很旧", Some("正文"), now - 99 * 86_400_000);
    let e = estimate_summary(&db, Period::Week, &Settings::default()).unwrap();
    assert_eq!(e.docs, 0);
    assert_eq!(e.est_tokens, 0);
}

fn count(db: &Db, sql: &str) -> i64 {
    let sql = sql.to_string();
    db.read(move |c| Ok(c.query_row(&sql, [], |r| r.get(0))?)).unwrap()
}

/// chat 端点恒返回固定回顾正文 + 指定 usage tokens；summary 绑定指向 mock。
async fn summary_env(content: &str, prompt_tokens: i64) -> (tempfile::TempDir, Arc<AppCore>, wiremock::MockServer) {
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let (core, _g) = AppCore::init(
        dir.path().join("data"),
        InitOptions { enable_logging: false, secrets: Some(secrets) },
    )
    .unwrap();
    let server = wiremock::MockServer::start().await;
    let body = serde_json::json!({
        "choices": [{ "message": { "content": content } }],
        "usage": { "prompt_tokens": prompt_tokens, "completion_tokens": 0 }
    });
    wiremock::Mock::given(wiremock::matchers::path("/chat/completions"))
        .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(body))
        .mount(&server)
        .await;
    {
        let mut s = core.settings.lock().unwrap();
        s.providers.push(ProviderConfig {
            name: "mock".into(),
            base_url: server.uri(),
            model: "m".into(),
            api_key_ref: "provider/mock".into(),
            no_embedding: true,
        });
        s.task_models.summary = Some(ModelBinding { provider: "mock".into(), model: "m".into() });
    }
    core.secrets.set("provider/mock", "k").unwrap();
    (dir, core, server)
}

fn user_tag_pairs(db: &Db) -> Vec<(i64, i64)> {
    db.read(|c| {
        let mut s = c.prepare("SELECT doc_id, tag_id FROM doc_tags WHERE origin='user' ORDER BY doc_id, tag_id")?;
        Ok(s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?)
    })
    .unwrap()
}
fn add_user_tag(db: &Db, doc_id: i64, tag_id: i64) {
    db.write(move |c| {
        c.execute("INSERT OR IGNORE INTO tags(id,name,created_at) VALUES (?1,?1||'',0)", [tag_id])?;
        c.execute(
            "INSERT INTO doc_tags(doc_id,tag_id,origin,status,created_at) VALUES (?1,?2,'user','confirmed',0)",
            rusqlite::params![doc_id, tag_id],
        )?;
        Ok(())
    })
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn run_summary_generates_doc_and_preserves_user_tags() {
    let (_d, core, _s) = summary_env("# 本周回顾\n- 要点一\n- 要点二", 5).await;
    let now = mem1_core::jobs::now_ms();
    let d1 = seed_at(&core.db, "笔记A", Some("正文A"), now - 86_400_000);
    seed_at(&core.db, "笔记B", Some("正文B"), now - 2 * 86_400_000);
    add_user_tag(&core.db, d1, 7);
    seed_at(&core.db, "很旧", Some("正文"), now - 99 * 86_400_000);
    let before = user_tag_pairs(&core.db);

    let core2 = core.clone();
    let stats = tokio::task::spawn_blocking(move || {
        mem1_core::dream::summary::run_summary(&core2, Period::Week, "6月8日~6月15日")
    })
    .await
    .unwrap()
    .unwrap();

    assert_eq!(stats.docs, 2, "仅窗口内文档");
    let did = stats.doc_id.expect("应产出回顾文档");
    assert_eq!(
        count(&core.db, &format!("SELECT count(*) FROM documents WHERE id={did} AND source='note'")),
        1,
        "回顾文档 source='note'"
    );
    let title: String = core
        .db
        .read(move |c| Ok(c.query_row(&format!("SELECT title FROM documents WHERE id={did}"), [], |r| r.get(0))?))
        .unwrap();
    assert!(title.starts_with("周回顾 · "), "标题前缀: {title}");
    assert_eq!(
        count(&core.db, &format!("SELECT count(*) FROM dream_runs WHERE report_doc_id={did} AND status='ok'")),
        1,
        "report_doc_id 回填 + ok run"
    );
    assert!(count(&core.db, "SELECT count(*) FROM jobs WHERE kind='ingest'") >= 1, "ingest 已入队");
    assert_eq!(user_tag_pairs(&core.db), before, "用户标签集合必须零变化（FR-404）");
    assert_eq!(count(&core.db, "SELECT count(*) FROM dream_runs WHERE kind='summary'"), 1, "run_summary 写 kind='summary'");
}

#[tokio::test(flavor = "multi_thread")]
async fn run_summary_aborts_at_cost_cap() {
    let (_d, core, _s) = summary_env("回顾正文", 5).await;
    let now = mem1_core::jobs::now_ms();
    seed_at(&core.db, "A", Some(&"字".repeat(500)), now - 86_400_000);
    {
        let mut s = core.settings.lock().unwrap();
        s.price_table.insert("m".into(), Price { prompt_per_1m: 1000.0, completion_per_1m: 0.0 });
        s.dream_cost_cap = 0.0;
    }
    let core2 = core.clone();
    let stats = tokio::task::spawn_blocking(move || {
        mem1_core::dream::summary::run_summary(&core2, Period::Week, "x")
    })
    .await
    .unwrap()
    .unwrap();
    assert!(stats.aborted_at_cap, "估费 > cap 应前置中止");
    assert!(stats.doc_id.is_none(), "中止不产出文档");
    assert_eq!(count(&core.db, "SELECT count(*) FROM documents WHERE source='note'"), 0);
    assert_eq!(count(&core.db, "SELECT count(*) FROM llm_usage"), 0, "未调用 LLM");
    assert_eq!(count(&core.db, "SELECT count(*) FROM dream_runs WHERE status='partial'"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn run_summary_empty_window_ok_no_output() {
    let (_d, core, _s) = summary_env("回顾", 5).await;
    let now = mem1_core::jobs::now_ms();
    seed_at(&core.db, "旧", Some("正文"), now - 99 * 86_400_000);
    let core2 = core.clone();
    let stats = tokio::task::spawn_blocking(move || {
        mem1_core::dream::summary::run_summary(&core2, Period::Week, "x")
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(stats.docs, 0);
    assert!(stats.doc_id.is_none());
    assert_eq!(count(&core.db, "SELECT count(*) FROM dream_runs WHERE status='ok'"), 1);
    assert_eq!(count(&core.db, "SELECT count(*) FROM documents WHERE source='note'"), 0);
    assert_eq!(count(&core.db, "SELECT count(*) FROM llm_usage"), 0, "空窗口不调用 LLM");
}

#[tokio::test(flavor = "multi_thread")]
async fn run_summary_records_failed_when_summary_unconfigured() {
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let (core, _g) = AppCore::init(
        dir.path().join("data"),
        InitOptions { enable_logging: false, secrets: Some(secrets) },
    )
    .unwrap();
    let now = mem1_core::jobs::now_ms();
    seed_at(&core.db, "A", Some("正文"), now - 86_400_000);
    let core2 = core.clone();
    let stats = tokio::task::spawn_blocking(move || {
        mem1_core::dream::summary::run_summary(&core2, Period::Week, "x")
    })
    .await
    .unwrap()
    .unwrap();
    assert!(stats.doc_id.is_none());
    assert_eq!(count(&core.db, "SELECT count(*) FROM dream_runs WHERE status='failed'"), 1);
}

#[test]
fn enqueue_summary_guards_reentry() {
    let (_d, db) = open();
    assert!(
        mem1_core::dream::summary::enqueue_summary(&db, Period::Week, "x").unwrap().is_some(),
        "首次入队"
    );
    assert!(
        mem1_core::dream::summary::enqueue_summary(&db, Period::Month, "y").unwrap().is_none(),
        "活跃任务在时不重复入队"
    );
}

#[test]
fn list_summaries_only_runs_with_report_doc() {
    use mem1_core::dream::report;
    let (_d, db) = open();
    // run #1：无 report_doc_id（不应出现）
    db.write(|c| {
        c.execute("INSERT INTO dream_runs(started_at,status) VALUES (0,'ok')", [])?;
        Ok(())
    })
    .unwrap();
    // run #2:有回顾文档
    let doc = seed_at(&db, "周回顾 · 6月", Some("回顾正文"), 1000);
    db.write(move |c| {
        c.execute(
            "INSERT INTO dream_runs(started_at,finished_at,status,cost_estimate,report_doc_id)
             VALUES (0,10,'ok',0.5,?1)",
            [doc],
        )?;
        Ok(())
    })
    .unwrap();
    let rows = report::list_summaries(&db, 50).unwrap();
    assert_eq!(rows.len(), 1, "仅 report_doc_id 非空的 run");
    assert_eq!(rows[0].doc_id, doc);
    assert_eq!(rows[0].title, "周回顾 · 6月");
    assert_eq!(rows[0].cost, Some(0.5));
}

#[tokio::test(flavor = "multi_thread")]
async fn run_summary_drops_over_budget() {
    let (_d, core, _s) = summary_env("回顾", 5).await;
    let now = mem1_core::jobs::now_ms();
    for i in 0..130 {
        seed_at(&core.db, &format!("D{i}"), Some(&"字".repeat(300)), now - 86_400_000);
    }
    let core2 = core.clone();
    let stats = tokio::task::spawn_blocking(move || {
        mem1_core::dream::summary::run_summary(&core2, Period::Week, "x")
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(stats.docs, 130);
    assert!(stats.dropped > 0, "超 MAX_INPUT_CHARS 应丢弃部分较早文档");
    assert_eq!(stats.used + stats.dropped, 130);
}
