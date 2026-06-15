# Auto-dream SP-2 周期摘要 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax.

**Goal:** 手动「生成周/月回顾」触发后台 dream_summary run，把滚动窗口（最近 7/30 天，按 uploaded_at）内新增文档/会话用混合紧凑输入喂一次 LLM roll-up，产出一篇回顾文档（落 `documents` source='note'、入队 ingest 进检索/图谱）、回填 `dream_runs.report_doc_id`，前置成本护栏，整理页可见可点开。

**Architecture:** 新模块 `crates/core/src/dream/summary.rs`（Period/eligible/estimate/run_summary/handler/enqueue），复用 SP-1 的 `dream_runs`、`run_cost`（本计划加 task 参数）、`finalize`、`enqueue` 防重入队套路、`LlmTask::Summary`、`dream_cost_cap`、ingest 管线、`jobs:changed`。回顾文档无附件 → ingest `stage_parse` 直通（同归档会话路径）。日期标签由前端按本地时区算好经 job payload 传入（core 无 chrono/time 依赖、std 无本地时区）。

**Tech Stack:** Rust 2024 / rusqlite / Tauri 2 / React 19 + AntD v6 / wiremock。

参见设计：`docs/superpowers/specs/2026-06-15-auto-dream-sp2-design.md`。**确认参数**：Week=7天 / Month=30天；`PER_DOC_CHARS=200`；`MAX_INPUT_CHARS=24000`；`PROMPT_OVERHEAD=200`；roll-up `max_tokens=4096`；新 job kind `dream_summary`；usage task 标签 `periodic_summary`；回顾文档 `source='note'`。

---

## 文件结构
| 动作 | 文件 | 职责 |
|---|---|---|
| 修改 | `crates/core/src/ingest/pipeline.rs` | `head_chars` 提升 `pub(crate)`（SP-2 复用截断） |
| 修改 | `crates/core/src/dream/mod.rs` | `run_cost` 加 task 参数 + `pub(crate)`；`finalize` 加 `pub(crate)`；`pub mod summary;` |
| 新建 | `crates/core/src/dream/summary.rs` | Period/eligible/estimate/run_summary/handler/enqueue |
| 修改 | `crates/core/src/dream/report.rs` | `SummaryRow` + `list_summaries` |
| 修改 | `src-tauri/src/commands_dream.rs` | summary_estimate/run/list 命令 |
| 修改 | `src-tauri/src/lib.rs` | 注册 dream_summary handler + 3 命令 |
| 修改 | `ui/src/api/types.ts` | Period / SummaryEstimate / SummaryRow |
| 修改 | `ui/src/api/commands.ts` | summaryEstimate/Run/List |
| 修改 | `ui/src/pages/Dream.tsx` | 「周期回顾」区（两按钮+估费确认+历史表） |
| 新建 | `crates/core/tests/dream_summary.rs` | 引擎/护栏/FR-404/窗口/报告测试 |
| 新建 | `docs/auto-dream-sp2-验收清单.md` | 验收门禁 |

---

## Task 1: 复用使能（head_chars / run_cost / finalize 可见性 + run_cost 加 task 参数）

**Files:** Modify `crates/core/src/ingest/pipeline.rs`、`crates/core/src/dream/mod.rs`；回归 `crates/core/tests/dream.rs`

- [ ] **Step 1: head_chars 提升可见性** — `crates/core/src/ingest/pipeline.rs`，把
```rust
fn head_chars(s: &str, n: usize) -> String {
```
改为
```rust
pub(crate) fn head_chars(s: &str, n: usize) -> String {
```
（仅改可见性，函数体不动；`LLM_INPUT_CHARS` 保持私有。）

- [ ] **Step 2: run_cost 加 task 参数 + pub(crate)** — `crates/core/src/dream/mod.rs`，把 `run_cost` 整体替换为：
```rust
/// 累计某 task 自 run_start 起的实际成本：SUM(tokens) × price。price=None → 0（无定价不约束）。
pub(crate) fn run_cost(db: &Db, run_start: i64, task: &str, price: &Option<Price>) -> Result<f64> {
    let Some(p) = price else { return Ok(0.0) };
    let task = task.to_string();
    let (pt, ct): (i64, i64) = db.read(move |c| {
        Ok(c.query_row(
            "SELECT COALESCE(SUM(prompt_tokens),0), COALESCE(SUM(completion_tokens),0)
             FROM llm_usage WHERE ts >= ?1 AND task = ?2",
            rusqlite::params![run_start, task], |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    })?;
    Ok(pt as f64 / 1_000_000.0 * p.prompt_per_1m + ct as f64 / 1_000_000.0 * p.completion_per_1m)
}
```

- [ ] **Step 3: finalize 提升可见性** — 同文件，把 `fn finalize(` 改为 `pub(crate) fn finalize(`（函数体不动）。

- [ ] **Step 4: 更新 run_dream 两处调用** — 同文件 `run_dream` 内，两处 `run_cost(&core.db, run_start, &price)` 改为 `run_cost(&core.db, run_start, "tagging", &price)`（共 2 处：循环内的护栏判断、循环后的最终 cost）。

- [ ] **Step 5: 回归 SP-1（签名变更安全）**
Run: `cargo test -p mem1-core --test dream && cargo clippy -p mem1-core --all-targets -- -D warnings`
Expected: PASS（run_dream 改用 `run_cost(...,"tagging",...)` 后 5 个 dream 测试仍全过——cost-cap 测试的 usage 正是 task='tagging'）；clippy 干净。
（本任务**不**加 `pub mod summary;`——留到 Task 2 与 summary.rs 同一 commit，保证每个 commit 可编译。Task 1 是纯可见性/签名重构，独立可编译可测。）

- [ ] **Step 6: 提交**
```bash
git add crates/core/src/ingest/pipeline.rs crates/core/src/dream/mod.rs
git commit -m "refactor(dream): head_chars/run_cost/finalize 提升 pub(crate)，run_cost 加 task 参数（SP-2 复用）" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 2: summary.rs 类型 + 缺口窗口 + 估费

**Files:** Create `crates/core/src/dream/summary.rs`；确保 `crates/core/src/dream/mod.rs` 有 `pub mod summary;`（Task 1 Step 5）；Test `crates/core/tests/dream_summary.rs`

- [ ] **Step 1: 挂模块 + 写 summary.rs** — 先在 `crates/core/src/dream/mod.rs` 模块声明区（`pub mod estimate;` / `pub mod report;` 旁）加 `pub mod summary;`，再创建 `crates/core/src/dream/summary.rs`：
```rust
//! Auto-dream SP-2：手动周期回顾——把滚动窗口内新增文档/会话浓缩成一篇回顾文档。
//! 复用 dream_runs（report_doc_id 指向回顾文档）、LlmTask::Summary、成本护栏 dream_cost_cap。
//! FR-404 天然满足：只 INSERT documents/chunks 与（经 ingest）ai_suggest_tags，绝不改用户标签。
//! 注：本任务仅落 estimate；run_summary/handler/enqueue 在 Task 3 追加（届时补全 imports）。
use crate::db::Db;
use crate::settings::Settings;
use anyhow::Result;
use serde::{Deserialize, Serialize};

/// 滚动窗口周期。serde 小写上线（"week"/"month"）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Period {
    Week,
    Month,
}
impl Period {
    fn days(self) -> i64 {
        match self {
            Period::Week => 7,
            Period::Month => 30,
        }
    }
}

const PER_DOC_CHARS: usize = 200;
const MAX_INPUT_CHARS: usize = 24_000;
const PROMPT_OVERHEAD: i64 = 200;

/// 候选文档紧凑表示。
struct DocRep {
    title: String,
    summary: Option<String>,
    text: Option<String>,
}
impl DocRep {
    /// 单篇喂给 LLM 的紧凑表示：有非空摘要用摘要，否则用正文；统一截断到 PER_DOC_CHARS。
    fn rep(&self) -> String {
        let raw = match self.summary.as_deref() {
            Some(s) if !s.trim().is_empty() => s.trim(),
            _ => self.text.as_deref().unwrap_or_default(),
        };
        format!("「{}」：{}", self.title, crate::ingest::pipeline::head_chars(raw, PER_DOC_CHARS))
    }
}

#[derive(Debug, Serialize, PartialEq)]
pub struct SummaryEstimate {
    pub period: Period,
    pub docs: i64,
    pub est_tokens: i64,
    pub est_cost: Option<f64>,
}

/// 窗口候选：有正文、uploaded_at>=since、且不是既有回顾文档（report_doc_id 反查排除，防递归），按 uploaded_at DESC。
fn eligible_docs(db: &Db, since: i64) -> Result<Vec<DocRep>> {
    db.read(move |c| {
        let mut s = c.prepare(
            "SELECT title, summary, text FROM documents
             WHERE text IS NOT NULL AND uploaded_at >= ?1
               AND id NOT IN (SELECT report_doc_id FROM dream_runs WHERE report_doc_id IS NOT NULL)
             ORDER BY uploaded_at DESC, id DESC",
        )?;
        let v = s
            .query_map([since], |r| {
                Ok(DocRep { title: r.get(0)?, summary: r.get(1)?, text: r.get(2)? })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    })
}

/// 按字符预算累加 reps；返回 (拼接输入, used, dropped, input_chars)。至少纳入一篇（即便超预算）。
fn build_input(reps: &[DocRep]) -> (String, usize, usize, usize) {
    let mut acc = String::new();
    let mut used = 0usize;
    let mut chars = 0usize;
    for d in reps {
        let line = d.rep();
        let n = line.chars().count();
        if used > 0 && chars + n > MAX_INPUT_CHARS {
            break;
        }
        if !acc.is_empty() {
            acc.push_str("\n\n");
        }
        acc.push_str(&line);
        chars += n;
        used += 1;
    }
    (acc, used, reps.len() - used, chars)
}

/// 估费：窗口文档数、紧凑输入 token 估（中文~1char/token）、费用（summary 绑定模型无定价→None）。
pub fn estimate_summary(db: &Db, period: Period, settings: &Settings) -> Result<SummaryEstimate> {
    let since = crate::jobs::now_ms() - period.days() * 86_400_000;
    let reps = eligible_docs(db, since)?;
    let docs = reps.len() as i64;
    let (_input, _used, _dropped, chars) = build_input(&reps);
    let est_tokens = if docs == 0 { 0 } else { chars as i64 + PROMPT_OVERHEAD };
    let est_cost = settings
        .task_models
        .summary
        .as_ref()
        .and_then(|b| settings.price_table.get(&b.model))
        .map(|p| est_tokens as f64 / 1_000_000.0 * p.prompt_per_1m);
    Ok(SummaryEstimate { period, docs, est_tokens, est_cost })
}
```
（imports 已按本任务所需收敛为 4 行；Task 3 补回 run_summary/handler 所需。本任务对 mod.rs 仅加 `pub mod summary;`。）

- [ ] **Step 2: 写失败测试** — 创建 `crates/core/tests/dream_summary.rs`：
```rust
use mem1_core::db::Db;
use mem1_core::dream::summary::{estimate_summary, Period};
use mem1_core::settings::{ModelBinding, Price, Settings};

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
fn count(db: &Db, sql: &str) -> i64 {
    let sql = sql.to_string();
    db.read(move |c| Ok(c.query_row(&sql, [], |r| r.get(0))?)).unwrap()
}

#[test]
fn estimate_window_excludes_old_reviews_and_textless() {
    let (_d, db) = open();
    let now = mem1_core::jobs::now_ms();
    seed_at(&db, "窗内1", Some("正文"), now - 2 * 86_400_000);
    seed_at(&db, "窗内2", Some("正文"), now - 6 * 86_400_000);
    seed_at(&db, "窗外", Some("正文"), now - 40 * 86_400_000);
    seed_at(&db, "无正文", None, now - 1 * 86_400_000);
    let review = seed_at(&db, "上次回顾", Some("回顾正文"), now - 1 * 86_400_000);
    db.write(move |c| {
        c.execute(
            "INSERT INTO dream_runs(started_at,status,report_doc_id) VALUES (0,'ok',?1)",
            [review],
        )?;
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
```

- [ ] **Step 3: 运行确认通过**
Run: `cargo test -p mem1-core --test dream_summary`
Expected: PASS（3 项；estimate 已在 Step 1 实装）。`cargo test -p mem1-core --test dream`（SP-1 回归，Task 1 签名变更后）也应全过。

- [ ] **Step 4: clippy + 提交**
Run: `cargo clippy -p mem1-core --all-targets -- -D warnings`（干净；Step 1 已删未用 imports）
```bash
git add crates/core/src/dream/mod.rs crates/core/src/dream/summary.rs crates/core/tests/dream_summary.rs
git commit -m "feat(dream): SP-2 周期摘要缺口窗口 + 估费（混合紧凑输入+预算上限）" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 3: run_summary 编排（成本护栏前置 + 产出文档 + report_doc_id + 入队 ingest + FR-404）

**Files:** Modify `crates/core/src/dream/summary.rs`；Test `crates/core/tests/dream_summary.rs`

- [ ] **Step 1: 补回 imports** — `crates/core/src/dream/summary.rs` 顶部 imports 恢复为完整集合：
```rust
use crate::app::AppCore;
use crate::db::Db;
use crate::jobs::runner::{Handler, JobCtx};
use crate::jobs::Job;
use crate::llm::{router, ChatMessage, LlmTask};
use crate::settings::Settings; // summary.rs 不需要 Price（run_cost 在 mod.rs 持有该类型）
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
```
（`Handler`/`JobCtx`/`Job`/`Arc` 供 Task 4 的 handler 用——本任务若 clippy 报未用，Task 4 紧接补齐；为避免中途告警，可在本任务一并写入 Task 4 的 handler/enqueue。**建议：本任务连同 Task 4 的 handler+enqueue 一起实现并提交**，以保持 imports 全部被使用。下方 Step 3 同时给出 run_summary 与 Task 4 代码，实现者可一次写入。）

- [ ] **Step 2: 写失败测试** — 追加到 `crates/core/tests/dream_summary.rs`：
```rust
use mem1_core::app::{AppCore, InitOptions};
use mem1_core::secrets::MemorySecretStore;
use mem1_core::settings::ProviderConfig;
use std::sync::Arc;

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
```

- [ ] **Step 3: 运行确认失败**
Run: `cargo test -p mem1-core --test dream_summary run_summary`
Expected: FAIL（`run_summary` 未定义）

- [ ] **Step 4: 实现 run_summary（含 Task 4 handler/enqueue 一并写入以保持 imports 全用）** — 追加到 `crates/core/src/dream/summary.rs`：
```rust
// zh()（Task 2 未定义，因彼时无调用者；此处补上）+ SummaryStats（run 统计）。
impl Period {
    fn zh(self) -> &'static str {
        match self {
            Period::Week => "周",
            Period::Month => "月",
        }
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct SummaryStats {
    pub docs: usize,
    pub used: usize,
    pub dropped: usize,
    pub aborted_at_cap: bool,
    pub doc_id: Option<i64>,
}

/// 一次周期回顾 run：窗口内文档紧凑输入 → 单次 LLM roll-up → 落回顾文档 + 回填 report_doc_id + 入队 ingest。
/// 同步上下文（JobRunner worker）调用；async 测试用 spawn_blocking 包裹。label 由前端按本地时区算好传入。
pub fn run_summary(core: &AppCore, period: Period, label: &str) -> Result<SummaryStats> {
    let run_start = crate::jobs::now_ms();
    let run_id = core.db.write(move |c| {
        c.execute("INSERT INTO dream_runs(started_at, status) VALUES (?1, 'running')", [run_start])?;
        Ok(c.last_insert_rowid())
    })?;

    // resolve summary 一次（失败 → failed run，返回 Ok 避免 job 重试刷屏）
    let resolved = {
        let s = core.settings.lock().unwrap();
        router::resolve(&s, core.secrets.as_ref(), LlmTask::Summary)
    };
    let resolved = match resolved {
        Ok(r) => r,
        Err(e) => {
            let j = serde_json::json!({ "error": format!("{e:#}") }).to_string();
            crate::dream::finalize(&core.db, run_id, "failed", j, 0.0)?;
            return Ok(SummaryStats::default());
        }
    };
    let cap = core.settings.lock().unwrap().dream_cost_cap;
    let price = core.settings.lock().unwrap().price_table.get(&resolved.model).cloned();

    let since = run_start - period.days() * 86_400_000;
    let reps = eligible_docs(&core.db, since)?;
    let mut stats = SummaryStats { docs: reps.len(), ..Default::default() };

    // 空窗口：记 ok，无产出。
    if reps.is_empty() {
        crate::dream::finalize(&core.db, run_id, "ok", stats_json(&stats), 0.0)?;
        return Ok(stats);
    }

    let (input, used, dropped, chars) = build_input(&reps);
    stats.used = used;
    stats.dropped = dropped;

    // 前置成本护栏：估费 > cap → 中止，不调用 LLM、不产出文档（est_cost=None 无定价不约束）。
    if let Some(p) = &price {
        let est_cost = (chars as i64 + PROMPT_OVERHEAD) as f64 / 1_000_000.0 * p.prompt_per_1m;
        if est_cost > cap {
            stats.aborted_at_cap = true;
            crate::dream::finalize(&core.db, run_id, "partial", stats_json(&stats), 0.0)?;
            return Ok(stats);
        }
    }

    // 单次 roll-up 调用。
    let prompt = build_prompt(period, dropped, &input);
    let raw = match core.llm.chat_once(
        &resolved,
        "periodic_summary",
        &[ChatMessage { role: "user".into(), content: prompt }],
        Some(4096),
    ) {
        Ok(t) if !t.trim().is_empty() => t,
        Ok(_) => {
            fail_run(&core.db, run_id, "摘要模型返回空内容")?;
            return Ok(stats);
        }
        Err(e) => {
            fail_run(&core.db, run_id, &format!("{e:#}"))?;
            return Ok(stats);
        }
    };

    // 落回顾文档（source='note'；无附件 → ingest stage_parse 直通，同归档会话）。
    let title = format!("{}回顾 · {}", period.zh(), label);
    let body = raw.trim().to_string();
    let doc_id = core.db.write(move |c| {
        let t = crate::jobs::now_ms();
        c.execute(
            "INSERT INTO documents(source, title, text, status, uploaded_at, created_at, updated_at)
             VALUES ('note', ?1, ?2, 'queued', ?3, ?3, ?3)",
            rusqlite::params![title, body, t],
        )?;
        Ok(c.last_insert_rowid())
    })?;
    stats.doc_id = Some(doc_id);

    // 回填 report_doc_id。
    core.db.write(move |c| {
        c.execute("UPDATE dream_runs SET report_doc_id=?2 WHERE id=?1", rusqlite::params![run_id, doc_id])?;
        Ok(())
    })?;

    // 入队 ingest（parse 直通 → chunk/fts/embed/tag/summary）。入队失败仅 warn，run 仍 ok。
    if let Err(e) = crate::jobs::enqueue(&core.db, "ingest", &serde_json::json!({ "doc_id": doc_id })) {
        tracing::warn!(doc_id, "周期回顾入队 ingest 失败（回顾仍可读，暂未进索引）: {e:#}");
    }

    let cost = crate::dream::run_cost(&core.db, run_start, "periodic_summary", &price)?;
    crate::dream::finalize(&core.db, run_id, "ok", stats_json(&stats), cost)?;
    Ok(stats)
}

fn stats_json(s: &SummaryStats) -> String {
    serde_json::json!({
        "docs": s.docs, "used": s.used, "dropped": s.dropped,
        "aborted_at_cap": s.aborted_at_cap, "doc_id": s.doc_id,
    })
    .to_string()
}

fn fail_run(db: &Db, run_id: i64, err: &str) -> Result<()> {
    let j = serde_json::json!({ "error": err }).to_string();
    crate::dream::finalize(db, run_id, "failed", j, 0.0)
}

fn build_prompt(period: Period, dropped: usize, input: &str) -> String {
    let extra = if dropped > 0 {
        format!("\n\n（另有 {dropped} 篇较早资料因篇幅未纳入，可在回顾中提示。）")
    } else {
        String::new()
    };
    format!(
        "下面是我过去一{}里新增的资料清单（每条含标题与摘要或片段）。请用中文写一篇结构化的周期回顾：\
开头一句话总览，然后按主题归纳 3–6 条要点、每条注明涉及的资料标题，结尾给出可跟进的方向。\
只输出回顾正文（Markdown），不要解释或代码块标记。\n\n资料清单：\n{}{}",
        period.zh(),
        input,
        extra
    )
}

/// dream_summary job handler：从 payload 取 period + label，跑 run_summary。
pub fn summary_handler(core: Arc<AppCore>) -> Handler {
    Arc::new(move |_ctx: &JobCtx, job: &Job| {
        let j: SummaryJob = serde_json::from_str(&job.payload)?;
        run_summary(&core, j.period, &j.label)?;
        Ok(())
    })
}

#[derive(Serialize, Deserialize)]
struct SummaryJob {
    period: Period,
    label: String,
}

/// 防重入队（kind='dream_summary'）。返回 job id；已有活跃时 None。
pub fn enqueue_summary(db: &Db, period: Period, label: &str) -> Result<Option<i64>> {
    let active: i64 = db.read(|c| {
        Ok(c.query_row(
            "SELECT count(*) FROM jobs WHERE kind='dream_summary' AND status IN ('queued','running')",
            [],
            |r| r.get(0),
        )?)
    })?;
    if active > 0 {
        return Ok(None);
    }
    let payload = serde_json::json!({ "period": period, "label": label });
    Ok(Some(crate::jobs::enqueue(db, "dream_summary", &payload)?))
}
```

- [ ] **Step 5: 运行确认通过 + clippy**
Run: `cargo test -p mem1-core --test dream_summary && cargo clippy -p mem1-core --all-targets -- -D warnings`
Expected: PASS（含 5 个 run_summary 测试 + Task 2 的 3 个 estimate 测试）；clippy 干净（imports 全部被使用）。

- [ ] **Step 6: 提交**
```bash
git add crates/core/src/dream/summary.rs crates/core/tests/dream_summary.rs
git commit -m "feat(dream): run_summary 编排——前置成本护栏+回顾文档(source=note)+report_doc_id+入队 ingest，FR-404 红线 + handler/enqueue" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 4: 注册 dream_summary handler + 防重入队测试

**Files:** Modify `src-tauri/src/lib.rs`；Test `crates/core/tests/dream_summary.rs`

（handler/enqueue 代码已在 Task 3 Step 4 写入 summary.rs；本任务补注册 + 守卫测试。）

- [ ] **Step 1: 写失败测试** — 追加到 `crates/core/tests/dream_summary.rs`：
```rust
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
```

- [ ] **Step 2: 运行确认通过**（enqueue_summary 已在 Task 3 实装）
Run: `cargo test -p mem1-core --test dream_summary enqueue_summary`
Expected: PASS

- [ ] **Step 3: 注册 handler** — `src-tauri/src/lib.rs` `.setup` 内，`jobs.register("dream", ...)` 之后加：
```rust
                jobs.register("dream_summary", mem1_core::dream::summary::summary_handler(core.clone()));
```

- [ ] **Step 4: 编译**
Run: `cargo check -p mem1`
Expected: 通过

- [ ] **Step 5: 提交**
```bash
git add src-tauri/src/lib.rs crates/core/tests/dream_summary.rs
git commit -m "feat(dream): 注册 dream_summary handler + 防重入队测试" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 5: report::list_summaries（周期回顾历史）

**Files:** Modify `crates/core/src/dream/report.rs`；Test `crates/core/tests/dream_summary.rs`

- [ ] **Step 1: 写失败测试** — 追加到 `crates/core/tests/dream_summary.rs`：
```rust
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
    // run #2：有回顾文档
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
```

- [ ] **Step 2: 运行确认失败**
Run: `cargo test -p mem1-core --test dream_summary list_summaries`
Expected: FAIL（`list_summaries`/`SummaryRow` 未定义）

- [ ] **Step 3: 实现** — 追加到 `crates/core/src/dream/report.rs`：
```rust
#[derive(Debug, Serialize)]
pub struct SummaryRow {
    pub run_id: i64,
    pub doc_id: i64,
    pub title: String,
    pub created_at: i64,
    pub status: String,
    pub cost: Option<f64>,
}

/// 周期回顾历史：dream_runs 中 report_doc_id 非空者，关联回顾文档标题/时间。run_id 降序。
pub fn list_summaries(db: &Db, limit: u32) -> Result<Vec<SummaryRow>> {
    let limit = limit.min(200);
    db.read(move |c| {
        let mut s = c.prepare(
            "SELECT r.id, d.id, d.title, d.created_at, r.status, r.cost_estimate
             FROM dream_runs r JOIN documents d ON d.id = r.report_doc_id
             WHERE r.report_doc_id IS NOT NULL
             ORDER BY r.id DESC LIMIT ?1",
        )?;
        let rows = s
            .query_map([limit], |r| {
                Ok(SummaryRow {
                    run_id: r.get(0)?,
                    doc_id: r.get(1)?,
                    title: r.get(2)?,
                    created_at: r.get(3)?,
                    status: r.get(4)?,
                    cost: r.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    })
}
```

- [ ] **Step 4: 运行确认通过 + clippy**
Run: `cargo test -p mem1-core --test dream_summary && cargo clippy -p mem1-core --all-targets -- -D warnings`
Expected: PASS；clippy 干净

- [ ] **Step 5: 提交**
```bash
git add crates/core/src/dream/report.rs crates/core/tests/dream_summary.rs
git commit -m "feat(dream): report::list_summaries 周期回顾历史（report_doc_id JOIN documents）" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 6: Tauri 命令（summary_estimate/run/list）+ 注册

**Files:** Modify `src-tauri/src/commands_dream.rs`、`src-tauri/src/lib.rs`

- [ ] **Step 1: 加命令** — `src-tauri/src/commands_dream.rs`：把顶部 import 行
```rust
use mem1_core::dream::{self, estimate::DreamEstimate, report::{DocSuggestion, DreamRunRow}};
```
改为
```rust
use mem1_core::dream::summary::{self, Period, SummaryEstimate};
use mem1_core::dream::{self, estimate::DreamEstimate, report::{DocSuggestion, DreamRunRow, SummaryRow}};
```
然后在文件末尾追加：
```rust
/// 周期回顾估费（窗口文档数 + token/费用预估，供确认弹窗）。
#[tauri::command]
pub async fn summary_estimate(state: State<'_, AppState>, period: Period) -> CmdResult<SummaryEstimate> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let s = core.settings.lock().unwrap().clone();
        summary::estimate_summary(&core.db, period, &s)
    })
    .await
    .map_err(err)?
    .map_err(err)
}

/// 入队周期回顾 run（已有活跃 → None）。label 为前端按本地时区算好的日期范围。
#[tauri::command]
pub async fn summary_run(state: State<'_, AppState>, period: Period, label: String) -> CmdResult<Option<i64>> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || summary::enqueue_summary(&core.db, period, &label))
        .await
        .map_err(err)?
        .map_err(err)
}

/// 周期回顾历史（最近 limit 条）。
#[tauri::command]
pub async fn summary_list(state: State<'_, AppState>, limit: u32) -> CmdResult<Vec<SummaryRow>> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || mem1_core::dream::report::list_summaries(&core.db, limit))
        .await
        .map_err(err)?
        .map_err(err)
}
```

- [ ] **Step 2: 注册** — `src-tauri/src/lib.rs` 的 `tauri::generate_handler![...]` 内，`dream_run_detail` 之后加：
```rust
            commands_dream::summary_estimate,
            commands_dream::summary_run,
            commands_dream::summary_list,
```

- [ ] **Step 3: 编译 + clippy**
Run: `cargo check -p mem1 && cargo clippy -p mem1 --all-targets -- -D warnings`
Expected: 通过，零警告

- [ ] **Step 4: 提交**
```bash
git add src-tauri/src/commands_dream.rs src-tauri/src/lib.rs
git commit -m "feat(dream): Tauri 命令 summary_estimate/run/list + 注册" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 7: 前端 API + 类型

**Files:** Modify `ui/src/api/types.ts`、`ui/src/api/commands.ts`

- [ ] **Step 1: 类型** — `ui/src/api/types.ts` 末尾追加：
```ts
// ── Auto-dream SP-2 周期摘要 ────────────────────────────────────────────────
export type Period = "week" | "month";
export interface SummaryEstimate { period: Period; docs: number; est_tokens: number; est_cost: number | null }
export interface SummaryRow {
  run_id: number; doc_id: number; title: string; created_at: number; status: string; cost: number | null;
}
```

- [ ] **Step 2: API** — `ui/src/api/commands.ts`：把 `./types` 的 import 块补上 `Period, SummaryEstimate, SummaryRow`（并入现有 import，按字母序插入，勿新增重复 import 行）；在 `api` 对象的 `dreamRunDetail` 行之后加：
```ts
  summaryEstimate: (period: Period) => invoke<SummaryEstimate>("summary_estimate", { period }),
  summaryRun: (period: Period, label: string) => invoke<number | null>("summary_run", { period, label }),
  summaryList: (limit: number) => invoke<SummaryRow[]>("summary_list", { limit }),
```

- [ ] **Step 3: 校验**
Run: `cd ui ; npx tsc -b ; npm run lint`（PowerShell `;`）
Expected: 无类型错误；eslint 干净；无 `any`

- [ ] **Step 4: 提交**
```bash
git add ui/src/api/types.ts ui/src/api/commands.ts
git commit -m "feat(dream): 前端周期回顾 API + 类型（Period/SummaryEstimate/SummaryRow）" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 8: 整理页加「周期回顾」区

**Files:** Modify `ui/src/pages/Dream.tsx`

- [ ] **Step 1: 改写 Dream.tsx** — 用以下完整内容替换 `ui/src/pages/Dream.tsx`（在 SP-1 基础上加「周期回顾」区：两按钮 + 估费确认 + 历史表）：
```tsx
import { useState } from "react";
import { App as AntApp, Button, Card, Empty, Space, Table, Tag, Typography } from "antd";
import type { ColumnsType } from "antd/es/table";
import { useQuery } from "@tanstack/react-query";
import { useNavigate } from "react-router-dom";
import { isTauri } from "@tauri-apps/api/core";
import { api } from "../api/commands";
import type { DreamRunRow, Period, SummaryEstimate, SummaryRow } from "../api/types";

const IN_TAURI = isTauri();

function fmt(ms: number | null): string {
  return ms != null ? new Date(ms).toLocaleString("zh-CN", { hour12: false }) : "—";
}

// 本地时区算好的日期范围标签（core 无时区信息，故由前端构造）。
function periodLabel(period: Period): string {
  const days = period === "week" ? 7 : 30;
  const end = new Date();
  const start = new Date(end.getTime() - days * 86_400_000);
  const d = (x: Date) => `${x.getMonth() + 1}月${x.getDate()}日`;
  return `${d(start)}~${d(end)}`;
}

export default function Dream() {
  const { message, modal } = AntApp.useApp();
  const nav = useNavigate();
  const [selRun, setSelRun] = useState<number | null>(null);
  const [estimating, setEstimating] = useState(false);
  const [generating, setGenerating] = useState<Period | null>(null);

  const runs = useQuery({
    queryKey: ["dream", "runs"],
    queryFn: () => api.dreamRunsList(50),
    enabled: IN_TAURI,
  });
  const detail = useQuery({
    queryKey: ["dream", "detail", selRun],
    queryFn: () => api.dreamRunDetail(selRun!),
    enabled: IN_TAURI && selRun != null,
  });
  const summaries = useQuery({
    queryKey: ["dream", "summaries"],
    queryFn: () => api.summaryList(50),
    enabled: IN_TAURI,
  });

  const onStart = async () => {
    setEstimating(true);
    let e;
    try {
      e = await api.dreamEstimate();
    } catch (err) {
      message.error(`估算失败：${String(err)}`);
      return;
    } finally {
      setEstimating(false);
    }
    const costText = e.est_cost == null ? "费用未知（模型无定价）" : `~¥${e.est_cost.toFixed(4)}`;
    modal.confirm({
      title: "立即整理",
      content: `将为 ${e.docs} 篇缺口文档补荐标签，预计 ~${e.est_tokens} tokens，${costText}。`,
      okText: "开始",
      cancelText: "取消",
      onOk: async () => {
        try {
          const id = await api.dreamRun();
          message.info(id == null ? "已有整理任务进行中" : "整理已入队（完成后自动刷新）");
        } catch (err) {
          message.error(`整理失败：${String(err)}`);
        }
      },
    });
  };

  const onGenerate = async (period: Period) => {
    setGenerating(period);
    let e: SummaryEstimate;
    try {
      e = await api.summaryEstimate(period);
    } catch (err) {
      message.error(`估算失败：${String(err)}`);
      return;
    } finally {
      setGenerating(null);
    }
    const days = period === "week" ? 7 : 30;
    if (e.docs === 0) {
      message.info(`最近 ${days} 天没有新增资料`);
      return;
    }
    const costText = e.est_cost == null ? "费用未知（模型无定价）" : `~¥${e.est_cost.toFixed(4)}`;
    const label = periodLabel(period);
    modal.confirm({
      title: `生成${period === "week" ? "周" : "月"}回顾`,
      content: `将把最近 ${e.docs} 篇资料浓缩为一篇回顾，预计 ~${e.est_tokens} tokens，${costText}。`,
      okText: "生成",
      cancelText: "取消",
      onOk: async () => {
        try {
          const id = await api.summaryRun(period, label);
          message.info(id == null ? "已有回顾任务进行中" : "回顾已入队（完成后自动刷新）");
        } catch (err) {
          message.error(`生成失败：${String(err)}`);
        }
      },
    });
  };

  if (!IN_TAURI) return <Empty description="浏览器预览模式无后端数据" />;

  const columns: ColumnsType<DreamRunRow> = [
    { title: "时间", dataIndex: "started_at", render: fmt },
    { title: "状态", dataIndex: "status" },
    {
      title: "处理",
      render: (_: unknown, r: DreamRunRow) => {
        try {
          const s = JSON.parse(r.stats || "{}");
          return `${s.processed ?? 0} 篇 / ${s.suggested ?? 0} 建议`;
        } catch {
          return "—";
        }
      },
    },
    { title: "费用", dataIndex: "cost", render: (c: number | null) => (c != null ? `¥${c.toFixed(4)}` : "—") },
    {
      title: "",
      render: (_: unknown, r: DreamRunRow) => (
        <Button type="link" size="small" onClick={() => setSelRun(r.id)}>
          报告
        </Button>
      ),
    },
  ];

  const summaryCols: ColumnsType<SummaryRow> = [
    {
      title: "回顾",
      render: (_: unknown, r: SummaryRow) => (
        <Button type="link" size="small" onClick={() => nav(`/doc/${r.doc_id}`)}>
          {r.title}
        </Button>
      ),
    },
    { title: "时间", dataIndex: "created_at", render: fmt },
    { title: "状态", dataIndex: "status" },
    { title: "费用", dataIndex: "cost", render: (c: number | null) => (c != null ? `¥${c.toFixed(4)}` : "—") },
  ];

  return (
    <Space orientation="vertical" size="middle" style={{ width: "100%" }}>
      <Space wrap>
        <Typography.Title level={4} style={{ margin: 0 }}>
          整理（Auto-dream）
        </Typography.Title>
        <Button type="primary" loading={estimating} onClick={onStart}>
          立即整理
        </Button>
        <Typography.Text type="secondary">为缺口文档补荐标签，确认后生效（不改用户标签）</Typography.Text>
      </Space>

      <Card
        title="周期回顾"
        size="small"
        extra={
          <Space>
            <Button loading={generating === "week"} onClick={() => onGenerate("week")}>
              生成周回顾
            </Button>
            <Button loading={generating === "month"} onClick={() => onGenerate("month")}>
              生成月回顾
            </Button>
          </Space>
        }
      >
        <Typography.Paragraph type="secondary" style={{ marginBottom: 8 }}>
          把最近一周/一月新增的资料浓缩成一篇回顾文档（可被搜索、进图谱）。
        </Typography.Paragraph>
        <Table
          rowKey="run_id"
          size="small"
          loading={summaries.isLoading}
          dataSource={summaries.data ?? []}
          columns={summaryCols}
          pagination={{ pageSize: 5 }}
          locale={{ emptyText: "还没有周期回顾" }}
        />
      </Card>

      <Card title="整理记录" size="small">
        <Table
          rowKey="id"
          size="small"
          loading={runs.isLoading}
          dataSource={runs.data ?? []}
          columns={columns}
          pagination={{ pageSize: 10 }}
        />
      </Card>

      {selRun != null && (
        <Card
          title={`报告 · run #${selRun}：有新建议的文档`}
          size="small"
          extra={
            <Button size="small" onClick={() => setSelRun(null)}>
              关闭
            </Button>
          }
        >
          {(detail.data?.length ?? 0) === 0 ? (
            <Empty description="该 run 无待确认的新建议" />
          ) : (
            <Space orientation="vertical" style={{ width: "100%" }}>
              {detail.data!.map((d) => (
                <Space key={d.doc_id} wrap>
                  <Button type="link" onClick={() => nav(`/doc/${d.doc_id}`)}>
                    {d.title}
                  </Button>
                  {d.tags.map((t) => (
                    <Tag key={t} color="processing">
                      {t}
                    </Tag>
                  ))}
                </Space>
              ))}
            </Space>
          )}
        </Card>
      )}
    </Space>
  );
}
```
（注：`summaries` 查询 key 以 `"dream"` 打头，`jobs:changed` 已失效 `["dream"]`，回顾完成后自动刷新——无需改 events.ts。）

- [ ] **Step 2: 构建 + lint**
Run: `cd ui ; npm run build ; npm run lint`（PowerShell `;`）
Expected: 通过；eslint 干净。无 `any`、无 `direction`，用 `App.useApp()` modal/message、`ColumnsType` 列类型。

- [ ] **Step 3: 提交**
```bash
git add ui/src/pages/Dream.tsx
git commit -m "feat(dream): 整理页加「周期回顾」区（周/月按钮+估费确认+历史表，链接详情页）" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 9: 验收门禁 + 清单

**Files:** Create `docs/auto-dream-sp2-验收清单.md`

- [ ] **Step 1: 全量测试**
Run: `cargo test --workspace`
读取每个测试二进制的 `test result:` 行并求和（doctests 本仓为 0）。
Expected: FAILED=0（新增 dream_summary 套件 9 项）

- [ ] **Step 2: clippy**
Run: `cargo clippy --workspace --all-targets -- -D warnings` → 零警告

- [ ] **Step 3: 前端**
Run: `cd ui ; npm run build ; npm run lint` → 通过 / 干净

- [ ] **Step 4: 写清单** — 创建 `docs/auto-dream-sp2-验收清单.md`，把 `<FILL ...>` 换成实测：
```markdown
# Auto-dream SP-2 周期摘要 验收清单

## 自动化（本次结果）
| 验项 | 命令 | 结论 |
|---|---|---|
| 全量测试 | `cargo test --workspace` | <FILL: ✅ N passed, 0 failed, K ignored> |
| clippy | `cargo clippy --workspace --all-targets -- -D warnings` | <FILL: ✅ 零警告> |
| 前端构建 | `cd ui && npm run build` | <FILL: ✅ 通过> |
| eslint | `cd ui && npm run lint` | <FILL: ✅ 零错误> |

## 核心测试覆盖
- [x] 估费窗口：仅窗口内、有正文、非既有回顾的文档计数（排除窗外/无正文/回顾）
- [x] 估费定价/无定价（summary 绑定模型有价→Some，未知→None）；空窗口→0
- [x] run_summary：生成 source='note' 回顾文档、标题前缀、report_doc_id 回填、ok run、**用户标签集合零变化（FR-404）**、ingest 已入队
- [x] 成本护栏：低 cap → 前置中止（partial、无文档、**无 LLM 调用**）
- [x] 空窗口 → ok run、无产出、无 LLM 调用
- [x] 未配置 Summary → failed run（不刷屏重试）
- [x] 输入超预算 → dropped>0、used+dropped=docs
- [x] enqueue_summary 防重入队（kind='dream_summary'）
- [x] list_summaries 只列 report_doc_id 非空、按 run_id DESC

## 人工冒烟（dev 运行）
- [ ] 整理页「生成周回顾」→ 估费弹窗（资料数/tokens/费用或「费用未知」）→ 确认 → 任务中心可见 → 完成后「周期回顾」表刷新
- [ ] 点回顾标题 → 跳详情页读回顾正文；搜索页能搜到回顾内容（ingest 完成后）
- [ ] 最近窗口无新增资料 → 提示「最近 N 天没有新增资料」，不入队
- [ ] 设置 dream_cost_cap 调低 → 生成在前置预估即中止（partial）
- [ ] 一篇有用户标签的窗口文档：生成回顾前后用户标签不变（FR-404）

记录人：____  日期：2026-06-15  结论：通过 / 不通过
```

- [ ] **Step 5: 提交**
```bash
git add docs/auto-dream-sp2-验收清单.md
git commit -m "docs(dream): Auto-dream SP-2 验收清单" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## 备注：执行后收尾
全部完成且门禁通过 → `superpowers:finishing-a-development-branch`（按既往合并回 master）。后续 SP-3 调度+回滚、SP-4 实体抽取。

## 执行顺序说明（重要）
- `pub mod summary;` 在 Task 2 Step 1 与 summary.rs 同一 commit 加入，保证每个 commit 后 `cargo build -p mem1-core` 通过。Task 1 为纯可见性/签名重构，独立可编译可测。
- Task 3 与 Task 4 的 handler/enqueue 代码在 Task 3 Step 4 一次写入（避免 imports 中途未用触发 clippy）；Task 4 仅做注册 + 守卫测试。
