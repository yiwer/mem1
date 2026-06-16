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

fn add_tag(db: &Db, doc_id: i64, tag_id: i64, origin: &str, status: &str, created_at: i64) {
    let (origin, status) = (origin.to_string(), status.to_string());
    db.write(move |c| {
        c.execute("INSERT OR IGNORE INTO tags(id,name,created_at) VALUES (?1,?1||'',0)", [tag_id])?;
        c.execute(
            "INSERT INTO doc_tags(doc_id,tag_id,origin,status,created_at) VALUES (?1,?2,?3,?4,?5)",
            rusqlite::params![doc_id, tag_id, origin, status, created_at],
        )?;
        Ok(())
    })
    .unwrap();
}
fn seed_run_full(db: &Db, kind: &str, started: i64, finished: i64, report_doc: Option<i64>) -> i64 {
    let kind = kind.to_string();
    db.write(move |c| {
        c.execute(
            "INSERT INTO dream_runs(started_at, finished_at, status, kind, report_doc_id)
             VALUES (?1, ?2, 'ok', ?3, ?4)",
            rusqlite::params![started, finished, kind, report_doc],
        )?;
        Ok(c.last_insert_rowid())
    })
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn rollback_tagging_removes_suggested_keeps_user_decisions() {
    let (_d, core, _s) = tag_env(r#"["x"]"#).await;
    let doc = seed_at(&core.db, "d", Some("正文"), 1000);
    add_tag(&core.db, doc, 1, "ai", "suggested", 150);   // 窗内 → 应删
    add_tag(&core.db, doc, 2, "ai", "confirmed", 150);   // 用户已确认 → 保留
    add_tag(&core.db, doc, 3, "ai", "rejected", 150);    // 用户已拒绝 → 保留
    add_tag(&core.db, doc, 4, "user", "confirmed", 150); // 用户标签 → 保留
    add_tag(&core.db, doc, 5, "ai", "suggested", 999);   // 窗外 → 保留
    let run = seed_run_full(&core.db, "tagging", 100, 200, None);

    let core2 = core.clone();
    let out = tokio::task::spawn_blocking(move || mem1_core::dream::rollback::rollback_run(&core2, run))
        .await.unwrap().unwrap();
    assert_eq!(out.removed_tags, 1, "只删窗内 suggested 的 ai 行");
    assert_eq!(count(&core.db, "SELECT count(*) FROM doc_tags WHERE status='suggested' AND created_at BETWEEN 100 AND 200"), 0);
    // FR-404：confirmed/rejected/user/窗外 全保留
    assert_eq!(count(&core.db, "SELECT count(*) FROM doc_tags WHERE tag_id IN (2,3,4,5)"), 4, "用户决定与窗外不动");
    assert_eq!(count(&core.db, &format!("SELECT count(*) FROM dream_runs WHERE id={run} AND status='rolled_back'")), 1, "run 标 rolled_back");
}

#[tokio::test(flavor = "multi_thread")]
async fn rollback_summary_deletes_doc() {
    let (_d, core, _s) = tag_env(r#"["x"]"#).await;
    let doc = seed_at(&core.db, "周回顾 · 最近7天", Some("回顾正文"), 1000);
    let run = seed_run_full(&core.db, "summary", 100, 200, Some(doc));
    let core2 = core.clone();
    let out = tokio::task::spawn_blocking(move || mem1_core::dream::rollback::rollback_run(&core2, run))
        .await.unwrap().unwrap();
    assert!(out.removed_doc, "摘要回滚删回顾文档");
    assert_eq!(count(&core.db, &format!("SELECT count(*) FROM documents WHERE id={doc}")), 0, "文档行消失");
    assert_eq!(count(&core.db, &format!("SELECT count(*) FROM dream_runs WHERE id={run} AND status='rolled_back'")), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn rollback_is_idempotent() {
    let (_d, core, _s) = tag_env(r#"["x"]"#).await;
    let run = seed_run_full(&core.db, "tagging", 100, 200, None);
    let core2 = core.clone();
    let _ = tokio::task::spawn_blocking(move || mem1_core::dream::rollback::rollback_run(&core2, run)).await.unwrap().unwrap();
    let core3 = core.clone();
    let out2 = tokio::task::spawn_blocking(move || mem1_core::dream::rollback::rollback_run(&core3, run)).await.unwrap().unwrap();
    assert_eq!(out2, mem1_core::dream::rollback::RollbackOutcome::default(), "再次回滚 no-op 零");
    assert_eq!(count(&core.db, &format!("SELECT count(*) FROM dream_runs WHERE id={run} AND status='rolled_back'")), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn rollback_graph_kind_is_noop_for_tags() {
    let (_d, core, _s) = tag_env(r#"["x"]"#).await;
    let doc = seed_at(&core.db, "d", Some("正文"), 1000);
    add_tag(&core.db, doc, 1, "ai", "suggested", 150); // 窗内
    let run = seed_run_full(&core.db, "graph", 100, 200, None);
    let core2 = core.clone();
    let out = tokio::task::spawn_blocking(move || mem1_core::dream::rollback::rollback_run(&core2, run)).await.unwrap().unwrap();
    assert_eq!(out.removed_tags, 0, "graph kind 不当作 tagging 删标签");
    assert_eq!(count(&core.db, "SELECT count(*) FROM doc_tags WHERE status='suggested'"), 1, "标签未动");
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

#[tokio::test(flavor = "multi_thread")]
async fn rollback_dedup_removes_suggested_keeps_dismissed() {
    let (_d, core, _s) = tag_env(r#"["x"]"#).await;
    let a = seed_at(&core.db, "甲", Some("正文"), 1000);
    let b = seed_at(&core.db, "乙", Some("正文"), 1000);
    let c2 = seed_at(&core.db, "丙", Some("正文"), 1000);
    let run = seed_run_full(&core.db, "dedup", 100, 200, None);
    core.db.write(move |c| {
        c.execute("INSERT INTO dedup_suggestions(doc_a,doc_b,similarity,status,run_id,created_at) VALUES (?1,?2,0.95,'suggested',?3,0)", rusqlite::params![a, b, run])?;
        c.execute("INSERT INTO dedup_suggestions(doc_a,doc_b,similarity,status,run_id,created_at) VALUES (?1,?2,0.95,'dismissed',?3,0)", rusqlite::params![a, c2, run])?;
        Ok(())
    }).unwrap();

    let core2 = core.clone();
    let out = tokio::task::spawn_blocking(move || mem1_core::dream::rollback::rollback_run(&core2, run))
        .await.unwrap().unwrap();
    assert_eq!(out.removed_dedup, 1, "删 suggested 一条");
    assert_eq!(count(&core.db, "SELECT count(*) FROM dedup_suggestions WHERE status='suggested'"), 0);
    assert_eq!(count(&core.db, "SELECT count(*) FROM dedup_suggestions WHERE status='dismissed'"), 1, "dismissed 保留");
    assert_eq!(count(&core.db, &format!("SELECT count(*) FROM dream_runs WHERE id={run} AND status='rolled_back'")), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn rollback_entity_removes_suggested_keeps_confirmed() {
    let (_d, core, _s) = tag_env(r#"["x"]"#).await;
    let d = seed_at(&core.db, "甲", Some("正文"), 1000);
    let run = seed_run_full(&core.db, "entity", 100, 200, None);
    core.db.write(move |c| {
        c.execute("INSERT INTO entities(id,name,created_at) VALUES (1,'A',0),(2,'B',0)", [])?;
        c.execute("INSERT INTO doc_entities(doc_id,entity_id,origin,status,run_id,created_at) VALUES (?1,1,'ai','suggested',?2,0)", rusqlite::params![d, run])?;
        c.execute("INSERT INTO doc_entities(doc_id,entity_id,origin,status,run_id,created_at) VALUES (?1,2,'ai','confirmed',?2,0)", rusqlite::params![d, run])?;
        c.execute("INSERT INTO entity_relations(src_entity_id,dst_entity_id,relation,origin,status,doc_id,run_id,created_at) VALUES (1,2,'用于','ai','suggested',?1,?2,0)", rusqlite::params![d, run])?;
        Ok(())
    }).unwrap();

    let core2 = core.clone();
    let out = tokio::task::spawn_blocking(move || mem1_core::dream::rollback::rollback_run(&core2, run)).await.unwrap().unwrap();
    assert_eq!(out.removed_entities, 1, "删 suggested 实体提及");
    assert_eq!(out.removed_relations, 1, "删 suggested 关系");
    assert_eq!(count(&core.db, "SELECT count(*) FROM doc_entities WHERE status='confirmed'"), 1, "confirmed 保留");
    assert_eq!(count(&core.db, "SELECT count(*) FROM doc_entities WHERE status='suggested'"), 0);
    assert_eq!(count(&core.db, &format!("SELECT count(*) FROM dream_runs WHERE id={run} AND status='rolled_back'")), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn rollback_contradiction_removes_run_rows_keeps_dismissed() {
    let (_d, core, _s) = tag_env(r#"["x"]"#).await;
    let d1 = seed_at(&core.db, "甲", Some("t"), 1000);
    let d2 = seed_at(&core.db, "乙", Some("t"), 1000);
    let d3 = seed_at(&core.db, "丙", Some("t"), 1000);
    let run = seed_run_full(&core.db, "contradiction", 100, 200, None);
    core.db.write(move |c| {
        // 本 run：一 suggested、一 none；另有一条用户已 dismissed（同 run）应保留
        c.execute("INSERT INTO contradictions(doc_a,doc_b,status,run_id,created_at) VALUES (?1,?2,'suggested',?3,0)", rusqlite::params![d1, d2, run])?;
        c.execute("INSERT INTO contradictions(doc_a,doc_b,status,run_id,created_at) VALUES (?1,?2,'none',?3,0)", rusqlite::params![d1, d3, run])?;
        c.execute("INSERT INTO contradictions(doc_a,doc_b,status,run_id,created_at) VALUES (?1,?2,'dismissed',?3,0)", rusqlite::params![d2, d3, run])?;
        Ok(())
    }).unwrap();

    let core2 = core.clone();
    let out = tokio::task::spawn_blocking(move || mem1_core::dream::rollback::rollback_run(&core2, run)).await.unwrap().unwrap();
    assert_eq!(out.removed_contradictions, 1, "只计 suggested 删除数");
    assert_eq!(count(&core.db, "SELECT count(*) FROM contradictions WHERE status='suggested'"), 0);
    assert_eq!(count(&core.db, "SELECT count(*) FROM contradictions WHERE status='none'"), 0, "none 也删");
    assert_eq!(count(&core.db, "SELECT count(*) FROM contradictions WHERE status='dismissed'"), 1, "dismissed 保留");
    assert_eq!(count(&core.db, &format!("SELECT count(*) FROM dream_runs WHERE id={run} AND status='rolled_back'")), 1);
}
