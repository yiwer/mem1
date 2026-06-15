# Auto-dream SP-4b 概念实体与关系抽取 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax.

**Goal:** 逐文档 LLM 抽取概念实体 + 实体间有向关系 → 落 entities/doc_entities/entity_relations 三表（建议→确认/忽略）→ /dream「实体与关系」区评审；FR-404：仅 AI 图层、绝不动用户已确认/拒绝行。

**Architecture:** 新模块 `crates/core/src/dream/entity.rs`（解析+缺口+估费+run_entity+handler/enqueue+list/resolve），镜像 SP-1 run_dream 编排 + tags/doc_tags 双表 + SP-3 rollback 框架；dream job kind=`entity`，复用 `LlmTask::Tagging` 绑定、SP-1 逐文档成本护栏。迁移 v5（三表）。

**Tech Stack:** Rust 2024 / rusqlite / Tauri 2 / React 19 + AntD v6 / wiremock。

参见设计：`docs/superpowers/specs/2026-06-15-auto-dream-sp4-entity-design.md`。**kind=`entity`；usage task='entity'；复用 Tagging 绑定；P1 记忆系统因 v5 顺延 v6。**

---

## 文件结构
| 动作 | 文件 | 职责 |
|---|---|---|
| 新建 | `crates/core/src/db/migrations/v5.sql` | entities/doc_entities/entity_relations |
| 修改 | `crates/core/src/db/migrations.rs` | MIGRATIONS 追加 v5 |
| 修改 | `crates/core/tests/db_open.rs` | user_version 断言 4→5 |
| 修改 | `crates/core/src/dream/mod.rs` | `pub mod entity;` |
| 新建 | `crates/core/src/dream/entity.rs` | 解析/缺口/估费/run_entity/handler/enqueue/list/resolve |
| 修改 | `crates/core/src/dream/rollback.rs` | RollbackOutcome 加 removed_entities/relations + kind='entity' 臂 |
| 修改 | `src-tauri/src/commands_dream.rs` | entity_estimate/run/list/resolve、relation_resolve |
| 修改 | `src-tauri/src/lib.rs` | 注册 entity handler + 命令 |
| 修改 | `ui/src/api/{types,commands}.ts` | 类型 + RollbackOutcome 扩展 + 方法 |
| 修改 | `ui/src/pages/Dream.tsx` | 「实体与关系」区 + 撤销文案 |
| 新建 | `crates/core/tests/dream_entity.rs` | 迁移/解析/缺口/run/估费/护栏/list/resolve/级联/rollback |
| 新建 | `docs/auto-dream-sp4-entity-验收清单.md` | 验收门禁 |

---

## Task 1: 迁移 v5（entities/doc_entities/entity_relations）

**Files:** Create `crates/core/src/db/migrations/v5.sql`; Modify `crates/core/src/db/migrations.rs`、`crates/core/tests/db_open.rs`; Test `crates/core/tests/dream_entity.rs`

- [ ] **Step 1: 写迁移** — 创建 `crates/core/src/db/migrations/v5.sql`：
```sql
-- v5: 概念实体与关系抽取。entities 按 name 去重（同 tags）；doc_entities/entity_relations 带 status 建议→确认。
CREATE TABLE entities (
  id          INTEGER PRIMARY KEY,
  name        TEXT NOT NULL UNIQUE,
  entity_type TEXT,
  created_at  INTEGER NOT NULL
);
CREATE TABLE doc_entities (
  doc_id     INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
  entity_id  INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
  origin     TEXT NOT NULL CHECK (origin IN ('user','ai')),
  status     TEXT NOT NULL CHECK (status IN ('confirmed','suggested','rejected')),
  run_id     INTEGER REFERENCES dream_runs(id),
  created_at INTEGER NOT NULL,
  PRIMARY KEY (doc_id, entity_id, origin)
);
CREATE TABLE entity_relations (
  id            INTEGER PRIMARY KEY,
  src_entity_id INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
  dst_entity_id INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
  relation      TEXT NOT NULL,
  origin        TEXT NOT NULL CHECK (origin IN ('user','ai')),
  status        TEXT NOT NULL CHECK (status IN ('confirmed','suggested','rejected')),
  doc_id        INTEGER REFERENCES documents(id) ON DELETE CASCADE,
  run_id        INTEGER REFERENCES dream_runs(id),
  created_at    INTEGER NOT NULL,
  UNIQUE (src_entity_id, dst_entity_id, relation, origin)
);
```

- [ ] **Step 2: 注册迁移** — `crates/core/src/db/migrations.rs` MIGRATIONS 追加第 5 项 `include_str!("migrations/v5.sql"),`（顺序 v1..v5）。

- [ ] **Step 3: db_open 版本断言 4→5** — `crates/core/tests/db_open.rs`：grep 出断言 `== 4` 的两处（SP-4a 设的），改为 5。

- [ ] **Step 4: 写迁移测试** — 创建 `crates/core/tests/dream_entity.rs`：
```rust
use mem1_core::db::Db;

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
```
（注：`pub mod entity;` 不在本 task 加——Task 2 与 entity.rs 同 commit。）

- [ ] **Step 5: 运行 + 回归 + clippy**
Run: `cargo test --workspace`（0 failed；dream_entity 1 + db_open 改后过；既有套件不受影响——新表）。
Run: `cargo clippy --workspace --all-targets -- -D warnings` → 干净。

- [ ] **Step 6: 提交**
```bash
git add crates/core/src/db/migrations/v5.sql crates/core/src/db/migrations.rs crates/core/tests/db_open.rs crates/core/tests/dream_entity.rs
git commit -m "feat(dream): 迁移 v5 entities/doc_entities/entity_relations（概念实体与关系抽取）" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 2: 解析 + 估费（entity.rs 类型/parse/estimate）

**Files:** Modify `crates/core/src/dream/mod.rs`（加 `pub mod entity;`）; Create `crates/core/src/dream/entity.rs`; Test `crates/core/tests/dream_entity.rs`

- [ ] **Step 1: 挂模块 + 写 entity.rs（解析+估费）** — `crates/core/src/dream/mod.rs` 加 `pub mod entity;`。创建 `crates/core/src/dream/entity.rs`：
```rust
//! Auto-dream SP-4b：逐文档 LLM 抽取概念实体 + 关系 → entities/doc_entities/entity_relations（建议→确认）。
//! 复用 tags 双表模式 + SP-1 run_dream 编排。FR-404：仅 AI 图层，绝不动 origin='user' 或已确认/拒绝行。
use crate::db::Db;
use crate::settings::Settings;
use anyhow::Result;
use serde::{Deserialize, Serialize};

const LLM_INPUT_CHARS: i64 = 3_000;
const PROMPT_OVERHEAD: i64 = 40;

/// LLM 抽取输出（容错解析）。
#[derive(Debug, Deserialize, PartialEq)]
pub struct Extracted {
    #[serde(default)]
    pub entities: Vec<ExEntity>,
    #[serde(default)]
    pub relations: Vec<ExRel>,
}
#[derive(Debug, Deserialize, PartialEq)]
pub struct ExEntity {
    pub name: String,
    #[serde(default, rename = "type")]
    pub entity_type: Option<String>,
}
#[derive(Debug, Deserialize, PartialEq)]
pub struct ExRel {
    pub src: String,
    pub dst: String,
    pub relation: String,
}

/// 剥 ```json 围栏 + 截取首个 {..最后一个} → serde 解析。坏/空 → None。
pub fn parse_extracted(raw: &str) -> Option<Extracted> {
    let s = raw.trim();
    let start = s.find('{')?;
    let end = s.rfind('}')?;
    if end <= start {
        return None;
    }
    serde_json::from_str::<Extracted>(&s[start..=end]).ok()
}

#[derive(Debug, Serialize, PartialEq)]
pub struct EntityEstimate {
    pub docs: i64,
    pub est_tokens: i64,
    pub est_cost: Option<f64>,
}

/// 估费：缺口文档数（有正文且无 confirmed/suggested 实体行）、token 估、费用（按 Tagging 绑定模型定价）。
pub fn entity_estimate(db: &Db, settings: &Settings) -> Result<EntityEstimate> {
    let (docs, est_tokens): (i64, i64) = db.read(|c| {
        Ok(c.query_row(
            "SELECT count(*), COALESCE(SUM(MIN(length(text), ?1) + ?2), 0)
             FROM documents d WHERE d.text IS NOT NULL
             AND NOT EXISTS (SELECT 1 FROM doc_entities de
                             WHERE de.doc_id = d.id AND de.status IN ('confirmed','suggested'))",
            [LLM_INPUT_CHARS, PROMPT_OVERHEAD],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    })?;
    let est_cost = settings
        .task_models
        .tagging
        .as_ref()
        .and_then(|b| settings.price_table.get(&b.model))
        .map(|p| est_tokens as f64 / 1_000_000.0 * p.prompt_per_1m);
    Ok(EntityEstimate { docs, est_tokens, est_cost })
}
```

- [ ] **Step 2: 写失败测试** — 追加到 `crates/core/tests/dream_entity.rs`：
```rust
use mem1_core::dream::entity::{self, Extracted, ExEntity, ExRel};
use mem1_core::settings::{ModelBinding, Price, Settings};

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
```

- [ ] **Step 3: 运行确认通过 + clippy**
Run: `cargo test -p mem1-core --test dream_entity && cargo clippy -p mem1-core --all-targets -- -D warnings`
Expected: PASS（迁移 + parse + estimate）；clippy 干净（parse_extracted/entity_estimate/类型均 pub，无 dead_code）。

- [ ] **Step 4: 提交**
```bash
git add crates/core/src/dream/mod.rs crates/core/src/dream/entity.rs crates/core/tests/dream_entity.rs
git commit -m "feat(dream): 实体抽取 JSON 解析 parse_extracted + 缺口估费 entity_estimate" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 3: run_entity 编排 + handler + 防重入队

**Files:** Modify `crates/core/src/dream/entity.rs`、`src-tauri/src/lib.rs`; Test `crates/core/tests/dream_entity.rs`

- [ ] **Step 1: 写失败测试** — 追加到 `crates/core/tests/dream_entity.rs`（mock LLM 仿 dream_summary 的 summary_env，但绑 Tagging + 返回实体 JSON）：
```rust
use mem1_core::app::{AppCore, InitOptions};
use mem1_core::secrets::MemorySecretStore;
use mem1_core::settings::ProviderConfig;
use std::sync::Arc;

/// chat 端点恒返回固定 JSON content；Tagging 绑定指向 mock。
async fn entity_env(content: &str) -> (tempfile::TempDir, Arc<AppCore>, wiremock::MockServer) {
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let (core, _g) = AppCore::init(dir.path().join("data"),
        InitOptions { enable_logging: false, secrets: Some(secrets) }).unwrap();
    let server = wiremock::MockServer::start().await;
    let body = serde_json::json!({
        "choices": [{ "message": { "content": content } }],
        "usage": { "prompt_tokens": 1, "completion_tokens": 0 }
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

const SAMPLE: &str = r#"{"entities":[{"name":"Rust","type":"概念"},{"name":"mem1","type":"项目"}],"relations":[{"src":"Rust","dst":"mem1","relation":"用于"},{"src":"X","dst":"mem1","relation":"无效"}]}"#;

#[tokio::test(flavor = "multi_thread")]
async fn run_entity_extracts_and_preserves_user_data() {
    let (_d, core, _s) = entity_env(SAMPLE).await;
    let d1 = seed_doc_text(&core.db, "甲", Some("正文"));
    let d2 = seed_doc_text(&core.db, "乙", Some("正文"));
    let tags_before = count(&core.db, "SELECT count(*) FROM doc_tags");

    let core2 = core.clone();
    let stats = tokio::task::spawn_blocking(move || mem1_core::dream::entity::run_entity(&core2))
        .await.unwrap().unwrap();
    assert_eq!(stats.processed, 2);
    // 实体按 name 去重（Rust/mem1 共 2 实体，跨两文档复用）
    assert_eq!(count(&core.db, "SELECT count(*) FROM entities"), 2, "同名去重");
    // 每文档 2 条 doc_entities（Rust+mem1），共 4
    assert_eq!(count(&core.db, "SELECT count(*) FROM doc_entities WHERE origin='ai' AND status='suggested'"), 4);
    // 关系：Rust→mem1 有效（每文档 1 条，UNIQUE(src,dst,relation,origin) 跨文档去重为 1）；X→mem1 因 X 不在本次实体集被丢弃
    assert_eq!(count(&core.db, "SELECT count(*) FROM entity_relations WHERE status='suggested'"), 1, "悬空关系丢弃 + 去重");
    assert_eq!(count(&core.db, "SELECT count(*) FROM dream_runs WHERE kind='entity' AND status='ok'"), 1);
    // FR-404：不触 doc_tags
    assert_eq!(count(&core.db, "SELECT count(*) FROM doc_tags"), tags_before);
    let _ = (d1, d2);
}

#[tokio::test(flavor = "multi_thread")]
async fn run_entity_skips_already_processed_gap() {
    let (_d, core, _s) = entity_env(SAMPLE).await;
    let d = seed_doc_text(&core.db, "甲", Some("正文"));
    let core2 = core.clone();
    tokio::task::spawn_blocking(move || mem1_core::dream::entity::run_entity(&core2)).await.unwrap().unwrap();
    // 该文档已有 suggested 实体 → 第二次 run 视为非缺口，跳过
    let core3 = core.clone();
    let stats2 = tokio::task::spawn_blocking(move || mem1_core::dream::entity::run_entity(&core3)).await.unwrap().unwrap();
    assert_eq!(stats2.processed, 0, "已处理文档不再抽取");
    let _ = d;
}

#[test]
fn enqueue_entity_guards_reentry() {
    let (_d, db) = open();
    assert!(mem1_core::dream::entity::enqueue_entity(&db).unwrap().is_some());
    assert!(mem1_core::dream::entity::enqueue_entity(&db).unwrap().is_none());
}
```

- [ ] **Step 2: 运行确认失败**
Run: `cargo test -p mem1-core --test dream_entity run_entity`
Expected: FAIL（run_entity/EntityStats/enqueue_entity 未定义）

- [ ] **Step 3: 实现** — 追加到 `crates/core/src/dream/entity.rs`（顶部 imports 补 `use crate::app::AppCore; use crate::jobs::runner::{Handler, JobCtx}; use crate::jobs::Job; use crate::llm::{router, ChatMessage, LlmTask}; use std::collections::HashMap; use std::sync::Arc;`）：
```rust
#[derive(Debug, Default, PartialEq)]
pub struct EntityStats {
    pub processed: usize,
    pub entities: usize,   // 新增 doc_entities 行数
    pub relations: usize,  // 新增 entity_relations 行数
    pub docs_with: usize,
    pub aborted_at_cap: bool,
}

/// 缺口文档：有正文且无 confirmed/suggested 实体行（rejected-only 仍纳入），按 id。
fn eligible_doc_ids(db: &Db) -> Result<Vec<i64>> {
    db.read(|c| {
        let mut s = c.prepare(
            "SELECT id FROM documents d WHERE d.text IS NOT NULL
             AND NOT EXISTS (SELECT 1 FROM doc_entities de
                             WHERE de.doc_id = d.id AND de.status IN ('confirmed','suggested'))
             ORDER BY id",
        )?;
        Ok(s.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<i64>>>()?)
    })
}

/// 抽取单文档并落库（一写事务）。返回 (新增实体提及数, 新增关系数)。
fn extract_doc(
    core: &AppCore,
    resolved: &router::Resolved,
    run_id: i64,
    doc_id: i64,
    text: &str,
) -> Result<(usize, usize)> {
    let prompt = format!(
        "从以下内容提取概念实体（每个含 name 与 type，type 如 人物/组织/概念/项目）及实体间有向关系，\
输出 JSON：{{\"entities\":[{{\"name\":\"..\",\"type\":\"..\"}}],\"relations\":[{{\"src\":\"..\",\"dst\":\"..\",\"relation\":\"..\"}}]}}，\
relation 用简短中文动词短语，src/dst 必须是 entities 里的 name。只输出 JSON，不要解释或代码块标记。\n\n内容：\n{}",
        crate::ingest::pipeline::head_chars(text, 3000)
    );
    let raw = match core.llm.chat_once(
        resolved, "entity",
        &[ChatMessage { role: "user".into(), content: prompt }],
        Some(4096),
    ) {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!(doc_id, "实体抽取 LLM 失败（跳过）: {e:#}");
            return Ok((0, 0));
        }
    };
    let Some(ex) = parse_extracted(&raw) else {
        tracing::warn!(doc_id, "实体抽取解析失败（跳过）");
        return Ok((0, 0));
    };
    let now = crate::jobs::now_ms();
    core.db.write(move |c| {
        let tx = c.transaction()?;
        // 实体：trim 非空 → INSERT OR IGNORE entities → SELECT id（IGNORE 后 last_insert_rowid 不可靠）。
        let mut name_to_id: HashMap<String, i64> = HashMap::new();
        let mut ents = 0usize;
        for e in &ex.entities {
            let name = e.name.trim();
            if name.is_empty() { continue; }
            tx.execute(
                "INSERT OR IGNORE INTO entities(name, entity_type, created_at) VALUES (?1, ?2, ?3)",
                rusqlite::params![name, e.entity_type.as_deref(), now],
            )?;
            let eid: i64 = tx.query_row("SELECT id FROM entities WHERE name=?1", [name], |r| r.get(0))?;
            name_to_id.insert(name.to_string(), eid);
            ents += tx.execute(
                "INSERT OR IGNORE INTO doc_entities(doc_id, entity_id, origin, status, run_id, created_at)
                 VALUES (?1, ?2, 'ai', 'suggested', ?3, ?4)",
                rusqlite::params![doc_id, eid, run_id, now],
            )?;
        }
        // 关系：两端必须在本次实体集内（否则丢弃悬空关系）。
        let mut rels = 0usize;
        for r in &ex.relations {
            let (src, dst, rel) = (r.src.trim(), r.dst.trim(), r.relation.trim());
            if rel.is_empty() { continue; }
            let (Some(&sid), Some(&did)) = (name_to_id.get(src), name_to_id.get(dst)) else { continue };
            rels += tx.execute(
                "INSERT OR IGNORE INTO entity_relations(src_entity_id, dst_entity_id, relation, origin, status, doc_id, run_id, created_at)
                 VALUES (?1, ?2, ?3, 'ai', 'suggested', ?4, ?5, ?6)",
                rusqlite::params![sid, did, rel, doc_id, run_id, now],
            )?;
        }
        tx.commit()?;
        Ok((ents, rels))
    })
}

/// 一次实体抽取 run：缺口文档逐篇 LLM 抽取实体+关系，成本护栏边界兜底，记 dream_runs(kind='entity')。
pub fn run_entity(core: &AppCore) -> Result<EntityStats> {
    let run_start = crate::jobs::now_ms();
    let run_id = core.db.write(move |c| {
        c.execute("INSERT INTO dream_runs(started_at, status, kind) VALUES (?1, 'running', 'entity')", [run_start])?;
        Ok(c.last_insert_rowid())
    })?;

    let resolved = {
        let s = core.settings.lock().unwrap();
        router::resolve(&s, core.secrets.as_ref(), LlmTask::Tagging)
    };
    let resolved = match resolved {
        Ok(r) => r,
        Err(e) => {
            let j = serde_json::json!({ "error": format!("{e:#}") }).to_string();
            crate::dream::finalize(&core.db, run_id, "failed", j, 0.0)?;
            return Ok(EntityStats::default());
        }
    };
    let cap = core.settings.lock().unwrap().dream_cost_cap;
    let price = core.settings.lock().unwrap().price_table.get(&resolved.model).cloned();

    let ids = eligible_doc_ids(&core.db)?;
    let mut stats = EntityStats::default();
    for id in ids {
        let text: Option<String> = core.db.read(move |c| {
            use rusqlite::OptionalExtension;
            Ok(c.query_row("SELECT text FROM documents WHERE id=?1", [id], |r| r.get(0)).optional()?)
        })?;
        let Some(text) = text else { continue };
        stats.processed += 1;
        match extract_doc(core, &resolved, run_id, id, &text) {
            Ok((e, r)) => {
                stats.entities += e;
                stats.relations += r;
                if e > 0 || r > 0 { stats.docs_with += 1; }
            }
            Err(e) => tracing::warn!(doc_id = id, "实体抽取落库失败（跳过）: {e:#}"),
        }
        if crate::dream::run_cost(&core.db, run_start, "entity", &price)? > cap {
            stats.aborted_at_cap = true;
            break;
        }
    }

    let cost = crate::dream::run_cost(&core.db, run_start, "entity", &price)?;
    let stats_json = serde_json::json!({
        "processed": stats.processed, "entities": stats.entities, "relations": stats.relations,
        "docs_with": stats.docs_with, "aborted_at_cap": stats.aborted_at_cap,
    }).to_string();
    let status = if stats.aborted_at_cap { "partial" } else { "ok" };
    crate::dream::finalize(&core.db, run_id, status, stats_json, cost)?;
    Ok(stats)
}

/// entity job handler（kind = "entity"）：需完整 core 跑 LLM。
pub fn entity_handler(core: Arc<AppCore>) -> Handler {
    Arc::new(move |_ctx: &JobCtx, _job: &Job| {
        run_entity(&core)?;
        Ok(())
    })
}

/// 防重入队（kind='entity'）。返回 job id；已有活跃时 None。
pub fn enqueue_entity(db: &Db) -> Result<Option<i64>> {
    let active: i64 = db.read(|c| {
        Ok(c.query_row(
            "SELECT count(*) FROM jobs WHERE kind='entity' AND status IN ('queued','running')",
            [], |r| r.get(0),
        )?)
    })?;
    if active > 0 {
        return Ok(None);
    }
    Ok(Some(crate::jobs::enqueue(db, "entity", &serde_json::json!({}))?))
}
```

- [ ] **Step 4: 注册 handler** — `src-tauri/src/lib.rs` `.setup` 内，`jobs.register("dedup", ...)` 之后加：
```rust
                jobs.register("entity", mem1_core::dream::entity::entity_handler(core.clone()));
```

- [ ] **Step 5: 运行确认通过 + clippy**
Run: `cargo test -p mem1-core --test dream_entity && cargo check -p mem1 && cargo clippy -p mem1-core --all-targets -- -D warnings`
Expected: PASS（含 run_entity 测试）；mem1 编译；clippy 干净。

- [ ] **Step 6: 提交**
```bash
git add crates/core/src/dream/entity.rs src-tauri/src/lib.rs crates/core/tests/dream_entity.rs
git commit -m "feat(dream): run_entity 逐文档抽取实体+关系（建议落库，护栏，FR-404）+ handler + 防重入队 + 注册" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 4: 评审 list/resolve（实体 + 关系）

**Files:** Modify `crates/core/src/dream/entity.rs`; Test `crates/core/tests/dream_entity.rs`

- [ ] **Step 1: 写失败测试** — 追加到 `crates/core/tests/dream_entity.rs`：
```rust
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

    // resolve 实体：确认一个、拒绝一个
    let e0 = ents[0].entities[0].entity_id;
    assert!(mem1_core::dream::entity::resolve_entity_suggestion(&core.db, d, e0, true).unwrap());
    assert!(!mem1_core::dream::entity::resolve_entity_suggestion(&core.db, d, e0, true).unwrap(), "再确认幂等 false（已非 suggested）");
    assert_eq!(count(&core.db, &format!("SELECT count(*) FROM doc_entities WHERE doc_id={d} AND entity_id={e0} AND status='confirmed'")), 1);
    // resolve 关系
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
```

- [ ] **Step 2: 运行确认失败**
Run: `cargo test -p mem1-core --test dream_entity list_and_resolve`
Expected: FAIL（未定义）

- [ ] **Step 3: 实现** — 追加到 `crates/core/src/dream/entity.rs`：
```rust
#[derive(Debug, Serialize)]
pub struct EntitySug {
    pub entity_id: i64,
    pub name: String,
    pub entity_type: Option<String>,
}
#[derive(Debug, Serialize)]
pub struct DocEntitySuggestion {
    pub doc_id: i64,
    pub title: String,
    pub entities: Vec<EntitySug>,
}
#[derive(Debug, Serialize)]
pub struct RelationSuggestion {
    pub id: i64,
    pub src_name: String,
    pub dst_name: String,
    pub relation: String,
}

/// 待确认实体，按文档分组（doc_entities status='suggested'）。
pub fn list_entity_suggestions(db: &Db, limit: u32) -> Result<Vec<DocEntitySuggestion>> {
    let limit = limit.min(500);
    db.read(move |c| {
        let mut s = c.prepare(
            "SELECT d.id, d.title, e.id, e.name, e.entity_type
             FROM doc_entities de
             JOIN documents d ON d.id = de.doc_id
             JOIN entities e ON e.id = de.entity_id
             WHERE de.origin='ai' AND de.status='suggested'
             ORDER BY d.id, e.name LIMIT ?1",
        )?;
        let rows = s.query_map([limit], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?, r.get::<_, Option<String>>(4)?))
        })?.collect::<rusqlite::Result<Vec<_>>>()?;
        // 按 doc 分组（行已按 d.id 排序）
        let mut out: Vec<DocEntitySuggestion> = Vec::new();
        for (doc_id, title, eid, name, etype) in rows {
            if out.last().map(|g| g.doc_id) != Some(doc_id) {
                out.push(DocEntitySuggestion { doc_id, title, entities: Vec::new() });
            }
            out.last_mut().unwrap().entities.push(EntitySug { entity_id: eid, name, entity_type: etype });
        }
        Ok(out)
    })
}

/// 待确认关系（status='suggested'），关联两端实体名。
pub fn list_relation_suggestions(db: &Db, limit: u32) -> Result<Vec<RelationSuggestion>> {
    let limit = limit.min(500);
    db.read(move |c| {
        let mut s = c.prepare(
            "SELECT r.id, se.name, de.name, r.relation
             FROM entity_relations r
             JOIN entities se ON se.id = r.src_entity_id
             JOIN entities de ON de.id = r.dst_entity_id
             WHERE r.origin='ai' AND r.status='suggested'
             ORDER BY r.id LIMIT ?1",
        )?;
        let rows = s.query_map([limit], |r| {
            Ok(RelationSuggestion { id: r.get(0)?, src_name: r.get(1)?, dst_name: r.get(2)?, relation: r.get(3)? })
        })?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    })
}

/// 裁决实体提及建议（仅 ai/suggested → confirmed/rejected）。返回是否命中。
pub fn resolve_entity_suggestion(db: &Db, doc_id: i64, entity_id: i64, accept: bool) -> Result<bool> {
    db.write(move |c| {
        let n = c.execute(
            "UPDATE doc_entities SET status=?3 WHERE doc_id=?1 AND entity_id=?2 AND origin='ai' AND status='suggested'",
            rusqlite::params![doc_id, entity_id, if accept { "confirmed" } else { "rejected" }],
        )?;
        Ok(n > 0)
    })
}

/// 裁决关系建议（仅 ai/suggested → confirmed/rejected）。返回是否命中。
pub fn resolve_relation_suggestion(db: &Db, rel_id: i64, accept: bool) -> Result<bool> {
    db.write(move |c| {
        let n = c.execute(
            "UPDATE entity_relations SET status=?2 WHERE id=?1 AND origin='ai' AND status='suggested'",
            rusqlite::params![rel_id, if accept { "confirmed" } else { "rejected" }],
        )?;
        Ok(n > 0)
    })
}
```

- [ ] **Step 4: 运行确认通过 + clippy**
Run: `cargo test -p mem1-core --test dream_entity && cargo clippy -p mem1-core --all-targets -- -D warnings`
Expected: PASS；clippy 干净

- [ ] **Step 5: 提交**
```bash
git add crates/core/src/dream/entity.rs crates/core/tests/dream_entity.rs
git commit -m "feat(dream): 实体/关系评审 list + resolve（仅 ai/suggested，幂等）+ 删除级联测试" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 5: Tauri 命令 + 注册

**Files:** Modify `src-tauri/src/commands_dream.rs`、`src-tauri/src/lib.rs`

- [ ] **Step 1: 命令** — `src-tauri/src/commands_dream.rs`：import 补 `use mem1_core::dream::entity::{self, DocEntitySuggestion, EntityEstimate, RelationSuggestion};`；追加：
```rust
/// 实体抽取估费。
#[tauri::command]
pub async fn entity_estimate(state: State<'_, AppState>) -> CmdResult<EntityEstimate> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let s = core.settings.lock().unwrap().clone();
        entity::entity_estimate(&core.db, &s)
    }).await.map_err(err)?.map_err(err)
}

/// 入队实体抽取 run（已有活跃 → None）。
#[tauri::command]
pub async fn entity_run(state: State<'_, AppState>) -> CmdResult<Option<i64>> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || entity::enqueue_entity(&core.db))
        .await.map_err(err)?.map_err(err)
}

/// 待确认实体（按文档分组）。
#[tauri::command]
pub async fn entity_list(state: State<'_, AppState>, limit: u32) -> CmdResult<Vec<DocEntitySuggestion>> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || entity::list_entity_suggestions(&core.db, limit))
        .await.map_err(err)?.map_err(err)
}

/// 待确认关系。
#[tauri::command]
pub async fn relation_list(state: State<'_, AppState>, limit: u32) -> CmdResult<Vec<RelationSuggestion>> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || entity::list_relation_suggestions(&core.db, limit))
        .await.map_err(err)?.map_err(err)
}

/// 裁决实体建议。
#[tauri::command]
pub async fn entity_resolve(state: State<'_, AppState>, doc_id: i64, entity_id: i64, accept: bool) -> CmdResult<bool> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || entity::resolve_entity_suggestion(&core.db, doc_id, entity_id, accept))
        .await.map_err(err)?.map_err(err)
}

/// 裁决关系建议。
#[tauri::command]
pub async fn relation_resolve(state: State<'_, AppState>, rel_id: i64, accept: bool) -> CmdResult<bool> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || entity::resolve_relation_suggestion(&core.db, rel_id, accept))
        .await.map_err(err)?.map_err(err)
}
```

- [ ] **Step 2: 注册** — `src-tauri/src/lib.rs` generate_handler 加：
```rust
            commands_dream::entity_estimate,
            commands_dream::entity_run,
            commands_dream::entity_list,
            commands_dream::relation_list,
            commands_dream::entity_resolve,
            commands_dream::relation_resolve,
```

- [ ] **Step 3: 编译 + clippy + 提交**
Run: `cargo check -p mem1 && cargo clippy -p mem1 --all-targets -- -D warnings`
```bash
git add src-tauri/src/commands_dream.rs src-tauri/src/lib.rs
git commit -m "feat(dream): Tauri 命令 entity_estimate/run/list + relation_list + entity_resolve/relation_resolve + 注册" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```
（勿 git add src-tauri/Cargo.toml。）

---

## Task 6: rollback 扩展（kind='entity'）

**Files:** Modify `crates/core/src/dream/rollback.rs`; Test `crates/core/tests/dream_rollback.rs`

- [ ] **Step 1: RollbackOutcome 加字段 + entity 臂** — `crates/core/src/dream/rollback.rs`：
  - `RollbackOutcome` struct 加（在 removed_dedup 后）：
    ```rust
        pub removed_entities: usize,
        pub removed_relations: usize,
    ```
  - 在 `match row.kind.as_str()` 的 `"dedup" => {...}` 之后、`_ => {}` 之前加：
    ```rust
        "entity" => {
            // 删此 run 仍 'suggested' 的实体提及与关系；confirmed/rejected 保留。
            out.removed_entities = core.db.write(move |c| {
                Ok(c.execute(
                    "DELETE FROM doc_entities WHERE run_id=?1 AND status='suggested'",
                    [run_id],
                )?)
            })?;
            out.removed_relations = core.db.write(move |c| {
                Ok(c.execute(
                    "DELETE FROM entity_relations WHERE run_id=?1 AND status='suggested'",
                    [run_id],
                )?)
            })?;
        }
    ```
    （falls through 到末尾 `UPDATE ... status='rolled_back'`，同 tagging/dedup。）

- [ ] **Step 2: 写测试** — 追加到 `crates/core/tests/dream_rollback.rs`（已有 helpers count/seed_at/tag_env/seed_run_full）：
```rust
#[tokio::test(flavor = "multi_thread")]
async fn rollback_entity_removes_suggested_keeps_confirmed() {
    let (_d, core, _s) = tag_env(r#"["x"]"#).await;
    let d = seed_at(&core.db, "甲", Some("正文"), 1000); // 真实 doc_id：doc_entities/entity_relations.doc_id 有 FK
    let run = seed_run_full(&core.db, "entity", 100, 200, None);
    core.db.write(move |c| {
        // entities 表无 FK，可用显式 id；doc_entities/entity_relations 引真实 doc d + entities 1/2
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
```
（`seed_at`/`seed_run_full`/`count`/`tag_env` 为 `dream_rollback.rs` 既有 helpers——套用其真实签名；若 `seed_run_full` 形参不同，按既有定义调整实参。）

- [ ] **Step 3: 运行确认通过 + SP-3/SP-4a 回归 + clippy**
Run: `cargo test -p mem1-core --test dream_rollback && cargo clippy -p mem1-core --all-targets -- -D warnings`
Expected: PASS（新 entity 回滚 + SP-3/SP-4a 既有回滚/取消/dedup 全过——`RollbackOutcome::default()` 现含 removed_entities/relations:0，幂等测试仍成立）；clippy 干净。

- [ ] **Step 4: 提交**
```bash
git add crates/core/src/dream/rollback.rs crates/core/tests/dream_rollback.rs
git commit -m "feat(dream): rollback 支持 kind='entity'（删 suggested 实体/关系，留 confirmed）+ RollbackOutcome.removed_entities/relations" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 7: 前端（实体与关系区 + 撤销文案）

**Files:** Modify `ui/src/api/types.ts`、`ui/src/api/commands.ts`、`ui/src/pages/Dream.tsx`

READ first: `ui/src/api/types.ts`（RollbackOutcome 现有 removed_tags/doc/dedup）、`ui/src/api/commands.ts`、`ui/src/pages/Dream.tsx`（整理/周期回顾/重复内容区 + 撤销文案 + qc/message/modal/nav）。

- [ ] **Step 1: 类型** — `ui/src/api/types.ts`：
  - `RollbackOutcome` interface 加：`removed_entities: number; removed_relations: number;`
  - 末尾加：
    ```ts
    export interface EntityEstimate { docs: number; est_tokens: number; est_cost: number | null }
    export interface EntitySug { entity_id: number; name: string; entity_type: string | null }
    export interface DocEntitySuggestion { doc_id: number; title: string; entities: EntitySug[] }
    export interface RelationSuggestion { id: number; src_name: string; dst_name: string; relation: string }
    ```

- [ ] **Step 2: API** — `ui/src/api/commands.ts`：import 补 `DocEntitySuggestion, EntityEstimate, RelationSuggestion`；`api` 加：
```ts
  entityEstimate: () => invoke<EntityEstimate>("entity_estimate"),
  entityRun: () => invoke<number | null>("entity_run"),
  entityList: (limit: number) => invoke<DocEntitySuggestion[]>("entity_list", { limit }),
  relationList: (limit: number) => invoke<RelationSuggestion[]>("relation_list", { limit }),
  entityResolve: (docId: number, entityId: number, accept: boolean) =>
    invoke<boolean>("entity_resolve", { docId, entityId, accept }),
  relationResolve: (relId: number, accept: boolean) =>
    invoke<boolean>("relation_resolve", { relId, accept }),
```

- [ ] **Step 3: /dream「实体与关系」区 + 撤销文案** — `ui/src/pages/Dream.tsx`：
  - import 补 `DocEntitySuggestion, EntityEstimate, RelationSuggestion`。
  - 加 query：`const ents = useQuery({ queryKey: ["dream","entities"], queryFn: () => api.entityList(50), enabled: IN_TAURI });` + `const rels = useQuery({ queryKey: ["dream","relations"], queryFn: () => api.relationList(50), enabled: IN_TAURI });`
  - 撤销成功文案：在 SP-3/SP-4a 的 `dreamRollback` onOk 成功 message 末尾追加 entity/relation 段，例如：`${o.removed_entities ? ` + ${o.removed_entities} 实体` : ""}${o.removed_relations ? ` + ${o.removed_relations} 关系` : ""}`（保留既有 removed_tags/doc/dedup）。
  - 加「实体与关系」Card（match 既有 Card 风格）：
    - `extra`：`<Button onClick={onExtract} loading={extracting}>抽取实体</Button>`。`onExtract`：`api.entityEstimate()`（try/catch/finally setExtracting）→ `e.docs===0` 则 `message.info("没有待抽取的新文档")` return → `modal.confirm`（content：`将为 ${e.docs} 篇文档抽取实体与关系，预计 ~${e.est_tokens} tokens，${e.est_cost==null?"费用未知（模型无定价）":`~¥${e.est_cost.toFixed(4)}`}。`，onOk → `api.entityRun()` → toast(null→「已有抽取任务进行中」)）。
    - 说明：`找文档里的概念实体与关系（仅建议，确认后生效）`。
    - 实体列表（按文档分组）：`ents.data` 每组——文档标题 `Button type="link"` 跳 `/doc/:doc_id`，其下每实体 `<Tag>{name}{type?` · ${type}`:""}</Tag>` + 「确认」「忽略」小按钮 → `api.entityResolve(doc_id, entity_id, true/false)` → `qc.invalidateQueries(["dream"])`。
    - 关系列表：`rels.data` 每项 `{src_name} —{relation}→ {dst_name}` + 「确认」「忽略」→ `api.relationResolve(id, true/false)` → 失效。
    - 空各显 `<Empty>`。AntApp.useApp message/modal、Space orientation、无 any、`p: DocEntitySuggestion`/`r: RelationSuggestion` 显式类型。
  - query key 以 `["dream"]` 打头 → jobs:changed 自动刷新。

- [ ] **Step 4: 构建 + lint + 提交**
Run: `cd ui ; npm run build ; npm run lint`
Expected: 通过；eslint 干净；无 any/direction。
```bash
git add ui/src/api/types.ts ui/src/api/commands.ts ui/src/pages/Dream.tsx
git commit -m "feat(dream): 前端「实体与关系」区（抽取+按文档实体确认+关系三元组确认）+ 撤销文案带 removed_entities/relations" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 8: 验收门禁 + 清单

**Files:** Create `docs/auto-dream-sp4-entity-验收清单.md`

- [ ] **Step 1: 全量测试** — Run: `cargo test --workspace`（求和 `test result:` 行；doctests 0）。要求 FAILED=0。
交叉核对：`cargo test --workspace 2>&1 | grep -E "test result:" | awk '{p+=$4;f+=$6;i+=$8} END{print "PASSED="p" FAILED="f" IGNORED="i}'`

- [ ] **Step 2: clippy** — Run: `cargo clippy --workspace --all-targets -- -D warnings` → 零警告

- [ ] **Step 3: 前端** — Run: `cd ui ; npm run build ; npm run lint` → 通过 / 干净

- [ ] **Step 4: 写清单** — 创建 `docs/auto-dream-sp4-entity-验收清单.md`（FILL 实测）：
```markdown
# Auto-dream SP-4b 概念实体与关系抽取 验收清单

## 自动化（本次结果）
| 验项 | 命令 | 结论 |
|---|---|---|
| 全量测试 | `cargo test --workspace` | <FILL: ✅ N passed, 0 failed, K ignored> |
| clippy | `cargo clippy --workspace --all-targets -- -D warnings` | <FILL: ✅ 零警告> |
| 前端构建 | `cd ui && npm run build` | <FILL: ✅ 通过> |
| eslint | `cd ui && npm run lint` | <FILL: ✅ 零错误> |

## 核心测试覆盖
- [x] 迁移 v5：entities/doc_entities/entity_relations 表 + UNIQUE/CHECK
- [x] parse_extracted：普通/```json 围栏/缺 type/坏 JSON
- [x] entity_estimate：缺口计数 + 定价/无定价
- [x] run_entity：产 suggested 实体+关系、entities 同名去重、悬空关系丢弃、kind='entity' ok、**FR-404 零触 doc_tags**、缺口跳过已处理
- [x] 成本护栏：低 cap → partial 边界中止
- [x] list（按文档分组/关系三元组，仅 suggested）+ resolve（仅 ai/suggested 翻 confirmed/rejected，幂等）
- [x] 删文档 ON DELETE CASCADE 清 doc_entities/entity_relations
- [x] rollback kind='entity' 删 suggested 留 confirmed（+SP-3/SP-4a 回滚回归）
- [x] enqueue_entity 防重入队

## 人工冒烟（dev 运行，需配置 Tagging provider）
- [ ] /dream「抽取实体」→ 估费弹窗 → 任务中心见 entity 任务 → 完成后「实体与关系」区出现实体（按文档）+ 关系
- [ ] 实体「确认」/「忽略」→ 状态翻转、列表更新；点文档标题跳详情页
- [ ] 关系「确认」/「忽略」→ 同上
- [ ] 删除一篇文档 → 其实体提及/出处关系消失
- [ ] /dream 历史「撤销」一条 entity run → 其 suggested 实体/关系消失（已确认的保留）
- [ ] 抽取 + 确认前后，文档与其标签（doc_tags）不变（FR-404）

记录人：____  日期：2026-06-15  结论：通过 / 不通过
```

- [ ] **Step 5: 提交**
```bash
git add docs/auto-dream-sp4-entity-验收清单.md
git commit -m "docs(dream): Auto-dream SP-4b 概念实体与关系抽取 验收清单" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## 备注：执行后收尾
全部完成且门禁通过 → `superpowers:finishing-a-development-branch`（按既往合并回 master）。后续 SP-4c 矛盾检测、知识图谱可视化实体节点。

## 执行注意
- 每个 commit 后 `cargo build -p mem1-core` 通过；`pub mod entity;` 在 Task 2 与 entity.rs 同 commit。`eligible_doc_ids` 在 Task 3（有 run_entity 调用者）才加，避免 Task 2 未用私有项告警。
- db_open 版本断言 4→5（Task 1）。
- Task 6 改 SP-3 已并入的 rollback.rs + RollbackOutcome：必跑 dream_rollback 全回归；前端 RollbackOutcome 消费处（Dream.tsx 撤销文案）在 Task 7 同步。
- 提交路径限定；勿提交 src-tauri/Cargo.toml CRLF churn；AntD v6。
