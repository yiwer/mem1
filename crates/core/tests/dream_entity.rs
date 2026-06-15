use mem1_core::db::Db;
use mem1_core::dream::entity::{self, ExEntity, ExRel};
use mem1_core::settings::{ModelBinding, Price, Settings};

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
