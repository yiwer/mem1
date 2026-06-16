use mem1_core::app::{AppCore, InitOptions};
use mem1_core::db::Db;
use mem1_core::dream::contradiction::{self, Verdict};
use mem1_core::search::vector::{SqliteVecIndex, VectorIndex};
use mem1_core::secrets::MemorySecretStore;
use mem1_core::settings::{ModelBinding, Price, ProviderConfig, Settings};
use std::sync::Arc;

fn open() -> (tempfile::TempDir, Db) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("k.db")).unwrap();
    (dir, db)
}
fn count(db: &Db, sql: &str) -> i64 {
    let sql = sql.to_string();
    db.read(move |c| Ok(c.query_row(&sql, [], |r| r.get(0))?)).unwrap()
}

#[test]
fn migration_v6_creates_contradictions() {
    let (_d, db) = open();
    assert_eq!(count(&db, "SELECT count(*) FROM contradictions"), 0);
    // 非法插入应被拒（is_err 任一原因均可）。注：documents 空表，此处先撞 doc_a/doc_b 的 FK 即失败（非 CHECK）；
    // status CHECK 由后续 run_contradiction 只插合法 'suggested'/'none' 间接覆盖。
    let bad = db.write(|c| Ok(c.execute(
        "INSERT INTO contradictions(doc_a,doc_b,status,created_at) VALUES (1,2,'bogus',0)", [])));
    assert!(bad.is_err() || bad.unwrap().is_err(), "非法行应被拒");
}

fn seed_doc(db: &Db, title: &str) -> i64 {
    let title = title.to_string();
    db.write(move |c| {
        c.execute("INSERT INTO documents(source,title,text,status,uploaded_at,created_at,updated_at)
                   VALUES ('upload',?1,'正文','ready',1000,1000,1000)", [&title])?;
        Ok(c.last_insert_rowid())
    }).unwrap()
}
/// 给文档造一个 chunk + 指定 4 维向量（镜像 dream_dedup.rs embed_doc）。
fn embed_doc(db: &Db, vi: &SqliteVecIndex, doc: i64, v: Vec<f32>) {
    let chunk: i64 = db.write(move |c| {
        c.execute("INSERT INTO chunks(doc_id,seq,text,fts_tokens,char_start,char_end) VALUES (?1,0,'t','t',0,1)", [doc])?;
        Ok(c.last_insert_rowid())
    }).unwrap();
    vi.upsert_doc(doc, &[(chunk, v)]).unwrap();
}

#[test]
fn parse_verdict_handles_plain_fenced_and_bad() {
    let p = contradiction::parse_verdict(r#"{"contradicts":true,"confidence":0.8,"summary":"甲说X乙说非X"}"#).unwrap();
    assert_eq!(p, Verdict { contradicts: true, confidence: 0.8, summary: "甲说X乙说非X".into() });
    // ```json 围栏 + 缺字段（serde default）
    let f = contradiction::parse_verdict("```json\n{\"contradicts\":false}\n```").unwrap();
    assert_eq!(f, Verdict { contradicts: false, confidence: 0.0, summary: String::new() });
    // 坏 JSON / 空 → None
    assert!(contradiction::parse_verdict("不是 JSON").is_none());
    assert!(contradiction::parse_verdict("").is_none());
}

#[test]
fn candidate_pairs_picks_similar_excludes_judged() {
    let (_d, db) = open();
    let vi = SqliteVecIndex::new(db.clone());
    vi.ensure_ready(4).unwrap();
    let a = seed_doc(&db, "甲");
    let b = seed_doc(&db, "乙");
    let c = seed_doc(&db, "丙");
    embed_doc(&db, &vi, a, vec![1.0, 0.0, 0.0, 0.0]);
    embed_doc(&db, &vi, b, vec![0.99, 0.14, 0.0, 0.0]); // 与甲余弦≈0.99 ≥0.80
    embed_doc(&db, &vi, c, vec![0.0, 0.0, 1.0, 0.0]);   // 不相似
    let pairs = contradiction::candidate_pairs(&db).unwrap();
    assert_eq!(pairs.len(), 1, "仅甲乙同主题: {pairs:?}");
    assert_eq!((pairs[0].0, pairs[0].1), (a, b), "canonical a<b");
    // 标记该对已判 → 不再候选
    db.write(move |c| {
        c.execute("INSERT INTO contradictions(doc_a,doc_b,status,created_at) VALUES (?1,?2,'none',0)",
            rusqlite::params![a, b])?;
        Ok(())
    }).unwrap();
    assert!(contradiction::candidate_pairs(&db).unwrap().is_empty(), "已判对排除");
}

#[test]
fn contradiction_estimate_counts_and_prices() {
    let (_d, db) = open();
    let vi = SqliteVecIndex::new(db.clone());
    vi.ensure_ready(4).unwrap();
    let a = seed_doc(&db, "甲");
    let b = seed_doc(&db, "乙");
    embed_doc(&db, &vi, a, vec![1.0, 0.0, 0.0, 0.0]);
    embed_doc(&db, &vi, b, vec![0.99, 0.14, 0.0, 0.0]);
    let mut s = Settings::default();
    s.task_models.tagging = Some(ModelBinding { provider: "p".into(), model: "m".into() });
    s.price_table.insert("m".into(), Price { prompt_per_1m: 1000.0, completion_per_1m: 0.0 });
    let e = contradiction::contradiction_estimate(&db, &s).unwrap();
    assert_eq!(e.pairs, 1);
    assert!(e.est_tokens > 0);
    assert!(e.est_cost.is_some());
    // 无定价 → None
    let mut s2 = Settings::default();
    s2.task_models.tagging = Some(ModelBinding { provider: "p".into(), model: "未知".into() });
    assert_eq!(contradiction::contradiction_estimate(&db, &s2).unwrap().est_cost, None);
}

#[test]
fn candidate_pairs_sorted_by_similarity_desc() {
    // T3 的「配对上限优先判高价值对」依赖降序——此处锁住排序。
    let (_d, db) = open();
    let vi = SqliteVecIndex::new(db.clone());
    vi.ensure_ready(4).unwrap();
    let a = seed_doc(&db, "甲");
    let b = seed_doc(&db, "乙");
    let e = seed_doc(&db, "丁");
    embed_doc(&db, &vi, a, vec![1.0, 0.0, 0.0, 0.0]);
    embed_doc(&db, &vi, b, vec![0.99, 0.14, 0.0, 0.0]); // 甲乙≈0.99
    embed_doc(&db, &vi, e, vec![0.9, 0.436, 0.0, 0.0]); // 甲丁≈0.9（均 ≥0.80，构成多对）
    let pairs = contradiction::candidate_pairs(&db).unwrap();
    assert!(pairs.len() >= 2, "应有多个候选对: {pairs:?}");
    for w in pairs.windows(2) {
        assert!(w[0].2 >= w[1].2, "按相似度降序: {pairs:?}");
    }
}

/// chat 端点恒返回固定 Verdict JSON；Tagging 绑定指向 mock。（镜像 entity_env）
async fn contra_env(content: &str) -> (tempfile::TempDir, Arc<AppCore>, wiremock::MockServer) {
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
        "usage": { "prompt_tokens": 1, "completion_tokens": 0 }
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
        s.task_models.tagging = Some(ModelBinding { provider: "mock".into(), model: "m".into() });
    }
    core.secrets.set("provider/mock", "k").unwrap();
    (dir, core, server)
}

/// 在 core.db 上种两篇相似文档（构成一个候选对）。
fn seed_similar_pair(core: &Arc<AppCore>) -> (i64, i64) {
    let vi = SqliteVecIndex::new(core.db.clone());
    vi.ensure_ready(4).unwrap();
    let a = seed_doc(&core.db, "甲");
    let b = seed_doc(&core.db, "乙");
    embed_doc(&core.db, &vi, a, vec![1.0, 0.0, 0.0, 0.0]);
    embed_doc(&core.db, &vi, b, vec![0.99, 0.14, 0.0, 0.0]);
    (a, b)
}

#[tokio::test(flavor = "multi_thread")]
async fn run_contradiction_flags_and_preserves_user_data() {
    let (_d, core, _s) =
        contra_env(r#"{"contradicts":true,"confidence":0.9,"summary":"甲乙观点对立"}"#).await;
    let (a, _b) = seed_similar_pair(&core);
    // FR-404：种一条用户已确认标签，验证 run 后原样保留
    core.db
        .write(move |c| {
            c.execute("INSERT INTO tags(id,name,created_at) VALUES (1,'用户标签',0)", [])?;
            c.execute(
                "INSERT INTO doc_tags(doc_id,tag_id,origin,status,created_at) VALUES (?1,1,'user','confirmed',0)",
                [a],
            )?;
            Ok(())
        })
        .unwrap();
    let tags_before = count(&core.db, "SELECT count(*) FROM doc_tags");

    let core2 = core.clone();
    let stats =
        tokio::task::spawn_blocking(move || mem1_core::dream::contradiction::run_contradiction(&core2))
            .await
            .unwrap()
            .unwrap();
    assert_eq!(stats.pairs_judged, 1);
    assert_eq!(stats.found, 1);
    assert_eq!(
        count(&core.db, "SELECT count(*) FROM contradictions WHERE status='suggested'"),
        1
    );
    assert_eq!(
        count(&core.db, "SELECT count(*) FROM dream_runs WHERE kind='contradiction' AND status='ok'"),
        1
    );
    // FR-404：doc_tags 不变、用户行保留
    assert_eq!(count(&core.db, "SELECT count(*) FROM doc_tags"), tags_before);
    assert_eq!(
        count(&core.db, "SELECT count(*) FROM doc_tags WHERE origin='user' AND status='confirmed'"),
        1
    );
    // 已判对二次 run 不重判
    let core3 = core.clone();
    let s2 =
        tokio::task::spawn_blocking(move || mem1_core::dream::contradiction::run_contradiction(&core3))
            .await
            .unwrap()
            .unwrap();
    assert_eq!(s2.pairs_judged, 0, "已判对排除、不重判烧钱");
}

#[tokio::test(flavor = "multi_thread")]
async fn run_contradiction_non_contradiction_stored_as_none() {
    let (_d, core, _s) =
        contra_env(r#"{"contradicts":false,"confidence":0.1,"summary":""}"#).await;
    seed_similar_pair(&core);
    let core2 = core.clone();
    let stats =
        tokio::task::spawn_blocking(move || mem1_core::dream::contradiction::run_contradiction(&core2))
            .await
            .unwrap()
            .unwrap();
    assert_eq!(stats.pairs_judged, 1);
    assert_eq!(stats.found, 0);
    assert_eq!(
        count(&core.db, "SELECT count(*) FROM contradictions WHERE status='none'"),
        1,
        "不矛盾落 none"
    );
    assert_eq!(
        count(&core.db, "SELECT count(*) FROM contradictions WHERE status='suggested'"),
        0
    );
}

#[test]
fn enqueue_contradiction_guards_reentry() {
    let (_d, db) = open();
    assert!(mem1_core::dream::contradiction::enqueue_contradiction(&db).unwrap().is_some());
    assert!(mem1_core::dream::contradiction::enqueue_contradiction(&db).unwrap().is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn list_and_dismiss_contradictions() {
    let (_d, core, _s) = contra_env(r#"{"contradicts":true,"confidence":0.9,"summary":"甲乙对立"}"#).await;
    let (a, b) = seed_similar_pair(&core);
    let core2 = core.clone();
    tokio::task::spawn_blocking(move || mem1_core::dream::contradiction::run_contradiction(&core2)).await.unwrap().unwrap();

    let list = mem1_core::dream::contradiction::list_contradictions(&core.db, 50).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].doc_a, a);
    assert_eq!(list[0].title_a, "甲");
    assert_eq!(list[0].doc_b, b);
    assert_eq!(list[0].title_b, "乙");
    assert_eq!(list[0].summary.as_deref(), Some("甲乙对立"));
    assert!(list[0].confidence.unwrap() >= 0.89); // confidence 为 Option<f64>（列可空）

    let id = list[0].id;
    assert!(mem1_core::dream::contradiction::dismiss_contradiction(&core.db, id).unwrap(), "首次 dismiss 命中");
    assert!(!mem1_core::dream::contradiction::dismiss_contradiction(&core.db, id).unwrap(), "再 dismiss 幂等 false");
    assert!(mem1_core::dream::contradiction::list_contradictions(&core.db, 50).unwrap().is_empty(), "dismissed 不再列出");
}

#[tokio::test(flavor = "multi_thread")]
async fn list_excludes_none_rows() {
    let (_d, core, _s) = contra_env(r#"{"contradicts":false,"confidence":0.1,"summary":""}"#).await;
    seed_similar_pair(&core);
    let core2 = core.clone();
    tokio::task::spawn_blocking(move || mem1_core::dream::contradiction::run_contradiction(&core2)).await.unwrap().unwrap();
    assert!(mem1_core::dream::contradiction::list_contradictions(&core.db, 50).unwrap().is_empty(), "none 永不出现在 list");
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_doc_cascades_contradiction_rows() {
    let (_d, core, _s) = contra_env(r#"{"contradicts":true,"confidence":0.9,"summary":"x"}"#).await;
    let (a, _b) = seed_similar_pair(&core);
    let core2 = core.clone();
    tokio::task::spawn_blocking(move || mem1_core::dream::contradiction::run_contradiction(&core2)).await.unwrap().unwrap();
    assert_eq!(count(&core.db, "SELECT count(*) FROM contradictions"), 1);
    core.db.write(move |c| { c.execute("DELETE FROM documents WHERE id=?1", [a])?; Ok(()) }).unwrap();
    assert_eq!(count(&core.db, "SELECT count(*) FROM contradictions"), 0, "删文档级联清 contradictions");
}
