# Auto-dream SP-1 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax.

**Goal:** 手动「立即整理」触发后台 dream run，对缺口文档（无 confirmed/suggested 标签行）批量 LLM 补荐标签（复用 ai_suggest_tags 建议→确认流，FR-404 天然满足），run 前估费 + 单次上限护栏 + run 中按文档边界兜底中止，结束出报告（整理页）。

**Architecture:** 新模块 `crates/core/src/dream/`（estimate + run_dream + handler/enqueue）；dream run = 后台 job kind `dream`（复用 JobRunner）；从 `pipeline::stage_tag` 提取共用打标逻辑；成本按 `SUM(llm_usage.tokens) × price_table` 计（`cost_estimate` 列恒 NULL）；不新增迁移（复用 dream_runs）；前端 `/dream` 整理页。

**Tech Stack:** Rust 2024 / rusqlite / Tauri 2 / React 19 + AntD v6。

参见设计：`docs/superpowers/specs/2026-06-15-auto-dream-sp1-design.md`。**确认参数**：`dream_cost_cap` 默认 5.0；`LLM_INPUT_CHARS=3000`。

---

## 文件结构
| 动作 | 文件 | 职责 |
|---|---|---|
| 修改 | `crates/core/src/settings.rs` | `dream_cost_cap` 字段 + default |
| 修改 | `crates/core/src/ingest/pipeline.rs` | 提取 `suggest_tags_with_resolved` / `suggest_tags_for_doc`；stage_tag 改调 |
| 新建 | `crates/core/src/dream/{mod,estimate}.rs` | 缺口/估费 + run_dream + handler/enqueue |
| 修改 | `crates/core/src/lib.rs` | `pub mod dream;` |
| 修改 | `src-tauri/src/lib.rs` | 注册 dream handler + 4 命令 |
| 新建 | `src-tauri/src/commands_dream.rs` | dream_estimate/run/list/detail |
| 修改 | `ui/src/api/{commands,types,events}.ts` | API/类型/`["dream"]` 失效 |
| 新建 | `ui/src/pages/Dream.tsx` | 整理页 |
| 修改 | `ui/src/App.tsx` | 路由 + 导航 |
| 新建 | `crates/core/tests/dream.rs` | 引擎/护栏/FR-404/缺口/报告测试 |
| 新建 | `docs/auto-dream-sp1-验收清单.md` | 验收门禁 |

---

## Task 1: settings 加 `dream_cost_cap`

**Files:** Modify `crates/core/src/settings.rs`; Test 同文件 `#[cfg(test)]`

- [ ] **Step 1: 写失败测试** — 在 settings.rs 的 `mod tests` 内追加：
```rust
    #[test]
    fn dream_cost_cap_defaults_and_backfills() {
        assert_eq!(Settings::default().dream_cost_cap, 5.0);
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.json");
        // 旧文件无该字段 → 回填 5.0（字段级 serde default）
        std::fs::write(&p, r#"{ "offline": false }"#).unwrap();
        assert_eq!(Settings::load(&p).unwrap().dream_cost_cap, 5.0);
    }
```

- [ ] **Step 2: 运行确认失败**
Run: `cargo test -p mem1-core --lib settings::tests::dream_cost_cap_defaults_and_backfills`
Expected: FAIL（无 `dream_cost_cap` 字段，编译错误）

- [ ] **Step 3: 实现** — settings.rs：
在 `default_price_table` 附近加：
```rust
fn default_dream_cost_cap() -> f64 { 5.0 }
```
在 `Settings` 结构体 `price_table` 字段后加：
```rust
    /// Auto-dream 单次 run 费用上限（¥，套 price_table 估算口径，非账单）。默认宽松。
    #[serde(default = "default_dream_cost_cap")]
    pub dream_cost_cap: f64,
```
在 `impl Default for Settings` 的 `price_table: default_price_table(),` 后加：
```rust
            dream_cost_cap: default_dream_cost_cap(),
```

- [ ] **Step 4: 运行确认通过 + 回归**
Run: `cargo test -p mem1-core --lib settings`
Expected: PASS（新测试 + 既有 settings 测试全过——struct 级 `#[serde(default)]` + 字段级 default 保证旧文件兼容）

- [ ] **Step 5: 提交**
```bash
git add crates/core/src/settings.rs
git commit -m "feat(dream): settings 加 dream_cost_cap（默认 5.0，字段级 serde default）" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 2: 提取共用打标逻辑（DRY，dream 与 ingest 共用）

**Files:** Modify `crates/core/src/ingest/pipeline.rs`; 回归 `crates/core/tests/ingest_llm_stages.rs`

- [ ] **Step 1: 提取两函数 + stage_tag 改调** — 在 pipeline.rs 中，把 `stage_tag`（现 467-504）替换为：
```rust
/// 用 LLM 为单文档补荐标签（resolve 后的版本，供 dream 批量复用——避免逐文档重复 resolve）。
/// 只 INSERT ai/suggested（FR-104）；返回新增建议数。
pub fn suggest_tags_with_resolved(
    core: &crate::app::AppCore,
    doc_id: i64,
    text: &str,
    resolved: &crate::llm::router::Resolved,
) -> Result<usize> {
    use crate::llm::ChatMessage;
    let prompt = format!(
        "从以下内容提取最多 5 个中文主题标签（每个 2~6 个字），只输出 JSON 字符串数组，\
不要任何解释或代码块标记。\n\n内容：\n{}",
        head_chars(text, LLM_INPUT_CHARS)
    );
    let raw = core.llm.chat_once(
        resolved, "tagging",
        &[ChatMessage { role: "user".into(), content: prompt }],
        Some(2048),
    )?;
    let names = parse_tag_array(&raw).ok_or_else(|| {
        if raw.trim().is_empty() {
            anyhow::anyhow!(
                "标签模型返回空内容（多为推理型模型在 max_tokens 内未产出正文，\
                 或该模型不支持非流式输出）——可在设置改用非推理模型"
            )
        } else {
            anyhow::anyhow!("标签解析失败，模型输出: {}", head_chars(&raw, 120))
        }
    })?;
    anyhow::ensure!(!names.is_empty(), "模型未给出任何标签");
    let added = crate::db::tags::ai_suggest_tags(&core.db, doc_id, &names)?;
    Ok(added)
}

/// 单文档打标（含 resolve）——ingest 用。
pub fn suggest_tags_for_doc(core: &crate::app::AppCore, doc_id: i64, text: &str) -> Result<usize> {
    use crate::llm::{router, LlmTask};
    let resolved = {
        let settings = core.settings.lock().unwrap();
        router::resolve(&settings, core.secrets.as_ref(), LlmTask::Tagging)?
    };
    suggest_tags_with_resolved(core, doc_id, text, &resolved)
}

fn stage_tag(core: &crate::app::AppCore, doc_id: i64, text: &str) -> Result<()> {
    suggest_tags_for_doc(core, doc_id, text)?;
    Ok(())
}
```
（删去原 stage_tag 体内重复代码；`parse_tag_array`、`head_chars`、`LLM_INPUT_CHARS` 仍在本文件，无需改可见性。）

- [ ] **Step 2: 运行回归**
Run: `cargo test -p mem1-core --test ingest_llm_stages && cargo clippy -p mem1-core --all-targets -- -D warnings`
Expected: PASS（tag/summary 阶段行为不变——提取等价重构）；clippy 干净

- [ ] **Step 3: 提交**
```bash
git add crates/core/src/ingest/pipeline.rs
git commit -m "refactor(dream): 提取 suggest_tags_with_resolved/for_doc，stage_tag 改调（dream 复用）" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 3: dream 缺口与估费（`dream/estimate.rs`）

**Files:** Create `crates/core/src/dream/{mod,estimate}.rs`; Modify `crates/core/src/lib.rs`; Test `crates/core/tests/dream.rs`

- [ ] **Step 1: 挂模块骨架** — `crates/core/src/lib.rs` 加 `pub mod dream;`（`pub mod delete;` 附近）。
`crates/core/src/dream/mod.rs`：
```rust
//! Auto-dream SP-1：手动 dream run = 对缺口文档批量补荐标签（复用 ai_suggest_tags），
//! 成本护栏（估费 + 单次上限 + run 中边界兜底）+ 报告（dream_runs）。FR-404 天然满足。
pub mod estimate;
```
`crates/core/src/dream/estimate.rs`：
```rust
use crate::db::Db;
use crate::settings::Settings;
use anyhow::Result;
use serde::Serialize;

#[derive(Debug, Serialize, PartialEq)]
pub struct DreamEstimate {
    pub docs: i64,
    pub est_tokens: i64,
    pub est_cost: Option<f64>,
}

/// 缺口文档：有正文且无 confirmed/suggested 标签行（rejected-only 仍纳入）。
pub fn eligible_doc_ids(db: &Db) -> Result<Vec<i64>> {
    db.read(|c| {
        let mut s = c.prepare(
            "SELECT id FROM documents d WHERE d.text IS NOT NULL
             AND NOT EXISTS (SELECT 1 FROM doc_tags dt
                             WHERE dt.doc_id = d.id AND dt.status IN ('confirmed','suggested'))
             ORDER BY id",
        )?;
        let v = s.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<i64>>>()?;
        Ok(v)
    })
}

const LLM_INPUT_CHARS: i64 = 3_000;
const PROMPT_OVERHEAD: i64 = 40;

/// 估费：缺口文档数、输入 token 估（min(字符数,3000)+提示开销，中文~1char/token）、费用（无定价→None）。
pub fn estimate(db: &Db, settings: &Settings) -> Result<DreamEstimate> {
    let (docs, est_tokens): (i64, i64) = db.read(|c| {
        Ok(c.query_row(
            "SELECT count(*), COALESCE(SUM(MIN(length(text), ?1) + ?2), 0)
             FROM documents d WHERE d.text IS NOT NULL
             AND NOT EXISTS (SELECT 1 FROM doc_tags dt
                             WHERE dt.doc_id = d.id AND dt.status IN ('confirmed','suggested'))",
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
    Ok(DreamEstimate { docs, est_tokens, est_cost })
}
```

- [ ] **Step 2: 写失败测试** — `crates/core/tests/dream.rs`（新建，先放估费测试 + 共用 helper）：
```rust
use mem1_core::db::Db;
use mem1_core::dream::estimate;
use mem1_core::settings::{ModelBinding, Price, Settings};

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
    seed(&db, "无正文", None); // 跳过
    let ids = estimate::eligible_doc_ids(&db).unwrap();
    assert!(ids.contains(&gap) && ids.contains(&rejected), "缺口与 rejected-only 应纳入: {ids:?}");
    assert!(!ids.contains(&confirmed) && !ids.contains(&suggested), "已确认/待确认应排除");
    assert_eq!(ids.len(), 2);
}

#[test]
fn estimate_counts_tokens_and_prices_when_model_known() {
    let (_d, db) = open();
    seed(&db, "a", Some(&"字".repeat(100)));
    seed(&db, "b", Some(&"字".repeat(5000))); // 截到 3000
    let mut s = Settings::default();
    s.task_models.tagging = Some(ModelBinding { provider: "p".into(), model: "m".into() });
    s.price_table.insert("m".into(), Price { prompt_per_1m: 1000.0, completion_per_1m: 0.0 });
    let e = estimate::estimate(&db, &s).unwrap();
    assert_eq!(e.docs, 2);
    assert_eq!(e.est_tokens, (100 + 40) + (3000 + 40)); // 3180
    assert_eq!(e.est_cost, Some(3180.0 / 1_000_000.0 * 1000.0));
    // 模型无定价 → None
    let mut s2 = Settings::default();
    s2.task_models.tagging = Some(ModelBinding { provider: "p".into(), model: "未知".into() });
    assert_eq!(estimate::estimate(&db, &s2).unwrap().est_cost, None);
}
```

- [ ] **Step 3: 运行确认通过**
Run: `cargo test -p mem1-core --test dream`
Expected: PASS（estimate 已在 Step 1 实装；2 项）。若编译失败按报错修。

- [ ] **Step 4: clippy + 提交**
Run: `cargo clippy -p mem1-core --all-targets -- -D warnings`（干净）
```bash
git add crates/core/src/lib.rs crates/core/src/dream/mod.rs crates/core/src/dream/estimate.rs crates/core/tests/dream.rs
git commit -m "feat(dream): 缺口文档筛选 + 估费（tokens×price_table）" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 4: dream 编排 run_dream（含成本护栏 + FR-404）

**Files:** Modify `crates/core/src/dream/mod.rs`; Test `crates/core/tests/dream.rs`

- [ ] **Step 1: 写失败测试（mock LLM，镜像 ingest_llm_stages 套路）** — 追加到 `crates/core/tests/dream.rs`：
```rust
use mem1_core::app::{AppCore, InitOptions};
use mem1_core::secrets::MemorySecretStore;
use mem1_core::settings::ProviderConfig;
use std::sync::Arc;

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
    // 给 tagged 一个用户确认标签（应零变化）
    add_tag(&core.db, tagged, 9, "user", "confirmed");
    let before = user_tag_pairs(&core.db);

    let stats = mem1_core::dream::run_dream(&core).unwrap();
    assert_eq!(stats.processed, 1, "只处理缺口文档");
    assert_eq!(stats.docs_with_suggestions, 1);
    assert!(stats.suggested >= 1);
    // gap 文档得到 ai/suggested
    assert_eq!(count(&core.db,
        &format!("SELECT count(*) FROM doc_tags WHERE doc_id={gap} AND origin='ai' AND status='suggested'")), 2);
    // 已治理文档不动
    assert_eq!(count(&core.db,
        &format!("SELECT count(*) FROM doc_tags WHERE doc_id={tagged} AND origin='ai'")), 0);
    // FR-404 红线：用户标签集合零变化
    assert_eq!(user_tag_pairs(&core.db), before, "用户标签集合必须零变化（FR-404）");
    // 记录一条 ok 的 dream_run
    assert_eq!(count(&core.db, "SELECT count(*) FROM dream_runs WHERE status='ok'"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn run_dream_aborts_at_cost_cap() {
    let (_d, core, _s) = dream_env(r#"["标签"]"#, 1).await;
    seed(&core.db, "d1", Some("正文")); seed(&core.db, "d2", Some("正文"));
    {
        let mut s = core.settings.lock().unwrap();
        s.price_table.insert("m".into(), Price { prompt_per_1m: 1000.0, completion_per_1m: 0.0 });
        s.dream_cost_cap = 0.0; // 任何花费即超限
    }
    let stats = mem1_core::dream::run_dream(&core).unwrap();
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
    seed(&core.db, "d", Some("正文")); // 缺口存在但未绑定 tagging 模型
    let stats = mem1_core::dream::run_dream(&core).unwrap(); // 不报错：记 failed run
    assert_eq!(stats.processed, 0);
    assert_eq!(count(&core.db, "SELECT count(*) FROM dream_runs WHERE status='failed'"), 1);
}
```

- [ ] **Step 2: 运行确认失败**
Run: `cargo test -p mem1-core --test dream run_dream`
Expected: FAIL（`run_dream`/`DreamStats` 未定义）

- [ ] **Step 3: 实现 run_dream** — `crates/core/src/dream/mod.rs` 追加：
```rust
use crate::app::AppCore;
use crate::db::Db;
use crate::llm::{router, LlmTask};
use crate::settings::Price;
use anyhow::Result;

#[derive(Debug, Default, PartialEq)]
pub struct DreamStats {
    pub processed: usize,
    pub suggested: usize,
    pub docs_with_suggestions: usize,
    pub aborted_at_cap: bool,
}

/// 累计本 run 实际成本：SUM(tokens since run_start, task='tagging') × price。price=None → 0（无定价不约束）。
fn run_cost(db: &Db, run_start: i64, price: &Option<Price>) -> Result<f64> {
    let Some(p) = price else { return Ok(0.0) };
    let (pt, ct): (i64, i64) = db.read(move |c| {
        Ok(c.query_row(
            "SELECT COALESCE(SUM(prompt_tokens),0), COALESCE(SUM(completion_tokens),0)
             FROM llm_usage WHERE ts >= ?1 AND task='tagging'",
            [run_start], |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    })?;
    Ok(pt as f64 / 1_000_000.0 * p.prompt_per_1m + ct as f64 / 1_000_000.0 * p.completion_per_1m)
}

fn finalize(db: &Db, run_id: i64, status: &str, stats_json: String, cost: f64) -> Result<()> {
    let status = status.to_string();
    db.write(move |c| {
        c.execute(
            "UPDATE dream_runs SET finished_at=?2, status=?3, stats=?4, cost_estimate=?5 WHERE id=?1",
            rusqlite::params![run_id, crate::jobs::now_ms(), status, stats_json, cost],
        )?;
        Ok(())
    })
}

/// 一次 dream run：缺口文档批量补荐标签，成本护栏边界兜底，记录 dream_runs。
pub fn run_dream(core: &AppCore) -> Result<DreamStats> {
    let run_start = crate::jobs::now_ms();
    let run_id = core.db.write(move |c| {
        c.execute("INSERT INTO dream_runs(started_at, status) VALUES (?1, 'running')", [run_start])?;
        Ok(c.last_insert_rowid())
    })?;

    // resolve tagging 一次（失败 → 记 failed run，返回 Ok 避免 job 重试刷屏）
    let resolved = {
        let s = core.settings.lock().unwrap();
        router::resolve(&s, core.secrets.as_ref(), LlmTask::Tagging)
    };
    let resolved = match resolved {
        Ok(r) => r,
        Err(e) => {
            let j = serde_json::json!({ "error": format!("{e:#}") }).to_string();
            finalize(&core.db, run_id, "failed", j, 0.0)?;
            return Ok(DreamStats::default());
        }
    };
    let cap = core.settings.lock().unwrap().dream_cost_cap;
    let price = core.settings.lock().unwrap().price_table.get(&resolved.model).cloned();

    let ids = crate::dream::estimate::eligible_doc_ids(&core.db)?;
    let mut stats = DreamStats::default();
    for id in ids {
        let text: Option<String> = core.db.read(move |c| {
            use rusqlite::OptionalExtension;
            Ok(c.query_row("SELECT text FROM documents WHERE id=?1", [id], |r| r.get(0)).optional()?)
        })?;
        let Some(text) = text else { continue };
        stats.processed += 1;
        match crate::ingest::pipeline::suggest_tags_with_resolved(core, id, &text, &resolved) {
            Ok(added) => {
                stats.suggested += added;
                if added > 0 { stats.docs_with_suggestions += 1; }
            }
            Err(e) => tracing::warn!(doc_id = id, "dream 打标失败（跳过）: {e:#}"),
        }
        if run_cost(&core.db, run_start, &price)? > cap {
            stats.aborted_at_cap = true;
            break;
        }
    }

    let cost = run_cost(&core.db, run_start, &price)?;
    let stats_json = serde_json::json!({
        "processed": stats.processed, "suggested": stats.suggested,
        "docs_with_suggestions": stats.docs_with_suggestions, "aborted_at_cap": stats.aborted_at_cap,
    }).to_string();
    let status = if stats.aborted_at_cap { "partial" } else { "ok" };
    finalize(&core.db, run_id, status, stats_json, cost)?;
    Ok(stats)
}
```
（`mod.rs` 顶部确保 `pub mod estimate;` 已在 Task 3。）

- [ ] **Step 4: 运行确认通过 + clippy**
Run: `cargo test -p mem1-core --test dream && cargo clippy -p mem1-core --all-targets -- -D warnings`
Expected: PASS（含三 run_dream 测试）；clippy 干净

- [ ] **Step 5: 提交**
```bash
git add crates/core/src/dream/mod.rs crates/core/tests/dream.rs
git commit -m "feat(dream): run_dream 编排——缺口补荐+成本护栏边界中止+dream_runs，FR-404 红线测试" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 5: dream 后台 job + 防重入队 + 注册

**Files:** Modify `crates/core/src/dream/mod.rs`, `src-tauri/src/lib.rs`; Test `crates/core/tests/dream.rs`

- [ ] **Step 1: 写失败测试** — 追加到 `crates/core/tests/dream.rs`：
```rust
#[test]
fn enqueue_dream_guards_reentry() {
    let (_d, db) = open();
    assert!(mem1_core::dream::enqueue_dream(&db).unwrap().is_some(), "首次入队");
    assert!(mem1_core::dream::enqueue_dream(&db).unwrap().is_none(), "活跃任务在时不重复入队");
}
```

- [ ] **Step 2: 运行确认失败**
Run: `cargo test -p mem1-core --test dream enqueue_dream`
Expected: FAIL（未定义）

- [ ] **Step 3: 实现 handler + enqueue** — `crates/core/src/dream/mod.rs` 追加（顶部加 `use crate::jobs::runner::{Handler, JobCtx}; use crate::jobs::Job; use std::sync::Arc;`）：
```rust
pub fn dream_handler(core: Arc<AppCore>) -> Handler {
    Arc::new(move |_ctx: &JobCtx, _job: &Job| {
        run_dream(&core)?;
        Ok(())
    })
}

pub fn enqueue_dream(db: &Db) -> Result<Option<i64>> {
    let active: i64 = db.read(|c| {
        Ok(c.query_row(
            "SELECT count(*) FROM jobs WHERE kind='dream' AND status IN ('queued','running')",
            [], |r| r.get(0),
        )?)
    })?;
    if active > 0 {
        return Ok(None);
    }
    Ok(Some(crate::jobs::enqueue(db, "dream", &serde_json::json!({}))?))
}
```

- [ ] **Step 4: 注册 handler** — `src-tauri/src/lib.rs` `.setup` 内，`jobs.register("graph_build", ...)` 之后加：
```rust
                jobs.register("dream", mem1_core::dream::dream_handler(core.clone()));
```

- [ ] **Step 5: 运行确认通过 + 编译**
Run: `cargo test -p mem1-core --test dream && cargo check -p mem1 && cargo clippy -p mem1-core --all-targets -- -D warnings`
Expected: PASS；mem1 编译；clippy 干净

- [ ] **Step 6: 提交**
```bash
git add crates/core/src/dream/mod.rs src-tauri/src/lib.rs
git commit -m "feat(dream): dream 后台 job handler + 防重入队 + 注册" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 6: Tauri 命令（estimate/run/list/detail）+ 注册

**Files:** Create `src-tauri/src/commands_dream.rs`; Modify `src-tauri/src/lib.rs`

- [ ] **Step 1: 写命令** — `src-tauri/src/commands_dream.rs`：
```rust
use crate::AppState;
use mem1_core::dream::{self, estimate::DreamEstimate};
use serde::Serialize;
use tauri::State;

type CmdResult<T> = Result<T, String>;
fn err(e: impl std::fmt::Display) -> String { format!("{e:#}") }

#[derive(Serialize)]
pub struct DreamRunRow {
    pub id: i64, pub started_at: i64, pub finished_at: Option<i64>,
    pub status: String, pub stats: Option<String>, pub cost: Option<f64>,
}
#[derive(Serialize)]
pub struct DocSuggestion { pub doc_id: i64, pub title: String, pub tags: Vec<String> }

/// 估费（缺口数 + token/费用预估，供确认弹窗）。
#[tauri::command]
pub async fn dream_estimate(state: State<'_, AppState>) -> CmdResult<DreamEstimate> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let s = core.settings.lock().unwrap().clone();
        dream::estimate::estimate(&core.db, &s)
    }).await.map_err(err)?.map_err(err)
}

/// 入队 dream run（已有活跃 → None）。
#[tauri::command]
pub async fn dream_run(state: State<'_, AppState>) -> CmdResult<Option<i64>> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || dream::enqueue_dream(&core.db))
        .await.map_err(err)?.map_err(err)
}

/// run 历史（最近 limit 条）。
#[tauri::command]
pub async fn dream_runs_list(state: State<'_, AppState>, limit: u32) -> CmdResult<Vec<DreamRunRow>> {
    let core = state.core.clone();
    let limit = limit.min(200);
    core.db.read(move |c| {
        let mut s = c.prepare(
            "SELECT id, started_at, finished_at, status, stats, cost_estimate
             FROM dream_runs ORDER BY id DESC LIMIT ?1")?;
        let rows = s.query_map([limit], |r| Ok(DreamRunRow {
            id: r.get(0)?, started_at: r.get(1)?, finished_at: r.get(2)?,
            status: r.get(3)?, stats: r.get(4)?, cost: r.get(5)?,
        }))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }).map_err(err)
}

/// 某 run 期间产生、仍待确认的新建议（按 created_at 时间窗 + suggested）。
#[tauri::command]
pub async fn dream_run_detail(state: State<'_, AppState>, run_id: i64) -> CmdResult<Vec<DocSuggestion>> {
    let core = state.core.clone();
    core.db.read(move |c| {
        let started: i64 = c.query_row("SELECT started_at FROM dream_runs WHERE id=?1", [run_id], |r| r.get(0))?;
        let mut s = c.prepare(
            "SELECT d.id, d.title,
                    (SELECT group_concat(t.name) FROM doc_tags dt JOIN tags t ON t.id=dt.tag_id
                     WHERE dt.doc_id=d.id AND dt.origin='ai' AND dt.status='suggested' AND dt.created_at >= ?1)
             FROM documents d
             WHERE EXISTS (SELECT 1 FROM doc_tags dt WHERE dt.doc_id=d.id
                           AND dt.origin='ai' AND dt.status='suggested' AND dt.created_at >= ?1)
             ORDER BY d.id")?;
        let rows = s.query_map([started], |r| {
            let names: Option<String> = r.get(2)?;
            Ok(DocSuggestion {
                doc_id: r.get(0)?, title: r.get(1)?,
                tags: names.map(|n| n.split(',').map(str::to_string).collect()).unwrap_or_default(),
            })
        })?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }).map_err(err)
}
```

- [ ] **Step 2: 挂模块 + 注册** — `src-tauri/src/lib.rs`：加 `mod commands_dream;`；generate_handler 加：
```rust
            commands_dream::dream_estimate,
            commands_dream::dream_run,
            commands_dream::dream_runs_list,
            commands_dream::dream_run_detail,
```

- [ ] **Step 3: 编译 + clippy**
Run: `cargo check -p mem1 && cargo clippy -p mem1 --all-targets -- -D warnings`
Expected: 通过，零警告

- [ ] **Step 4: 提交**
```bash
git add src-tauri/src/commands_dream.rs src-tauri/src/lib.rs
git commit -m "feat(dream): Tauri 命令 dream_estimate/run/list/detail + 注册" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 7: 前端 API + 类型 + 事件失效

**Files:** Modify `ui/src/api/{types,commands,events}.ts`

- [ ] **Step 1: 类型** — `ui/src/api/types.ts` 末尾追加：
```ts
// ── Auto-dream ────────────────────────────────────────────────────────────
export interface DreamEstimate { docs: number; est_tokens: number; est_cost: number | null }
export interface DreamRunRow {
  id: number; started_at: number; finished_at: number | null;
  status: string; stats: string | null; cost: number | null;
}
export interface DocSuggestion { doc_id: number; title: string; tags: string[] }
```

- [ ] **Step 2: API** — `ui/src/api/commands.ts`：import 追加 `DreamEstimate, DreamRunRow, DocSuggestion`；`api` 加：
```ts
  dreamEstimate: () => invoke<DreamEstimate>("dream_estimate"),
  dreamRun: () => invoke<number | null>("dream_run"),
  dreamRunsList: (limit: number) => invoke<DreamRunRow[]>("dream_runs_list", { limit }),
  dreamRunDetail: (runId: number) => invoke<DocSuggestion[]>("dream_run_detail", { runId }),
```

- [ ] **Step 3: 事件失效** — `ui/src/api/events.ts` 的 `jobs:changed` 监听内加：
```ts
    qc.invalidateQueries({ queryKey: ["dream"] });
```

- [ ] **Step 4: 校验**
Run: `cd ui && npx tsc -b && npm run lint`
Expected: 无类型错误；eslint 干净

- [ ] **Step 5: 提交**
```bash
git add ui/src/api/types.ts ui/src/api/commands.ts ui/src/api/events.ts
git commit -m "feat(dream): 前端 dream API + 类型 + jobs 事件失效 dream 查询" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 8: 整理页 + 路由 + 导航

**Files:** Create `ui/src/pages/Dream.tsx`; Modify `ui/src/App.tsx`

- [ ] **Step 1: 写整理页** — `ui/src/pages/Dream.tsx`：
```tsx
import { useState } from "react";
import { App as AntApp, Button, Card, Empty, Space, Table, Tag, Typography } from "antd";
import { useQuery } from "@tanstack/react-query";
import { useNavigate } from "react-router-dom";
import { isTauri } from "@tauri-apps/api/core";
import { api } from "../api/commands";
import type { DreamRunRow } from "../api/types";

const IN_TAURI = isTauri();

function fmt(ms: number | null): string {
  return ms != null ? new Date(ms).toLocaleString("zh-CN", { hour12: false }) : "—";
}

export default function Dream() {
  const { message, modal } = AntApp.useApp();
  const nav = useNavigate();
  const [selRun, setSelRun] = useState<number | null>(null);
  const [estimating, setEstimating] = useState(false);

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

  if (!IN_TAURI) return <Empty description="浏览器预览模式无后端数据" />;

  const columns = [
    { title: "时间", dataIndex: "started_at", render: fmt },
    { title: "状态", dataIndex: "status" },
    { title: "处理", render: (_: unknown, r: DreamRunRow) => {
        try { const s = JSON.parse(r.stats || "{}"); return `${s.processed ?? 0} 篇 / ${s.suggested ?? 0} 建议`; }
        catch { return "—"; } } },
    { title: "费用", dataIndex: "cost", render: (c: number | null) => c != null ? `¥${c.toFixed(4)}` : "—" },
    { title: "", render: (_: unknown, r: DreamRunRow) => <Button type="link" size="small" onClick={() => setSelRun(r.id)}>报告</Button> },
  ];

  return (
    <Space orientation="vertical" size="middle" style={{ width: "100%" }}>
      <Space wrap>
        <Typography.Title level={4} style={{ margin: 0 }}>整理（Auto-dream）</Typography.Title>
        <Button type="primary" loading={estimating} onClick={onStart}>立即整理</Button>
        <Typography.Text type="secondary">为缺口文档补荐标签，确认后生效（不改用户标签）</Typography.Text>
      </Space>
      <Card title="整理记录" size="small">
        <Table rowKey="id" size="small" loading={runs.isLoading}
               dataSource={runs.data ?? []} columns={columns} pagination={{ pageSize: 10 }} />
      </Card>
      {selRun != null && (
        <Card title={`报告 · run #${selRun}：有新建议的文档`} size="small"
              extra={<Button size="small" onClick={() => setSelRun(null)}>关闭</Button>}>
          {(detail.data?.length ?? 0) === 0 ? (
            <Empty description="该 run 无待确认的新建议" />
          ) : (
            <Space orientation="vertical" style={{ width: "100%" }}>
              {detail.data!.map((d) => (
                <Space key={d.doc_id} wrap>
                  <Button type="link" onClick={() => nav(`/doc/${d.doc_id}`)}>{d.title}</Button>
                  {d.tags.map((t) => <Tag key={t} color="processing">{t}</Tag>)}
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

- [ ] **Step 2: 路由 + 导航** — `ui/src/App.tsx`：
- icons import 加 `ThunderboltOutlined`。
- `import DreamPage from "./pages/Dream";`
- Menu items 在「图谱」后加：`{ key: "/dream", icon: <ThunderboltOutlined />, label: "整理" },`
- Routes 加：`<Route path="/dream" element={<DreamPage />} />`

- [ ] **Step 3: 构建 + lint**
Run: `cd ui && npm run build && npm run lint`
Expected: 通过；eslint 干净。无 `any`、无 `direction`。

- [ ] **Step 4: 提交**
```bash
git add ui/src/pages/Dream.tsx ui/src/App.tsx
git commit -m "feat(dream): 整理页（立即整理+估费确认弹窗+历史+报告）+ 路由 + 导航" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 9: 验收门禁 + 清单

**Files:** Create `docs/auto-dream-sp1-验收清单.md`

- [ ] **Step 1: 全量测试**
Run: `cargo test --workspace`
取权威数：`cargo test --workspace 2>&1 | grep -E "test result:" | awk '{p+=$4;f+=$6} END{print "PASSED="p" FAILED="f}'`
Expected: FAILED=0（新增 dream 套件）

- [ ] **Step 2: clippy**
Run: `cargo clippy --workspace --all-targets -- -D warnings` → 零警告

- [ ] **Step 3: 前端**
Run: `cd ui && npm run build && npm run lint` → 通过 / 干净

- [ ] **Step 4: 写清单** — `docs/auto-dream-sp1-验收清单.md`（FILL 实测）：
```markdown
# Auto-dream SP-1 验收清单

## 自动化（本次结果）
| 验项 | 命令 | 结论 |
|---|---|---|
| 全量测试 | `cargo test --workspace` | <FILL: ✅ N passed, 0 failed, 1 ignored> |
| clippy | `cargo clippy --workspace --all-targets -- -D warnings` | <FILL: ✅ 零警告> |
| 前端构建 | `cd ui && npm run build` | <FILL: ✅ 通过> |
| eslint | `cd ui && npm run lint` | <FILL: ✅ 零错误> |

## 核心测试覆盖
- [x] 缺口筛选（纳入 gap/rejected-only，排除 confirmed/suggested、无正文）
- [x] 估费（tokens 计数 + 定价/无定价）
- [x] run_dream：缺口文档得 suggested、已治理不动、**用户标签集合零变化（FR-404）**、记 ok run
- [x] 成本护栏：低 cap → 边界中止（partial/aborted_at_cap）
- [x] 未配置打标 → 记 failed run（不刷屏重试）
- [x] enqueue_dream 防重入队

## 人工冒烟（dev 运行）
- [ ] 整理页「立即整理」→ 估费弹窗（缺口数/tokens/费用或「费用未知」）→ 确认 → 任务中心可见 → 完成后记录刷新
- [ ] 报告列「有新建议的文档」→ 点击跳详情页 → 既有流确认建议
- [ ] 设置 dream_cost_cap 调低 → 整理在边界中止（partial）
- [ ] 一篇有用户标签的文档：整理前后用户标签不变（FR-404）

记录人：____  日期：2026-06-15  结论：通过 / 不通过
```

- [ ] **Step 5: 提交**
```bash
git add docs/auto-dream-sp1-验收清单.md
git commit -m "docs(dream): Auto-dream SP-1 验收清单" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## 备注：执行后收尾
全部完成且门禁通过 → `superpowers:finishing-a-development-branch`（按既往合并回 master）。后续 SP-2 周期摘要、SP-3 调度+回滚、SP-4 实体抽取。
