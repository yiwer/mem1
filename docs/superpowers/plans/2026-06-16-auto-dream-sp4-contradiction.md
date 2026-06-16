# Auto-dream SP-4c 新旧观点矛盾检测 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax.

**Goal:** 向量预筛同主题文档对 → 逐对 LLM 判定矛盾（含冲突点摘要）→ 落 contradictions 表（每对一生只判一次省钱）→ /dream「矛盾」区列疑似矛盾对（建议→忽略）。

**Architecture:** 新模块 `crates/core/src/dream/contradiction.rs`：SP-4a dedup 的质心预筛骨架 + SP-4b entity 的逐项 LLM 编排（成本护栏 + 单事务落库）。dream job kind=`contradiction`，复用 `LlmTask::Tagging` 绑定。迁移 v6（contradictions 表）。

**Tech Stack:** Rust 2024 / rusqlite / sqlite-vec / Tauri 2 / React 19 + AntD v6 / wiremock。

参见设计：`docs/superpowers/specs/2026-06-16-auto-dream-sp4-contradiction-design.md`。**kind=`contradiction`；usage task='contradiction'；复用 Tagging 绑定；P1 记忆系统顺延 v7。关键省钱约束：判过的对落库记账，candidate_pairs 排除已判对，每对一生只判一次。红线：chat_once 必须在 db.write 之外（单写 actor 死锁）。**

---

## 文件结构
| 动作 | 文件 | 职责 |
|---|---|---|
| 新建 | `crates/core/src/db/migrations/v6.sql` | contradictions 表 |
| 修改 | `crates/core/src/db/migrations.rs` | MIGRATIONS 追加 v6 |
| 修改 | `crates/core/tests/db_open.rs` | user_version 断言 5→6 |
| 修改 | `crates/core/src/dream/mod.rs` | `pub mod contradiction;` |
| 新建 | `crates/core/src/dream/contradiction.rs` | 预筛/解析/估费/run/handler/enqueue/list/dismiss |
| 修改 | `crates/core/src/dream/rollback.rs` | RollbackOutcome 加 removed_contradictions + kind='contradiction' 臂 |
| 修改 | `src-tauri/src/commands_dream.rs` | contradiction_estimate/run/list/dismiss |
| 修改 | `src-tauri/src/lib.rs` | 注册 contradiction handler + 命令 |
| 修改 | `ui/src/api/{types,commands}.ts` | 类型 + RollbackOutcome 扩展 + 方法 |
| 修改 | `ui/src/pages/Dream.tsx` | 「矛盾」区 + 撤销文案 |
| 新建 | `crates/core/tests/dream_contradiction.rs` | 迁移/预筛/解析/run/估费/护栏/list/dismiss/级联/rollback |
| 新建 | `docs/auto-dream-sp4-contradiction-验收清单.md` | 验收门禁 |

---

## Task 1: 迁移 v6（contradictions）

**Files:** Create `crates/core/src/db/migrations/v6.sql`; Modify `crates/core/src/db/migrations.rs`、`crates/core/tests/db_open.rs`; Test `crates/core/tests/dream_contradiction.rs`

- [ ] **Step 1: 写迁移** — 创建 `crates/core/src/db/migrations/v6.sql`：
```sql
-- v6: 新旧观点矛盾检测。每个判过的文档对一条 verdict 行（避免重判烧钱）。
-- 规范对 doc_a < doc_b。status: 'suggested'(LLM 判矛盾,待处理) / 'dismissed'(用户忽略) / 'none'(LLM 判不矛盾,存着只为下次跳过,永不展示)。
CREATE TABLE contradictions (
  id          INTEGER PRIMARY KEY,
  doc_a       INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
  doc_b       INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
  status      TEXT NOT NULL CHECK (status IN ('suggested','dismissed','none')),
  confidence  REAL,
  summary     TEXT,
  run_id      INTEGER REFERENCES dream_runs(id),
  created_at  INTEGER NOT NULL,
  UNIQUE (doc_a, doc_b)
);
```

- [ ] **Step 2: 注册迁移** — `crates/core/src/db/migrations.rs` MIGRATIONS 追加第 6 项 `include_str!("migrations/v6.sql"),`（顺序 v1..v6）。

- [ ] **Step 3: db_open 版本断言 5→6** — `crates/core/tests/db_open.rs`：grep 出断言 `== 5` 的两处（SP-4b 设的），改为 6。**只改版本数字。**

- [ ] **Step 4: 写迁移测试** — 创建 `crates/core/tests/dream_contradiction.rs`：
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
fn migration_v6_creates_contradictions() {
    let (_d, db) = open();
    assert_eq!(count(&db, "SELECT count(*) FROM contradictions"), 0);
    // status CHECK 拒绝非法值（doc_a/doc_b=1/2 此处无 documents 行 → 但 status CHECK 在无 FK 目标时也可能先撞 FK；
    // 故此处仅断言非法 status 被拒（is_err 任一原因均可），与既有 dedup 迁移测试同款。
    let bad = db.write(|c| Ok(c.execute(
        "INSERT INTO contradictions(doc_a,doc_b,status,created_at) VALUES (1,2,'bogus',0)", [])));
    assert!(bad.is_err() || bad.unwrap().is_err(), "status CHECK 应拒绝非法值");
}
```
（注：`Db::open` 用法以既有测试为准；本测试镜像 `dream_dedup.rs` 的 `migration_v4_creates_dedup_suggestions`。`pub mod contradiction;` 在 Task 2 与模块文件同 commit。）

- [ ] **Step 5: 运行 + 回归 + clippy**
Run: `cargo test --workspace`（0 failed；dream_contradiction 1 + db_open 改后过；既有套件不受影响——新表）。
Run: `cargo clippy --workspace --all-targets -- -D warnings` → 干净。

- [ ] **Step 6: 提交**
```bash
git add crates/core/src/db/migrations/v6.sql crates/core/src/db/migrations.rs crates/core/tests/db_open.rs crates/core/tests/dream_contradiction.rs
git commit -m "feat(dream): 迁移 v6 contradictions（新旧观点矛盾检测）" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 2: 预筛 candidate_pairs + 解析 parse_verdict + 估费

**Files:** Modify `crates/core/src/dream/mod.rs`（加 `pub mod contradiction;`）; Create `crates/core/src/dream/contradiction.rs`; Test `crates/core/tests/dream_contradiction.rs`

- [ ] **Step 1: 挂模块 + 写 contradiction.rs（预筛+解析+估费）** — `crates/core/src/dream/mod.rs` 加 `pub mod contradiction;`。创建 `crates/core/src/dream/contradiction.rs`：
```rust
//! Auto-dream SP-4c：向量预筛同主题文档对 → 逐对 LLM 判矛盾 → contradictions（建议→忽略）。
//! 复用 SP-4a dedup 质心预筛 + SP-4b entity 逐项 LLM 编排。
//! FR-404：仅写自己的 AI 层表 contradictions，绝不碰 documents/doc_tags/用户数据。
//! 省钱：判过的对落库记账，candidate_pairs 排除已判对，每对一生只判一次。
use crate::db::Db;
use crate::settings::Settings;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// 同主题阈值：质心余弦 ≥ 此值视为候选对（比 dedup 0.92 低——矛盾只需同主题）。
pub const CONTRA_TAU: f32 = 0.80;
const CONTRA_INPUT_CHARS: usize = 1500;
const PROMPT_OVERHEAD: i64 = 40;

/// LLM 矛盾判定输出（容错解析）。
#[derive(Debug, Deserialize, PartialEq)]
pub struct Verdict {
    #[serde(default)]
    pub contradicts: bool,
    #[serde(default)]
    pub confidence: f64,
    #[serde(default)]
    pub summary: String,
}

/// 剥 ```json 围栏 + 截取首个 {..最后一个} → serde 解析。坏/空 → None。
pub fn parse_verdict(raw: &str) -> Option<Verdict> {
    let s = raw.trim();
    let start = s.find('{')?;
    let end = s.rfind('}')?;
    if end <= start {
        return None;
    }
    serde_json::from_str::<Verdict>(&s[start..=end]).ok()
}

/// 候选对：质心余弦 ≥ CONTRA_TAU 的规范对 (a<b)，排除已在 contradictions 表的对（任何 status），按相似度降序。
pub fn candidate_pairs(db: &Db) -> Result<Vec<(i64, i64, f64)>> {
    let centroids = crate::graph::build::doc_centroids(db)?;
    let mut pairs = crate::graph::build::similar_edges(&centroids, usize::MAX, CONTRA_TAU);
    let judged: HashSet<(i64, i64)> = db.read(|c| {
        let mut s = c.prepare("SELECT doc_a, doc_b FROM contradictions")?;
        Ok(s.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?
            .collect::<rusqlite::Result<HashSet<(i64, i64)>>>()?)
    })?;
    pairs.retain(|(a, b, _)| !judged.contains(&(*a, *b)));
    pairs.sort_by(|x, y| y.2.partial_cmp(&x.2).unwrap_or(std::cmp::Ordering::Equal));
    Ok(pairs)
}

#[derive(Debug, Serialize, PartialEq)]
pub struct ContradictionEstimate {
    pub pairs: i64,
    pub est_tokens: i64,
    pub est_cost: Option<f64>,
}

/// 估费：未判候选对数、token 估、费用（按 Tagging 绑定模型定价）。
pub fn contradiction_estimate(db: &Db, settings: &Settings) -> Result<ContradictionEstimate> {
    let pairs = candidate_pairs(db)?.len() as i64;
    let est_tokens = pairs * (2 * CONTRA_INPUT_CHARS as i64 + PROMPT_OVERHEAD);
    let est_cost = settings
        .task_models
        .tagging
        .as_ref()
        .and_then(|b| settings.price_table.get(&b.model))
        .map(|p| est_tokens as f64 / 1_000_000.0 * p.prompt_per_1m);
    Ok(ContradictionEstimate { pairs, est_tokens, est_cost })
}
```
**对照 ground**：`doc_centroids`/`similar_edges` 签名见 `dedup.rs`（`similar_edges(&centroids, usize::MAX, tau) -> Vec<(i64,i64,f64)>` 已 canonical a<b）；`task_models.tagging`/`price_table`/`Price.prompt_per_1m` 读法照 `entity.rs` 的 `entity_estimate`。`CONTRA_INPUT_CHARS` 被 estimate 用（`2 * CONTRA_INPUT_CHARS`），`candidate_pairs` 被 estimate 用——本任务无未用私有项。`MAX_PAIRS_PER_RUN` 不在本任务（无调用者）——留 Task 3。

- [ ] **Step 2: 写失败测试** — 追加到 `crates/core/tests/dream_contradiction.rs`：
```rust
use mem1_core::dream::contradiction::{self, Verdict};
use mem1_core::search::vector::{SqliteVecIndex, VectorIndex};
use mem1_core::settings::{ModelBinding, Price, Settings};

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
```
**对齐**：`SqliteVecIndex`/`VectorIndex`/`upsert_doc`/`ensure_ready` 用法照 `dream_dedup.rs`；`ModelBinding`/`Price`/`Settings` 字段名以 settings.rs 真实定义为准（`price_table` 实为 BTreeMap，`.get`/`.insert` 接口一致）。

- [ ] **Step 3: 运行通过 + clippy**
Run: `cargo test -p mem1-core --test dream_contradiction && cargo clippy -p mem1-core --all-targets -- -D warnings`
Expected: PASS（迁移 + parse + candidate_pairs + estimate）；clippy 干净（无未用私有项——CONTRA_INPUT_CHARS/candidate_pairs 均被 estimate 调用）。

- [ ] **Step 4: 提交**
```bash
git add crates/core/src/dream/mod.rs crates/core/src/dream/contradiction.rs crates/core/tests/dream_contradiction.rs
git commit -m "feat(dream): 矛盾检测向量预筛 candidate_pairs（排除已判对）+ 解析 parse_verdict + 估费" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 3: run_contradiction 编排 + handler + 防重入队

**Files:** Modify `crates/core/src/dream/contradiction.rs`、`src-tauri/src/lib.rs`; Test `crates/core/tests/dream_contradiction.rs`

- [ ] **Step 1: 写失败测试** — 追加到 `crates/core/tests/dream_contradiction.rs`（mock LLM 仿 SP-4b entity_env，绑 Tagging + 返回 Verdict JSON）：
```rust
use mem1_core::app::{AppCore, InitOptions};
use mem1_core::secrets::MemorySecretStore;
use mem1_core::settings::ProviderConfig;
use std::sync::Arc;

/// chat 端点恒返回固定 Verdict JSON；Tagging 绑定指向 mock。
async fn contra_env(content: &str) -> (tempfile::TempDir, Arc<AppCore>, wiremock::MockServer) {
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
    let (_d, core, _s) = contra_env(r#"{"contradicts":true,"confidence":0.9,"summary":"甲乙观点对立"}"#).await;
    let (a, _b) = seed_similar_pair(&core);
    // FR-404：种一条用户已确认标签，验证 run 后原样保留
    core.db.write(move |c| {
        c.execute("INSERT INTO tags(id,name,created_at) VALUES (1,'用户标签',0)", [])?;
        c.execute("INSERT INTO doc_tags(doc_id,tag_id,origin,status,created_at) VALUES (?1,1,'user','confirmed',0)", [a])?;
        Ok(())
    }).unwrap();
    let tags_before = count(&core.db, "SELECT count(*) FROM doc_tags");

    let core2 = core.clone();
    let stats = tokio::task::spawn_blocking(move || mem1_core::dream::contradiction::run_contradiction(&core2))
        .await.unwrap().unwrap();
    assert_eq!(stats.pairs_judged, 1);
    assert_eq!(stats.found, 1);
    assert_eq!(count(&core.db, "SELECT count(*) FROM contradictions WHERE status='suggested'"), 1);
    assert_eq!(count(&core.db, "SELECT count(*) FROM dream_runs WHERE kind='contradiction' AND status='ok'"), 1);
    // FR-404：doc_tags 不变、用户行保留
    assert_eq!(count(&core.db, "SELECT count(*) FROM doc_tags"), tags_before);
    assert_eq!(count(&core.db, "SELECT count(*) FROM doc_tags WHERE origin='user' AND status='confirmed'"), 1);
    // 已判对二次 run 不重判
    let core3 = core.clone();
    let s2 = tokio::task::spawn_blocking(move || mem1_core::dream::contradiction::run_contradiction(&core3)).await.unwrap().unwrap();
    assert_eq!(s2.pairs_judged, 0, "已判对排除、不重判烧钱");
}

#[tokio::test(flavor = "multi_thread")]
async fn run_contradiction_non_contradiction_stored_as_none() {
    let (_d, core, _s) = contra_env(r#"{"contradicts":false,"confidence":0.1,"summary":""}"#).await;
    seed_similar_pair(&core);
    let core2 = core.clone();
    let stats = tokio::task::spawn_blocking(move || mem1_core::dream::contradiction::run_contradiction(&core2)).await.unwrap().unwrap();
    assert_eq!(stats.pairs_judged, 1);
    assert_eq!(stats.found, 0);
    assert_eq!(count(&core.db, "SELECT count(*) FROM contradictions WHERE status='none'"), 1, "不矛盾落 none");
    assert_eq!(count(&core.db, "SELECT count(*) FROM contradictions WHERE status='suggested'"), 0);
}

#[test]
fn enqueue_contradiction_guards_reentry() {
    let (_d, db) = open();
    assert!(mem1_core::dream::contradiction::enqueue_contradiction(&db).unwrap().is_some());
    assert!(mem1_core::dream::contradiction::enqueue_contradiction(&db).unwrap().is_none());
}
```

- [ ] **Step 2: 运行确认失败**
Run: `cargo test -p mem1-core --test dream_contradiction run_contradiction`
Expected: FAIL（run_contradiction/ContradictionStats/enqueue_contradiction 未定义）

- [ ] **Step 3: 实现** — 追加到 `crates/core/src/dream/contradiction.rs`（顶部 imports 补 `use crate::app::AppCore; use crate::jobs::runner::{Handler, JobCtx}; use crate::jobs::Job; use crate::llm::{router, ChatMessage, LlmTask}; use std::sync::Arc;`）：
```rust
/// 每 run 最多判定的对数（即便未超 cap 也兜底；剩余候选下次 run 继续）。
const MAX_PAIRS_PER_RUN: usize = 200;

#[derive(Debug, Default, PartialEq)]
pub struct ContradictionStats {
    pub pairs_judged: usize,
    pub found: usize,
    pub aborted_at_cap: bool,
}

fn load_text(db: &Db, id: i64) -> Result<Option<String>> {
    db.read(move |c| {
        use rusqlite::OptionalExtension;
        Ok(c.query_row("SELECT text FROM documents WHERE id=?1", [id], |r| r.get(0)).optional()?)
    })
}

/// 判定单对并落库（一写）。返回 Some(contradicts) 已判+落库；None 跳过（LLM/解析失败）。
fn judge_pair(
    core: &AppCore,
    resolved: &router::Resolved,
    run_id: i64,
    a: i64,
    b: i64,
    text_a: &str,
    text_b: &str,
) -> Result<Option<bool>> {
    let prompt = format!(
        "判断以下两篇内容是否表达【相互矛盾的观点/结论】（仅措辞不同不算矛盾）。\
输出 JSON：{{\"contradicts\":true/false,\"confidence\":0~1,\"summary\":\"一句话说明冲突点；不矛盾留空\"}}。只输出 JSON，不要解释或代码块标记。\n\n【内容A】\n{}\n\n【内容B】\n{}",
        crate::ingest::pipeline::head_chars(text_a, CONTRA_INPUT_CHARS),
        crate::ingest::pipeline::head_chars(text_b, CONTRA_INPUT_CHARS),
    );
    let raw = match core.llm.chat_once(
        resolved, "contradiction",
        &[ChatMessage { role: "user".into(), content: prompt }],
        Some(512),
    ) {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!(a, b, "矛盾判定 LLM 失败（跳过）: {e:#}");
            return Ok(None);
        }
    };
    let Some(v) = parse_verdict(&raw) else {
        tracing::warn!(a, b, "矛盾判定解析失败（跳过）");
        return Ok(None);
    };
    let now = crate::jobs::now_ms();
    let status = if v.contradicts { "suggested" } else { "none" };
    core.db.write(move |c| {
        c.execute(
            "INSERT OR IGNORE INTO contradictions(doc_a, doc_b, status, confidence, summary, run_id, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            rusqlite::params![a, b, status, v.confidence, v.summary, run_id, now],
        )?;
        Ok(())
    })?;
    Ok(Some(v.contradicts))
}

/// 一次矛盾检测 run：候选对逐对 LLM 判定，成本护栏 + 配对上限兜底，记 dream_runs(kind='contradiction')。
pub fn run_contradiction(core: &AppCore) -> Result<ContradictionStats> {
    let run_start = crate::jobs::now_ms();
    let run_id = core.db.write(move |c| {
        c.execute("INSERT INTO dream_runs(started_at, status, kind) VALUES (?1, 'running', 'contradiction')", [run_start])?;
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
            return Ok(ContradictionStats::default());
        }
    };
    let cap = core.settings.lock().unwrap().dream_cost_cap;
    let price = core.settings.lock().unwrap().price_table.get(&resolved.model).cloned();

    let pairs = candidate_pairs(&core.db)?;
    let mut stats = ContradictionStats::default();
    for (a, b, _sim) in pairs {
        let (Some(ta), Some(tb)) = (load_text(&core.db, a)?, load_text(&core.db, b)?) else { continue };
        match judge_pair(core, &resolved, run_id, a, b, &ta, &tb)? {
            Some(contradicts) => {
                stats.pairs_judged += 1;
                if contradicts { stats.found += 1; }
            }
            None => {} // LLM/解析失败：跳过该对、不计、不落行（下次可重判）
        }
        if crate::dream::run_cost(&core.db, run_start, "contradiction", &price)? > cap {
            stats.aborted_at_cap = true;
            break;
        }
        if stats.pairs_judged >= MAX_PAIRS_PER_RUN {
            break;
        }
    }

    let cost = crate::dream::run_cost(&core.db, run_start, "contradiction", &price)?;
    let stats_json = serde_json::json!({
        "pairs_judged": stats.pairs_judged, "found": stats.found, "aborted_at_cap": stats.aborted_at_cap,
    }).to_string();
    let status = if stats.aborted_at_cap { "partial" } else { "ok" };
    crate::dream::finalize(&core.db, run_id, status, stats_json, cost)?;
    Ok(stats)
}

/// contradiction job handler（kind = "contradiction"）：需完整 core 跑 LLM（镜像 entity_handler）。
pub fn contradiction_handler(core: Arc<AppCore>) -> Handler {
    Arc::new(move |_ctx: &JobCtx, _job: &Job| {
        run_contradiction(&core)?;
        Ok(())
    })
}

/// 防重入队（kind='contradiction'）。返回 job id；已有活跃时 None。
pub fn enqueue_contradiction(db: &Db) -> Result<Option<i64>> {
    let active: i64 = db.read(|c| {
        Ok(c.query_row(
            "SELECT count(*) FROM jobs WHERE kind='contradiction' AND status IN ('queued','running')",
            [], |r| r.get(0),
        )?)
    })?;
    if active > 0 {
        return Ok(None);
    }
    Ok(Some(crate::jobs::enqueue(db, "contradiction", &serde_json::json!({}))?))
}
```
**务必对齐真实 API**（最大风险点）：`core.llm.chat_once(...)`、`router::resolve`、`Resolved`、`finalize`、`run_cost`、`head_chars`(收 usize)、`now_ms`、`enqueue`、`Handler`/`JobCtx`/`Job` —— 全部以 `entity.rs`（run_entity/extract_doc）的真实形式为准（contradiction 与 entity 同范式，只是任务名/落表不同）。**chat_once 必须在 `core.db.write` 之外**（judge_pair 已先 chat_once 拿 raw、再 db.write 落库——单写 actor 死锁红线）。

- [ ] **Step 4: 注册 handler** — `src-tauri/src/lib.rs` `.setup` 内，`jobs.register("entity", ...)` 之后加：
```rust
                jobs.register("contradiction", mem1_core::dream::contradiction::contradiction_handler(core.clone()));
```

- [ ] **Step 5: 运行通过 + clippy**
Run: `cargo test -p mem1-core --test dream_contradiction && cargo check -p mem1 && cargo clippy -p mem1-core --all-targets -- -D warnings`
Expected: PASS（含 run 测试）；mem1 编译；clippy 干净。

- [ ] **Step 6: 提交**
```bash
git add crates/core/src/dream/contradiction.rs src-tauri/src/lib.rs crates/core/tests/dream_contradiction.rs
git commit -m "feat(dream): run_contradiction 逐对 LLM 判矛盾（建议/none 落库，护栏+配对上限，FR-404）+ handler + 防重入队 + 注册" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 4: 评审 list_contradictions + dismiss

**Files:** Modify `crates/core/src/dream/contradiction.rs`; Test `crates/core/tests/dream_contradiction.rs`

- [ ] **Step 1: 写失败测试** — 追加到 `crates/core/tests/dream_contradiction.rs`：
```rust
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
```

- [ ] **Step 2: 运行确认失败**
Run: `cargo test -p mem1-core --test dream_contradiction list_and_dismiss`
Expected: FAIL（list_contradictions/dismiss_contradiction 未定义）

- [ ] **Step 3: 实现** — 追加到 `crates/core/src/dream/contradiction.rs`（镜像 dedup 的 list/dismiss）：
```rust
#[derive(Debug, Serialize)]
pub struct ContradictionPair {
    pub id: i64,
    pub doc_a: i64,
    pub title_a: String,
    pub doc_b: i64,
    pub title_b: String,
    pub confidence: Option<f64>,
    pub summary: Option<String>,
}

/// 待处理（suggested）的疑似矛盾对，关联两篇标题，按置信度降序。'none'/'dismissed' 不列。
pub fn list_contradictions(db: &Db, limit: u32) -> Result<Vec<ContradictionPair>> {
    let limit = limit.min(500) as i64;
    db.read(move |c| {
        let mut s = c.prepare(
            "SELECT k.id, k.doc_a, da.title, k.doc_b, dbb.title, k.confidence, k.summary
             FROM contradictions k
             JOIN documents da ON da.id = k.doc_a
             JOIN documents dbb ON dbb.id = k.doc_b
             WHERE k.status='suggested'
             ORDER BY k.confidence DESC, k.id LIMIT ?1",
        )?;
        let rows = s.query_map([limit], |r| {
            Ok(ContradictionPair {
                id: r.get(0)?,
                doc_a: r.get(1)?,
                title_a: r.get(2)?,
                doc_b: r.get(3)?,
                title_b: r.get(4)?,
                confidence: r.get(5)?,
                summary: r.get(6)?,
            })
        })?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    })
}

/// 「忽略」一对：suggested → dismissed。返回是否命中（幂等：非 suggested → false）。
pub fn dismiss_contradiction(db: &Db, id: i64) -> Result<bool> {
    db.write(move |c| {
        let n = c.execute(
            "UPDATE contradictions SET status='dismissed' WHERE id=?1 AND status='suggested'",
            [id],
        )?;
        Ok(n > 0)
    })
}
```

- [ ] **Step 4: 运行通过 + clippy**
Run: `cargo test -p mem1-core --test dream_contradiction && cargo clippy -p mem1-core --all-targets -- -D warnings`
Expected: PASS；clippy 干净

- [ ] **Step 5: 提交**
```bash
git add crates/core/src/dream/contradiction.rs crates/core/tests/dream_contradiction.rs
git commit -m "feat(dream): 矛盾评审 list_contradictions（仅 suggested）+ dismiss（幂等）+ none 不列 + 删除级联测试" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 5: Tauri 命令 + 注册

**Files:** Modify `src-tauri/src/commands_dream.rs`、`src-tauri/src/lib.rs`

- [ ] **Step 1: 命令** — `src-tauri/src/commands_dream.rs`：import 补 `use mem1_core::dream::contradiction::{self, ContradictionEstimate, ContradictionPair};`；追加（**形态严格照同文件 dedup_* 命令**）：
```rust
/// 矛盾检测估费。
#[tauri::command]
pub async fn contradiction_estimate(state: State<'_, AppState>) -> CmdResult<ContradictionEstimate> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let s = core.settings.lock().unwrap().clone();
        contradiction::contradiction_estimate(&core.db, &s)
    }).await.map_err(err)?.map_err(err)
}

/// 入队矛盾检测 run（已有活跃 → None）。
#[tauri::command]
pub async fn contradiction_run(state: State<'_, AppState>) -> CmdResult<Option<i64>> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || contradiction::enqueue_contradiction(&core.db))
        .await.map_err(err)?.map_err(err)
}

/// 待处理矛盾对。
#[tauri::command]
pub async fn contradiction_list(state: State<'_, AppState>, limit: u32) -> CmdResult<Vec<ContradictionPair>> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || contradiction::list_contradictions(&core.db, limit))
        .await.map_err(err)?.map_err(err)
}

/// 忽略一对矛盾建议。
#[tauri::command]
pub async fn contradiction_dismiss(state: State<'_, AppState>, id: i64) -> CmdResult<bool> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || contradiction::dismiss_contradiction(&core.db, id))
        .await.map_err(err)?.map_err(err)
}
```

- [ ] **Step 2: 注册** — `src-tauri/src/lib.rs` generate_handler 加（紧跟 dedup/entity 命令区）：
```rust
            commands_dream::contradiction_estimate,
            commands_dream::contradiction_run,
            commands_dream::contradiction_list,
            commands_dream::contradiction_dismiss,
```

- [ ] **Step 3: 编译 + clippy + 提交**
Run: `cargo check -p mem1 && cargo clippy -p mem1 --all-targets -- -D warnings`
```bash
git add src-tauri/src/commands_dream.rs src-tauri/src/lib.rs
git commit -m "feat(dream): Tauri 命令 contradiction_estimate/run/list/dismiss + 注册" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```
（勿 git add src-tauri/Cargo.toml。）

---

## Task 6: rollback 扩展（kind='contradiction'）

**Files:** Modify `crates/core/src/dream/rollback.rs`; Test `crates/core/tests/dream_rollback.rs`

- [ ] **Step 1: RollbackOutcome 加字段 + contradiction 臂** — `crates/core/src/dream/rollback.rs`：
  - `RollbackOutcome` struct 加（在 removed_relations 之后，沿用现有 derive）：
    ```rust
        pub removed_contradictions: usize,
    ```
  - 在 `match` 的 `"entity" => {...}` 分支之后、`_ => {}` 之前加（镜像 entity 臂的单事务范式；删 suggested+none 留 dismissed，removed_contradictions 只计 suggested）：
    ```rust
        "contradiction" => {
            // 删此 run 的 suggested + none（run 产物），保留用户已 dismissed；只计 suggested 为 removed 数。
            out.removed_contradictions = core.db.write(move |c| {
                let tx = c.transaction()?;
                let s = tx.execute(
                    "DELETE FROM contradictions WHERE run_id=?1 AND status='suggested'",
                    [run_id],
                )?;
                tx.execute(
                    "DELETE FROM contradictions WHERE run_id=?1 AND status='none'",
                    [run_id],
                )?;
                tx.commit()?;
                Ok(s)
            })?;
        }
    ```
    （fall through 到末尾统一 `UPDATE ... status='rolled_back'`，同 tagging/dedup/entity。）

- [ ] **Step 2: 写测试** — 追加到 `crates/core/tests/dream_rollback.rs`（用既有 helpers seed_at/seed_run_full/tag_env/count）：
```rust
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
```
（`seed_at`/`seed_run_full`/`tag_env`/`count` 为 dream_rollback.rs 既有 helper——套用真实签名；contradictions.doc_a/doc_b 有 FK，故用真实 seed 文档 id。)

- [ ] **Step 3: 运行 + SP-3/4a/4b 全回归 + clippy**
Run: `cargo test -p mem1-core --test dream_rollback && cargo clippy -p mem1-core --all-targets -- -D warnings`
Expected: PASS（新 contradiction 回滚 + **SP-3/4a/4b 既有回滚/取消/dedup/entity 全过**——RollbackOutcome 加第 6 字段 removed_contradictions:0，`Default`/`PartialEq` 幂等测试 `out == default()` 不破）；clippy 干净。

- [ ] **Step 4: 提交**
```bash
git add crates/core/src/dream/rollback.rs crates/core/tests/dream_rollback.rs
git commit -m "feat(dream): rollback 支持 kind='contradiction'（删 run 的 suggested+none 留 dismissed，单事务）+ RollbackOutcome.removed_contradictions" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 7: 前端（矛盾区 + 撤销文案）

**Files:** Modify `ui/src/api/types.ts`、`ui/src/api/commands.ts`、`ui/src/pages/Dream.tsx`

READ first: `ui/src/api/types.ts`（RollbackOutcome 现 6 字段 removed_tags/doc/dedup/entities/relations，本任务加第 7 个 removed_contradictions；DedupPair 风格）、`ui/src/api/commands.ts`（dedupRun/dedupList/dedupDismiss）、`ui/src/pages/Dream.tsx`（**SP-4a「重复内容」区是本区的精确镜像** + 估费确认流 + 撤销文案）。

- [ ] **Step 1: 类型** — `ui/src/api/types.ts`：
  - `RollbackOutcome` 接口加：`removed_contradictions: number;`
  - 末尾加：
    ```ts
    export interface ContradictionEstimate { pairs: number; est_tokens: number; est_cost: number | null }
    export interface ContradictionPair { id: number; doc_a: number; title_a: string; doc_b: number; title_b: string; confidence: number | null; summary: string | null }
    ```

- [ ] **Step 2: API** — `ui/src/api/commands.ts`：import 补 `ContradictionEstimate, ContradictionPair`；`api` 加：
```ts
  contradictionEstimate: () => invoke<ContradictionEstimate>("contradiction_estimate"),
  contradictionRun: () => invoke<number | null>("contradiction_run"),
  contradictionList: (limit: number) => invoke<ContradictionPair[]>("contradiction_list", { limit }),
  contradictionDismiss: (id: number) => invoke<boolean>("contradiction_dismiss", { id }),
```

- [ ] **Step 3: /dream「矛盾」区 + 撤销文案** — `ui/src/pages/Dream.tsx`：
  - import 补 `ContradictionPair`。
  - 加 query：`const contras = useQuery({ queryKey: ["dream","contradictions"], queryFn: () => api.contradictionList(50), enabled: IN_TAURI });`
  - 撤销成功文案：在 `dreamRollback` 成功 message 末尾追加 `${o.removed_contradictions ? ` + ${o.removed_contradictions} 矛盾` : ""}`（保留既有 removed_tags/doc/dedup/entities/relations）。
  - 加「矛盾」Card（风格、间距、useApp、nav、qc、IN_TAURI 照 SP-4a「重复内容」Card）：
    - `extra`：`<Button onClick={onDetect} loading={detecting}>检测矛盾</Button>`。`onDetect`（照 dedup 的「查找重复」+「立即整理」估费流）：try/catch/finally setDetecting；`api.contradictionEstimate()` → `e.pairs===0` 则 `message.info("没有待检测的新文档对")` return → `modal.confirm`（content：`将判定 ${e.pairs} 对文档，预计 ~${e.est_tokens} tokens，${e.est_cost==null?"费用未知（模型无定价）":`~¥${e.est_cost.toFixed(4)}`}。`，onOk → `api.contradictionRun()` → toast(null→「已有检测任务进行中」/否则「已加入检测队列」)）。
    - 说明：`找知识库里相互矛盾的观点（仅建议，逐对判定较贵）`。
    - 建议对列表：`contras.data?.map((p: ContradictionPair) => ...)`：两标题 `Button type="link"` 跳 `/doc/${p.doc_a}` 和 `/doc/${p.doc_b}`；冲突点摘要 `p.summary`；置信度 `p.confidence != null ? `${Math.round(p.confidence*100)}%` : ""`；「忽略」`Button` → `await api.contradictionDismiss(p.id); qc.invalidateQueries({ queryKey: ["dream"] })`。key=p.id。
    - 空显 `<Empty>`。AntApp.useApp、Space orientation、无 any。
  - query key 以 `["dream"]` 打头 → jobs:changed 自动刷新。

- [ ] **Step 4: 构建 + lint + 提交**
Run: `cd ui ; npm run build ; npm run lint`
Expected: 通过；eslint 干净；无 any/direction。
```bash
git add ui/src/api/types.ts ui/src/api/commands.ts ui/src/pages/Dream.tsx
git commit -m "feat(dream): 前端「矛盾」区（检测+矛盾对忽略+冲突点摘要）+ 撤销文案带 removed_contradictions" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 8: 验收门禁 + 清单

**Files:** Create `docs/auto-dream-sp4-contradiction-验收清单.md`

- [ ] **Step 1: 全量测试** — Run: `cargo test --workspace`。要求 FAILED=0。
交叉核对：`cargo test --workspace 2>&1 | grep -E "test result:" | awk '{p+=$4;f+=$6;i+=$8} END{print "PASSED="p" FAILED="f" IGNORED="i}'`

- [ ] **Step 2: clippy** — Run: `cargo clippy --workspace --all-targets -- -D warnings` → 零警告

- [ ] **Step 3: 前端** — Run: `cd ui ; npm run build ; npm run lint` → 通过 / 干净

- [ ] **Step 4: 写清单** — 创建 `docs/auto-dream-sp4-contradiction-验收清单.md`（FILL 实测）：
```markdown
# Auto-dream SP-4c 新旧观点矛盾检测 验收清单

## 自动化（本次结果）
| 验项 | 命令 | 结论 |
|---|---|---|
| 全量测试 | `cargo test --workspace` | <FILL: ✅ N passed, 0 failed, K ignored> |
| clippy | `cargo clippy --workspace --all-targets -- -D warnings` | <FILL: ✅ 零警告> |
| 前端构建 | `cd ui && npm run build` | <FILL: ✅ 通过> |
| eslint | `cd ui && npm run lint` | <FILL: ✅ 零错误> |

## 核心测试覆盖
- [x] 迁移 v6：contradictions 表 + UNIQUE/CHECK
- [x] parse_verdict：普通/```json 围栏/缺字段默认/坏 JSON
- [x] candidate_pairs：高相似入选、低相似排除、canonical a<b、**已判对排除**、降序
- [x] contradiction_estimate：候选计数 + 定价/无定价
- [x] run_contradiction：矛盾→suggested+summary、不矛盾→none、kind='contradiction' ok、**FR-404 零触 doc_tags（用户已确认标签原样保留）**、**已判对二次 run pairs_judged=0（不重判烧钱）**
- [x] 成本护栏：低 cap→partial；MAX_PAIRS_PER_RUN 上限
- [x] list（仅 suggested，none/dismissed 不列）+ dismiss（幂等）
- [x] 删文档 ON DELETE CASCADE 清 contradictions
- [x] rollback kind='contradiction' 删 run 的 suggested+none 留 dismissed（单事务）+ removed_contradictions 计 suggested + SP-3/4a/4b 回归
- [x] enqueue_contradiction 防重入队

## 人工冒烟（dev 运行，需配置 Tagging provider + 已嵌入文档）
- [ ] /dream「检测矛盾」→ 估费弹窗（pairs/tokens/cost）→ 任务中心见 contradiction 任务 → 完成后「矛盾」区出现疑似矛盾对（两标题 + 冲突点摘要 + 置信度）
- [ ] 「忽略」一对 → 该对消失、列表更新；点标题跳详情页
- [ ] 再次「检测矛盾」→ 已判过的对不重判（pairs 减少/为 0）
- [ ] 删除矛盾对中一篇 → 该矛盾行消失
- [ ] /dream 历史「撤销」一条 contradiction run → 其 suggested 矛盾消失（已忽略的保留）
- [ ] 检测前后，文档与其标签（doc_tags）不变（FR-404）

记录人：____  日期：2026-06-16  结论：通过 / 不通过
```

- [ ] **Step 5: 提交**
```bash
git add docs/auto-dream-sp4-contradiction-验收清单.md
git commit -m "docs(dream): Auto-dream SP-4c 新旧观点矛盾检测 验收清单" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## 备注：执行后收尾
全部完成且门禁通过 → `superpowers:finishing-a-development-branch`（按既往合并回 master）。SP-4 三块（实体抽取/重复合并/矛盾检测）至此全部交付，FR-402 v2 完结；之后回到 P1（记忆系统迁移 v7 起）。

## 执行注意
- 每 commit 后 clippy -D warnings 干净；`pub mod contradiction;` 在 Task 2 与模块文件同 commit；`MAX_PAIRS_PER_RUN` 在 Task 3（有 run_contradiction 调用者）才加，避免 Task 2 未用私有项告警。`candidate_pairs`/`CONTRA_INPUT_CHARS` 在 Task 2 被 estimate 调用，无 dead_code。
- db_open 版本断言 5→6（Task 1）。
- **chat_once 必须在 db.write 之外**（judge_pair：先 chat_once、后 db.write 落库——单写 actor 死锁红线，同 SP-4b extract_doc）。
- Task 6 改 SP-3 已并入的 rollback.rs + RollbackOutcome（现将达 7 字段）：必跑 dream_rollback 全回归；前端 RollbackOutcome 消费处（Dream.tsx 撤销文案）在 Task 7 同步。
- 提交路径限定；勿提交 src-tauri/Cargo.toml CRLF churn；AntD v6。
