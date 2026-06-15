use mem1_core::app::{AppCore, InitOptions};
use mem1_core::db::Db;
use mem1_core::dream::entity::{self, ExEntity, ExRel};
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
fn migration_v5_creates_entity_tables() {
    let (_d, db) = open();
    assert_eq!(count(&db, "SELECT count(*) FROM entities"), 0);
    assert_eq!(count(&db, "SELECT count(*) FROM doc_entities"), 0);
    assert_eq!(count(&db, "SELECT count(*) FROM entity_relations"), 0);
    // entities.name UNIQUE
    db.write(|c| { c.execute("INSERT INTO entities(name,created_at) VALUES ('Rust',0)", [])?; Ok(()) }).unwrap();
    let dup = db.write(|c| Ok(c.execute("INSERT INTO entities(name,created_at) VALUES ('Rust',0)", [])));
    assert!(dup.is_err() || dup.unwrap().is_err(), "name UNIQUE 应拒绝重复");
    // （doc_entities.status CHECK 不在此单测——裸插会先撞 doc_id/entity_id 的 FK；
    //   CHECK 是标准 SQLite 约束，由 run_entity 测试只插合法 'suggested' 间接覆盖。）
}

fn seed_doc_text(db: &Db, title: &str, text: Option<&str>) -> i64 {
    let (title, text) = (title.to_string(), text.map(str::to_string));
    db.write(move |c| {
        c.execute("INSERT INTO documents(source,title,text,status,uploaded_at,created_at,updated_at)
                   VALUES ('upload',?1,?2,'ready',1000,1000,1000)", rusqlite::params![title, text])?;
        Ok(c.last_insert_rowid())
    }).unwrap()
}

#[test]
fn parse_extracted_handles_plain_fenced_and_bad() {
    // 普通对象
    let p = entity::parse_extracted(r#"{"entities":[{"name":"Rust","type":"概念"}],"relations":[{"src":"Rust","dst":"mem1","relation":"用于"}]}"#).unwrap();
    assert_eq!(p.entities, vec![ExEntity { name: "Rust".into(), entity_type: Some("概念".into()) }]);
    assert_eq!(p.relations, vec![ExRel { src: "Rust".into(), dst: "mem1".into(), relation: "用于".into() }]);
    // ```json 围栏 + 缺 type（default None）
    let f = entity::parse_extracted("```json\n{\"entities\":[{\"name\":\"甲\"}],\"relations\":[]}\n```").unwrap();
    assert_eq!(f.entities, vec![ExEntity { name: "甲".into(), entity_type: None }]);
    assert!(f.relations.is_empty());
    // 坏 JSON → None
    assert!(entity::parse_extracted("不是 JSON").is_none());
    assert!(entity::parse_extracted("").is_none());
    // 前缀散文 + JSON 收尾无干扰 → 仍能解析（find('{') 跳过前缀）
    let pre = entity::parse_extracted(r#"这是结果：{"entities":[],"relations":[]}"#).unwrap();
    assert!(pre.entities.is_empty() && pre.relations.is_empty());
    // JSON 之后还有含 '}' 的散文 → rfind('}') 过取、解析失败 → None（已知约束：要求只输出 JSON）
    assert!(entity::parse_extracted(r#"{"entities":[],"relations":[]} 见此}"#).is_none());
    // relations 键缺失 → #[serde(default)] 给空 Vec（锁住默认值，防误删）
    let no_rel = entity::parse_extracted(r#"{"entities":[{"name":"甲"}]}"#).unwrap();
    assert_eq!(no_rel.entities, vec![ExEntity { name: "甲".into(), entity_type: None }]);
    assert!(no_rel.relations.is_empty());
}

#[test]
fn entity_estimate_counts_gap_and_prices() {
    let (_d, db) = open();
    seed_doc_text(&db, "甲", Some("正文若干"));
    seed_doc_text(&db, "无正文", None); // 跳过
    let mut s = Settings::default();
    s.task_models.tagging = Some(ModelBinding { provider: "p".into(), model: "m".into() });
    s.price_table.insert("m".into(), Price { prompt_per_1m: 1000.0, completion_per_1m: 0.0 });
    let e = entity::entity_estimate(&db, &s).unwrap();
    assert_eq!(e.docs, 1, "仅有正文文档");
    assert!(e.est_tokens > 0);
    assert!(e.est_cost.is_some());
    // 无定价 → None
    let mut s2 = Settings::default();
    s2.task_models.tagging = Some(ModelBinding { provider: "p".into(), model: "未知".into() });
    assert_eq!(entity::entity_estimate(&db, &s2).unwrap().est_cost, None);
}

/// chat 端点恒返回固定 JSON content；Tagging 绑定指向 mock。
async fn entity_env(content: &str) -> (tempfile::TempDir, Arc<AppCore>, wiremock::MockServer) {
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

const SAMPLE: &str = r#"{"entities":[{"name":"Rust","type":"概念"},{"name":"mem1","type":"项目"}],"relations":[{"src":"Rust","dst":"mem1","relation":"用于"},{"src":"X","dst":"mem1","relation":"无效"}]}"#;

#[tokio::test(flavor = "multi_thread")]
async fn run_entity_extracts_and_preserves_user_data() {
    let (_d, core, _s) = entity_env(SAMPLE).await;
    let d1 = seed_doc_text(&core.db, "甲", Some("正文"));
    let d2 = seed_doc_text(&core.db, "乙", Some("正文"));
    // FR-404：种一条用户已确认标签，验证 run 后原样保留（强于"零新增 doc_tags"）
    core.db
        .write(move |c| {
            c.execute("INSERT INTO tags(id,name,created_at) VALUES (1,'用户标签',0)", [])?;
            c.execute(
                "INSERT INTO doc_tags(doc_id,tag_id,origin,status,created_at) VALUES (?1,1,'user','confirmed',0)",
                [d1],
            )?;
            Ok(())
        })
        .unwrap();
    let tags_before = count(&core.db, "SELECT count(*) FROM doc_tags");

    let core2 = core.clone();
    let stats = tokio::task::spawn_blocking(move || mem1_core::dream::entity::run_entity(&core2))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stats.processed, 2);
    // 实体按 name 去重（Rust/mem1 共 2 实体，跨两文档复用）
    assert_eq!(count(&core.db, "SELECT count(*) FROM entities"), 2, "同名去重");
    // 每文档 2 条 doc_entities（Rust+mem1），共 4
    assert_eq!(
        count(&core.db, "SELECT count(*) FROM doc_entities WHERE origin='ai' AND status='suggested'"),
        4
    );
    // 关系：Rust→mem1 有效（UNIQUE(src,dst,relation,origin) 跨文档去重为 1）；X→mem1 因 X 不在本次实体集被丢弃
    assert_eq!(
        count(&core.db, "SELECT count(*) FROM entity_relations WHERE status='suggested'"),
        1,
        "悬空关系丢弃 + 去重"
    );
    assert_eq!(
        count(&core.db, "SELECT count(*) FROM dream_runs WHERE kind='entity' AND status='ok'"),
        1
    );
    // FR-404：不触 doc_tags —— 用户已确认行原样保留（行数不变 + 该行仍在）
    assert_eq!(count(&core.db, "SELECT count(*) FROM doc_tags"), tags_before);
    assert_eq!(
        count(&core.db, "SELECT count(*) FROM doc_tags WHERE origin='user' AND status='confirmed'"),
        1,
        "用户已确认标签必须原样保留"
    );
    let _ = (d1, d2);
}

#[tokio::test(flavor = "multi_thread")]
async fn run_entity_skips_already_processed_gap() {
    let (_d, core, _s) = entity_env(SAMPLE).await;
    let d = seed_doc_text(&core.db, "甲", Some("正文"));
    let core2 = core.clone();
    tokio::task::spawn_blocking(move || mem1_core::dream::entity::run_entity(&core2))
        .await
        .unwrap()
        .unwrap();
    // 该文档已有 suggested 实体 → 第二次 run 视为非缺口，跳过
    let core3 = core.clone();
    let stats2 =
        tokio::task::spawn_blocking(move || mem1_core::dream::entity::run_entity(&core3))
            .await
            .unwrap()
            .unwrap();
    assert_eq!(stats2.processed, 0, "已处理文档不再抽取");
    let _ = d;
}

#[test]
fn enqueue_entity_guards_reentry() {
    let (_d, db) = open();
    assert!(mem1_core::dream::entity::enqueue_entity(&db).unwrap().is_some());
    assert!(mem1_core::dream::entity::enqueue_entity(&db).unwrap().is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn list_and_resolve_entity_and_relation() {
    let (_d, core, _s) = entity_env(SAMPLE).await;
    let d = seed_doc_text(&core.db, "甲", Some("正文"));
    let core2 = core.clone();
    tokio::task::spawn_blocking(move || mem1_core::dream::entity::run_entity(&core2)).await.unwrap().unwrap();

    let ents = mem1_core::dream::entity::list_entity_suggestions(&core.db, 50).unwrap();
    assert_eq!(ents.len(), 1, "一篇文档");
    assert_eq!(ents[0].doc_id, d);
    assert_eq!(ents[0].entities.len(), 2, "Rust + mem1");
    let rels = mem1_core::dream::entity::list_relation_suggestions(&core.db, 50).unwrap();
    assert_eq!(rels.len(), 1);
    assert_eq!((rels[0].src_name.as_str(), rels[0].relation.as_str(), rels[0].dst_name.as_str()), ("Rust", "用于", "mem1"));

    // resolve 实体：确认一个
    let e0 = ents[0].entities[0].entity_id;
    assert!(mem1_core::dream::entity::resolve_entity_suggestion(&core.db, d, e0, true).unwrap());
    assert!(!mem1_core::dream::entity::resolve_entity_suggestion(&core.db, d, e0, true).unwrap(), "再确认幂等 false（已非 suggested）");
    assert_eq!(count(&core.db, &format!("SELECT count(*) FROM doc_entities WHERE doc_id={d} AND entity_id={e0} AND status='confirmed'")), 1);
    // resolve 关系：忽略
    assert!(mem1_core::dream::entity::resolve_relation_suggestion(&core.db, rels[0].id, false).unwrap());
    assert_eq!(count(&core.db, "SELECT count(*) FROM entity_relations WHERE status='rejected'"), 1);
    // list 只剩未决：实体剩 1（mem1），关系剩 0
    assert_eq!(mem1_core::dream::entity::list_entity_suggestions(&core.db, 50).unwrap()[0].entities.len(), 1);
    assert!(mem1_core::dream::entity::list_relation_suggestions(&core.db, 50).unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_doc_cascades_entity_rows() {
    let (_d, core, _s) = entity_env(SAMPLE).await;
    let d = seed_doc_text(&core.db, "甲", Some("正文"));
    let core2 = core.clone();
    tokio::task::spawn_blocking(move || mem1_core::dream::entity::run_entity(&core2)).await.unwrap().unwrap();
    assert!(count(&core.db, "SELECT count(*) FROM doc_entities") > 0);
    core.db.write(move |c| { c.execute("DELETE FROM documents WHERE id=?1", [d])?; Ok(()) }).unwrap();
    assert_eq!(count(&core.db, "SELECT count(*) FROM doc_entities"), 0, "删文档级联清 doc_entities");
    assert_eq!(count(&core.db, "SELECT count(*) FROM entity_relations"), 0, "出处文档删 → 关系级联清");
}
