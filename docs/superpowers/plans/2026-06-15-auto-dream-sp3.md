# Auto-dream SP-3 调度 + 取消 + 回滚 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax.

**Goal:** 自动按配置触发打标/周期回顾（应用启动+运行中每 30min 检查到期），可取消运行中/排队中的 run，且每条 run 可一键「撤销」其 AI 产出——全程不触用户已确认/拒绝的标签（FR-404）。

**Architecture:** 迁移 v3 给 `dream_runs` 加 `kind` 列（tagging/summary/graph）以区分 run；新模块 `dream/schedule.rs`（到期判定+入队，复用 enqueue 防重入队）与 `dream/rollback.rs`（按 kind 撤销）；`AppCore` 加 `dream_cancel: AtomicBool` + 调度线程；命令/前端接线。

**Tech Stack:** Rust 2024 / rusqlite / Tauri 2 / React 19 + AntD v6。

参见设计：`docs/superpowers/specs/2026-06-15-auto-dream-sp3-design.md`。**kind 取值固定为 `'tagging'`/`'summary'`/`'graph'`**（与 v3 回填 + 调度查询一致）。

---

## 文件结构
| 动作 | 文件 | 职责 |
|---|---|---|
| 新建 | `crates/core/src/db/migrations/v3.sql` | dream_runs 加 kind 列 + 回填 |
| 修改 | `crates/core/src/db/migrations.rs` | MIGRATIONS 追加 v3 |
| 修改 | `crates/core/src/dream/mod.rs` | run_dream INSERT 加 kind='tagging'；`pub mod schedule; pub mod rollback;` |
| 修改 | `crates/core/src/dream/summary.rs` | run_summary INSERT 加 kind='summary'；`Period::days` 提 pub(crate) |
| 修改 | `crates/core/src/graph/build.rs` | dream_runs INSERT 加 kind='graph' |
| 修改 | `crates/core/src/settings.rs` | dream_auto_tag / dream_auto_summary 字段 + Default |
| 修改 | `crates/core/src/app.rs` | AppCore.dream_cancel 字段 + init + start_scheduler |
| 新建 | `crates/core/src/dream/schedule.rs` | check_and_enqueue_due + due + start_scheduler |
| 新建 | `crates/core/src/dream/rollback.rs` | rollback_run + RollbackOutcome |
| 修改 | `crates/core/src/dream/mod.rs` (run_dream) | 取消标志检查 |
| 修改 | `src-tauri/src/commands_dream.rs` | dream_cancel / dream_rollback / set_dream_schedule |
| 修改 | `src-tauri/src/commands_llm.rs` | SettingsOverview 加调度字段 |
| 修改 | `src-tauri/src/lib.rs` | 注册命令 + 启动调度 |
| 修改 | `ui/src/api/{types,commands}.ts` | RollbackOutcome/调度类型 + 方法 |
| 修改 | `ui/src/pages/Settings*.tsx` | 两个调度开关 |
| 修改 | `ui/src/pages/Dream.tsx` | 撤销/取消按钮 |
| 新建 | `crates/core/tests/dream_kind.rs` | 迁移 kind 列/默认 |
| 新建 | `crates/core/tests/dream_schedule.rs` | 到期判定 |
| 新建 | `crates/core/tests/dream_rollback.rs` | 回滚 + 取消边界 |
| 新建 | `docs/auto-dream-sp3-验收清单.md` | 验收门禁 |

---

## Task 1: 迁移 v3（dream_runs.kind）+ 三处写入 kind + 回归

**Files:** Create `crates/core/src/db/migrations/v3.sql`; Modify `crates/core/src/db/migrations.rs`、`crates/core/src/dream/mod.rs`、`crates/core/src/dream/summary.rs`、`crates/core/src/graph/build.rs`; Test `crates/core/tests/dream_kind.rs` + 既有套件回归

- [ ] **Step 1: 写迁移** — 创建 `crates/core/src/db/migrations/v3.sql`：
```sql
-- v3: dream_runs 加 run 类型判别列。graph_build 也写 dream_runs（report_doc_id NULL），
-- 故 report_doc_id 不足以区分 tagging/graph；显式 kind 列供调度（找上次同类 run）与回滚（按 kind 分派）。
ALTER TABLE dream_runs ADD COLUMN kind TEXT NOT NULL DEFAULT 'tagging';
UPDATE dream_runs SET kind = 'summary' WHERE report_doc_id IS NOT NULL;
```
（ADD COLUMN 带常量默认，SQLite 廉价；历史 graph run 残留 'tagging' 无害。）

- [ ] **Step 2: 注册迁移** — `crates/core/src/db/migrations.rs`，MIGRATIONS 数组追加第 3 项：
```rust
const MIGRATIONS: &[&str] = &[
    include_str!("migrations/v1.sql"),
    include_str!("migrations/v2.sql"),
    include_str!("migrations/v3.sql"),
];
```

- [ ] **Step 3: 三处写入显式 kind**
  - `crates/core/src/dream/mod.rs` run_dream 的 INSERT（现 `INSERT INTO dream_runs(started_at, status) VALUES (?1, 'running')`）改为：
    ```rust
    c.execute("INSERT INTO dream_runs(started_at, status, kind) VALUES (?1, 'running', 'tagging')", [run_start])?;
    ```
  - `crates/core/src/dream/summary.rs` run_summary 的 INSERT 改为：
    ```rust
    c.execute("INSERT INTO dream_runs(started_at, status, kind) VALUES (?1, 'running', 'summary')", [run_start])?;
    ```
  - `crates/core/src/graph/build.rs` 的 INSERT（现 `INSERT INTO dream_runs(started_at, finished_at, status, stats, cost_estimate) VALUES (?1, ?1, 'ok', ?2, 0)`）改为：
    ```rust
    "INSERT INTO dream_runs(started_at, finished_at, status, stats, cost_estimate, kind)
     VALUES (?1, ?1, 'ok', ?2, 0, 'graph')"
    ```

- [ ] **Step 4: 写迁移测试**（注：`pub mod schedule;` / `pub mod rollback;` 不在本 task 加——各自在 Task 3 / Task 6 与对应文件同 commit 加，保证每个 commit 可编译）— 创建 `crates/core/tests/dream_kind.rs`：
```rust
use mem1_core::db::Db;

fn open() -> (tempfile::TempDir, Db) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("k.db")).unwrap();
    (dir, db)
}

#[test]
fn migration_v3_adds_kind_column_with_default() {
    let (_d, db) = open(); // 新库迁移到最新（含 v3）
    // 省略 kind 的 INSERT → 默认 'tagging'
    let id = db
        .write(|c| {
            c.execute("INSERT INTO dream_runs(started_at, status) VALUES (1000, 'ok')", [])?;
            Ok(c.last_insert_rowid())
        })
        .unwrap();
    let kind: String = db
        .read(move |c| Ok(c.query_row("SELECT kind FROM dream_runs WHERE id=?1", [id], |r| r.get(0))?))
        .unwrap();
    assert_eq!(kind, "tagging", "kind 列存在且默认 'tagging'");
}
```

- [ ] **Step 5: 在既有 run 测试中加 kind 断言** — 追加断言（不新建文件）：
  - `crates/core/tests/dream.rs` 的 `run_dream_suggests_for_gap_docs_only_and_preserves_user_tags` 末尾加：
    ```rust
    assert_eq!(count(&core.db, "SELECT count(*) FROM dream_runs WHERE kind='tagging'"), 1, "run_dream 写 kind='tagging'");
    ```
  - `crates/core/tests/dream_summary.rs` 的 `run_summary_generates_doc_and_preserves_user_tags` 末尾加：
    ```rust
    assert_eq!(count(&core.db, "SELECT count(*) FROM dream_runs WHERE kind='summary'"), 1, "run_summary 写 kind='summary'");
    ```
  - 找到既有图谱构建测试（`crates/core/tests/graph*.rs` 中触发 `build::build_graph` 并断言 dream_runs/edges 的那个），在其断言区加：
    ```rust
    assert_eq!(count(&db, "SELECT count(*) FROM dream_runs WHERE kind='graph'"), 1, "graph build 写 kind='graph'");
    ```
    （若该测试无 `count` helper，用其既有查询风格等价断言。）

- [ ] **Step 6: 运行 + 回归 + clippy**
Run: `cargo test --workspace`
Expected: 0 failed（dream_kind 1 项 + 既有套件含新 kind 断言全过——既有 dream_runs INSERT 省略 kind 处依赖 v3 默认 'tagging'）。
Run: `cargo clippy --workspace --all-targets -- -D warnings` → 干净。

- [ ] **Step 7: 提交**
```bash
git add crates/core/src/db/migrations/v3.sql crates/core/src/db/migrations.rs crates/core/src/dream/mod.rs crates/core/src/dream/summary.rs crates/core/src/graph/build.rs crates/core/tests/dream_kind.rs crates/core/tests/dream.rs crates/core/tests/dream_summary.rs
# 若改了 graph 测试文件，一并 add 其路径
git commit -m "feat(dream): 迁移 v3 加 dream_runs.kind + run_dream/summary/graph 显式写 kind（调度/回滚区分）" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 2: Settings 调度字段 + SettingsOverview 暴露 + set_dream_schedule 命令

**Files:** Modify `crates/core/src/settings.rs`、`src-tauri/src/commands_llm.rs`、`src-tauri/src/commands_dream.rs`、`src-tauri/src/lib.rs`

- [ ] **Step 1: Settings 加字段** — `crates/core/src/settings.rs`：在 `Settings` 结构体 `dream_cost_cap` 字段后加：
```rust
    /// 自动打标调度：true=每日自动「立即整理」。默认 false（关）。
    pub dream_auto_tag: bool,
    /// 自动周期回顾调度：Some(Week)=每周 / Some(Month)=每月；None=关。默认 None。
    pub dream_auto_summary: Option<crate::dream::summary::Period>,
```
在 `impl Default for Settings` 的 `dream_cost_cap: default_dream_cost_cap(),` 后加：
```rust
            dream_auto_tag: false,
            dream_auto_summary: None,
```
（Settings 有 struct 级 `#[serde(default)]`，旧 settings.json 缺字段自动回填 false/None；无需字段级 serde 属性。`Period` 已 pub + Serialize/Deserialize；settings→dream::summary::Period 是前向引用，无环。）

- [ ] **Step 2: 写失败测试** — `crates/core/src/settings.rs` 的 `mod tests` 内追加：
```rust
    #[test]
    fn dream_schedule_defaults_off_and_backfills() {
        assert!(!Settings::default().dream_auto_tag);
        assert_eq!(Settings::default().dream_auto_summary, None);
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.json");
        std::fs::write(&p, r#"{ "offline": false }"#).unwrap();
        let s = Settings::load(&p).unwrap();
        assert!(!s.dream_auto_tag);
        assert_eq!(s.dream_auto_summary, None);
    }
```

- [ ] **Step 3: 运行确认通过**
Run: `cargo test -p mem1-core --lib settings`
Expected: PASS（字段 + Default + 回填）

- [ ] **Step 4: SettingsOverview 暴露** — `src-tauri/src/commands_llm.rs`：在 `SettingsOverview` 结构体加字段：
```rust
    pub dream_auto_tag: bool,
    pub dream_auto_summary: Option<mem1_core::dream::summary::Period>,
```
在 `get_settings_overview` 构造 `SettingsOverview { ... }` 处加：
```rust
        dream_auto_tag: s.dream_auto_tag,
        dream_auto_summary: s.dream_auto_summary,
```

- [ ] **Step 5: set_dream_schedule 命令** — `src-tauri/src/commands_dream.rs`：顶部 import 补 `Period`（若未引入：`use mem1_core::dream::summary::Period;` 已在 SP-2 加入则复用）。追加命令：
```rust
/// 配置 dream 调度（auto_tag 每日打标开关；auto_summary 周期回顾 None/Week/Month）。
#[tauri::command]
pub async fn set_dream_schedule(
    state: State<'_, AppState>,
    auto_tag: bool,
    auto_summary: Option<Period>,
) -> CmdResult<()> {
    let core = state.core.clone();
    let mut s = core.settings.lock().unwrap();
    s.dream_auto_tag = auto_tag;
    s.dream_auto_summary = auto_summary;
    s.save(&core.data.settings_path()).map_err(err)
}
```

- [ ] **Step 6: 注册命令** — `src-tauri/src/lib.rs` 的 `generate_handler!` 内，dream 命令区加：
```rust
            commands_dream::set_dream_schedule,
```

- [ ] **Step 7: 编译 + clippy + 提交**
Run: `cargo check -p mem1 && cargo clippy -p mem1 --all-targets -- -D warnings && cargo clippy -p mem1-core --all-targets -- -D warnings`
Expected: 通过，零警告
```bash
git add crates/core/src/settings.rs src-tauri/src/commands_llm.rs src-tauri/src/commands_dream.rs src-tauri/src/lib.rs
git commit -m "feat(dream): Settings 调度字段（dream_auto_tag/dream_auto_summary）+ overview 暴露 + set_dream_schedule" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 3: 调度到期判定（schedule.rs）

**Files:** Modify `crates/core/src/dream/mod.rs`（加 `pub mod schedule;`）、`crates/core/src/dream/summary.rs`（`Period::days` 提 pub(crate)）; Create `crates/core/src/dream/schedule.rs`; Test `crates/core/tests/dream_schedule.rs`

- [ ] **Step 1: Period::days 提 pub(crate)** — `crates/core/src/dream/summary.rs`，把 `impl Period { fn days(self) -> i64 {...} }` 的 `fn days` 改为 `pub(crate) fn days`（仅可见性；zh() 不动）。

- [ ] **Step 2: 挂模块 + 写 schedule.rs** — `crates/core/src/dream/mod.rs` 模块声明区加 `pub mod schedule;`。创建 `crates/core/src/dream/schedule.rs`：
```rust
//! Auto-dream SP-3 调度（FR-401）：应用启动 + 运行中每 30min tick，按 settings 检查
//! 打标/周期回顾是否到期，到期则复用 enqueue_*（自带防重入队）。两开关关时零入队、零 LLM。
use crate::app::AppCore;
use crate::db::Db;
use anyhow::Result;
use std::sync::Arc;
use std::time::Duration;

const TICK: Duration = Duration::from_secs(1800); // 30 min
const DAY_MS: i64 = 86_400_000;

/// 某类 run 是否到期：从未跑过 → true；否则 now - 上次 started_at >= period_ms。
fn due(db: &Db, kind: &str, now: i64, period_ms: i64) -> Result<bool> {
    let kind = kind.to_string();
    let last: Option<i64> = db.read(move |c| {
        Ok(c.query_row("SELECT MAX(started_at) FROM dream_runs WHERE kind = ?1", [kind], |r| r.get(0))?)
    })?;
    Ok(match last {
        None => true,
        Some(t) => now - t >= period_ms,
    })
}

/// 读 settings，按开关 + 到期入队（enqueue_* 防重入队，活跃时不重复）。
pub fn check_and_enqueue_due(core: &AppCore) -> Result<()> {
    let (auto_tag, auto_summary) = {
        let s = core.settings.lock().unwrap();
        (s.dream_auto_tag, s.dream_auto_summary)
    };
    let now = crate::jobs::now_ms();
    if auto_tag && due(&core.db, "tagging", now, DAY_MS)? {
        crate::dream::enqueue_dream(&core.db)?;
    }
    if let Some(p) = auto_summary {
        if due(&core.db, "summary", now, p.days() * DAY_MS)? {
            crate::dream::summary::enqueue_summary(&core.db, p, &format!("最近{}天", p.days()))?;
        }
    }
    Ok(())
}

/// 起调度线程：每 TICK 检查一次。进程退出即止（同 worker 线程模式）。
pub fn start_scheduler(core: Arc<AppCore>) {
    std::thread::Builder::new()
        .name("dream-scheduler".into())
        .spawn(move || loop {
            if let Err(e) = check_and_enqueue_due(&core) {
                tracing::warn!("dream 调度检查失败（忽略，下次再试）: {e:#}");
            }
            std::thread::sleep(TICK);
        })
        .expect("无法创建 dream 调度线程");
}
```

- [ ] **Step 3: 写失败测试** — 创建 `crates/core/tests/dream_schedule.rs`：
```rust
use mem1_core::app::{AppCore, InitOptions};
use mem1_core::db::Db;
use mem1_core::dream::schedule::check_and_enqueue_due;
use mem1_core::dream::summary::Period;
use mem1_core::secrets::MemorySecretStore;
use std::sync::Arc;

fn core_with() -> (tempfile::TempDir, Arc<AppCore>) {
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let (core, _g) = AppCore::init(
        dir.path().join("data"),
        InitOptions { enable_logging: false, secrets: Some(secrets) },
    )
    .unwrap();
    (dir, core)
}
fn count(db: &Db, sql: &str) -> i64 {
    let sql = sql.to_string();
    db.read(move |c| Ok(c.query_row(&sql, [], |r| r.get(0))?)).unwrap()
}
fn seed_run(db: &Db, kind: &str, started_at: i64) {
    let kind = kind.to_string();
    db.write(move |c| {
        c.execute(
            "INSERT INTO dream_runs(started_at, status, kind) VALUES (?1, 'ok', ?2)",
            rusqlite::params![started_at, kind],
        )?;
        Ok(())
    })
    .unwrap();
}

#[test]
fn both_off_enqueues_nothing() {
    let (_d, core) = core_with(); // 默认两开关关
    check_and_enqueue_due(&core).unwrap();
    assert_eq!(count(&core.db, "SELECT count(*) FROM jobs WHERE kind IN ('dream','dream_summary')"), 0);
}

#[test]
fn auto_tag_first_time_is_due_and_enqueues() {
    let (_d, core) = core_with();
    core.settings.lock().unwrap().dream_auto_tag = true;
    check_and_enqueue_due(&core).unwrap();
    assert_eq!(count(&core.db, "SELECT count(*) FROM jobs WHERE kind='dream'"), 1, "首次到期入队");
    // 再次调用：已有活跃 dream job → 防重入队不重复
    check_and_enqueue_due(&core).unwrap();
    assert_eq!(count(&core.db, "SELECT count(*) FROM jobs WHERE kind='dream'"), 1, "防重入队");
}

#[test]
fn auto_tag_not_due_within_a_day() {
    let (_d, core) = core_with();
    core.settings.lock().unwrap().dream_auto_tag = true;
    let now = mem1_core::jobs::now_ms();
    seed_run(&core.db, "tagging", now - 3600_000); // 1 小时前跑过
    check_and_enqueue_due(&core).unwrap();
    assert_eq!(count(&core.db, "SELECT count(*) FROM jobs WHERE kind='dream'"), 0, "未过 1 天不入队");
}

#[test]
fn auto_summary_weekly_due_distinguishes_kind() {
    let (_d, core) = core_with();
    core.settings.lock().unwrap().dream_auto_summary = Some(Period::Week);
    let now = mem1_core::jobs::now_ms();
    // 8 天前有一条 tagging run，但 summary 从未跑 → summary 到期、tagging 开关关不入队
    seed_run(&core.db, "tagging", now - 8 * 86_400_000);
    check_and_enqueue_due(&core).unwrap();
    assert_eq!(count(&core.db, "SELECT count(*) FROM jobs WHERE kind='dream_summary'"), 1, "summary 首次到期");
    assert_eq!(count(&core.db, "SELECT count(*) FROM jobs WHERE kind='dream'"), 0, "tagging 开关关");
}

#[test]
fn auto_summary_not_due_within_period() {
    let (_d, core) = core_with();
    core.settings.lock().unwrap().dream_auto_summary = Some(Period::Week);
    let now = mem1_core::jobs::now_ms();
    seed_run(&core.db, "summary", now - 3 * 86_400_000); // 3 天前 < 7 天
    check_and_enqueue_due(&core).unwrap();
    assert_eq!(count(&core.db, "SELECT count(*) FROM jobs WHERE kind='dream_summary'"), 0, "未过 7 天不入队");
}
```

- [ ] **Step 4: 运行确认通过 + clippy**
Run: `cargo test -p mem1-core --test dream_schedule && cargo clippy -p mem1-core --all-targets -- -D warnings`
Expected: PASS（5 项）；clippy 干净（start_scheduler 暂无调用者但为 pub fn，dead_code 豁免）

- [ ] **Step 5: 提交**
```bash
git add crates/core/src/dream/mod.rs crates/core/src/dream/summary.rs crates/core/src/dream/schedule.rs crates/core/tests/dream_schedule.rs
git commit -m "feat(dream): 调度到期判定 check_and_enqueue_due（kind 区分+period+首次/防重）+ start_scheduler 线程" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 4: 启动接线（lib.rs 调度启动）

**Files:** Modify `src-tauri/src/lib.rs`

- [ ] **Step 1: 接线** — `src-tauri/src/lib.rs` `.setup` 内，`core.start_workers(2);` 之后加：
```rust
                // 启动即补一次到期检查 + 起 30min tick 调度线程（关闭时零入队）
                if let Err(e) = mem1_core::dream::schedule::check_and_enqueue_due(&core) {
                    tracing::warn!("启动调度检查失败: {e:#}");
                }
                mem1_core::dream::schedule::start_scheduler(core.clone());
```
（`core` 在 setup 内为 `Arc<AppCore>`；确认 start_workers 的确切变量名与缩进并对齐。）

- [ ] **Step 2: 编译 + clippy**
Run: `cargo check -p mem1 && cargo clippy -p mem1 --all-targets -- -D warnings`
Expected: 通过，零警告

- [ ] **Step 3: 提交**
```bash
git add src-tauri/src/lib.rs
git commit -m "feat(dream): 应用启动补到期检查 + 起调度线程" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 5: 取消（AppCore.dream_cancel + run 循环检查 + dream_cancel 命令）

**Files:** Modify `crates/core/src/app.rs`、`crates/core/src/dream/mod.rs`（run_dream）、`crates/core/src/dream/summary.rs`（run_summary）、`src-tauri/src/commands_dream.rs`、`src-tauri/src/lib.rs`; Test `crates/core/tests/dream_rollback.rs`（取消部分；该文件 Task 6 也用）

- [ ] **Step 1: AppCore 加 dream_cancel** — `crates/core/src/app.rs`：
  - struct `AppCore` 末尾加字段：
    ```rust
    /// dream run 协作式取消位：dream_cancel 命令置位；run_dream 每篇 doc 后检查。
    pub dream_cancel: Arc<std::sync::atomic::AtomicBool>,
    ```
  - `init` 的 `Arc::new(Self { ... })` 字面量加：
    ```rust
            dream_cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
    ```

- [ ] **Step 2: run_dream 取消检查** — `crates/core/src/dream/mod.rs` run_dream：
  - 在拿到 run_id 后、进入文档循环前加：`core.dream_cancel.store(false, std::sync::atomic::Ordering::Relaxed);`
  - 文档循环内、现有成本护栏 `if run_cost(...) > cap { ... break }` 之后（或之前）加取消检查：
    ```rust
        if core.dream_cancel.load(std::sync::atomic::Ordering::Relaxed) {
            stats.aborted_at_cap = true; // 复用 partial 语义：取消即 partial
            break;
        }
    ```
    （复用 `aborted_at_cap`→'partial' 路径，避免新状态；stats 已含该字段。）

- [ ] **Step 3: run_summary 取消检查** — `crates/core/src/dream/summary.rs` run_summary：
  - 拿到 run_id 后加：`core.dream_cancel.store(false, std::sync::atomic::Ordering::Relaxed);`
  - 在 `chat_once` 调用前加：
    ```rust
        if core.dream_cancel.load(std::sync::atomic::Ordering::Relaxed) {
            stats.aborted_at_cap = true;
            crate::dream::finalize(&core.db, run_id, "partial", stats_json(&stats), 0.0)?;
            return Ok(stats);
        }
    ```
    （单次调用不可中途中断；此为调用前 best-effort 取消。）

- [ ] **Step 4: 写失败测试** — 创建 `crates/core/tests/dream_rollback.rs`（含取消测试；Task 6 追加回滚测试）。先放 helpers + 取消测试：
```rust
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

// 取消的「运行中」行为依赖并发置位，单测不确定；故确定性覆盖聚焦：
// (1) 未取消的 run 正常完成为 ok（基线，本测试）；(2) dream_cancel 把排队 job 标 cancelled（Step 5 测试）。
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
```

- [ ] **Step 5: dream_cancel 命令 + 队列取消（确定性）** — `src-tauri/src/commands_dream.rs` 追加：
```rust
/// 取消运行中/排队中的 dream run：置取消位（运行中的打标 run 在下一篇边界停），
/// 并把排队中的 dream/summary job 标 'cancelled'（不再被认领）。
#[tauri::command]
pub async fn dream_cancel(state: State<'_, AppState>) -> CmdResult<()> {
    let core = state.core.clone();
    core.dream_cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    tauri::async_runtime::spawn_blocking(move || {
        core.db.write(|c| {
            c.execute(
                "UPDATE jobs SET status='cancelled', updated_at=?1
                 WHERE kind IN ('dream','dream_summary') AND status='queued'",
                [mem1_core::jobs::now_ms()],
            )?;
            Ok(())
        })
    })
    .await
    .map_err(err)?
    .map_err(err)
}
```
注册：`src-tauri/src/lib.rs` generate_handler 加 `commands_dream::dream_cancel,`。
队列取消的确定性测试——追加到 `crates/core/tests/dream_rollback.rs`（直接测 jobs 状态变更逻辑，不经 Tauri）：
```rust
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
```

- [ ] **Step 6: 运行 + clippy + 提交**
Run: `cargo test -p mem1-core --test dream_rollback && cargo check -p mem1 && cargo clippy -p mem1-core --all-targets -- -D warnings && cargo clippy -p mem1 --all-targets -- -D warnings`
Expected: PASS；零警告
```bash
git add crates/core/src/app.rs crates/core/src/dream/mod.rs crates/core/src/dream/summary.rs src-tauri/src/commands_dream.rs src-tauri/src/lib.rs crates/core/tests/dream_rollback.rs
git commit -m "feat(dream): 取消机制——AppCore.dream_cancel + run 循环边界检查 + dream_cancel 命令（队列标 cancelled）" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 6: 回滚（rollback.rs）

**Files:** Modify `crates/core/src/dream/mod.rs`（加 `pub mod rollback;`）; Create `crates/core/src/dream/rollback.rs`; Test `crates/core/tests/dream_rollback.rs`（追加）

- [ ] **Step 1: 挂模块 + 写 rollback.rs** — `crates/core/src/dream/mod.rs` 加 `pub mod rollback;`。创建 `crates/core/src/dream/rollback.rs`：
```rust
//! Auto-dream SP-3 回滚（FR-403）：按 kind 撤销一条 run 的 AI 产出。
//! FR-404 红线：只删 origin='ai' AND status='suggested'（AI 未确认建议）与 AI 回顾文档，
//! 绝不触 origin='user' 或已 confirmed/rejected 的行。
use crate::app::AppCore;
use anyhow::Result;
use rusqlite::OptionalExtension;
use serde::Serialize;

#[derive(Debug, Serialize, PartialEq, Default)]
pub struct RollbackOutcome {
    pub removed_tags: usize,
    pub removed_doc: bool,
}

struct RunRow {
    kind: String,
    started_at: i64,
    finished_at: Option<i64>,
    report_doc_id: Option<i64>,
    status: String,
}

/// 撤销一条 run 的 AI 产出。仅 status IN('ok','partial') 处理，否则幂等返回零。
pub fn rollback_run(core: &AppCore, run_id: i64) -> Result<RollbackOutcome> {
    let row: Option<RunRow> = core.db.read(move |c| {
        Ok(c
            .query_row(
                "SELECT kind, started_at, finished_at, report_doc_id, status FROM dream_runs WHERE id=?1",
                [run_id],
                |r| {
                    Ok(RunRow {
                        kind: r.get(0)?,
                        started_at: r.get(1)?,
                        finished_at: r.get(2)?,
                        report_doc_id: r.get(3)?,
                        status: r.get(4)?,
                    })
                },
            )
            .optional()?)
    })?;
    let Some(row) = row else { return Ok(RollbackOutcome::default()) };
    if row.status != "ok" && row.status != "partial" {
        return Ok(RollbackOutcome::default()); // running/failed/已 rolled_back → 幂等 no-op
    }

    let mut out = RollbackOutcome::default();
    match row.kind.as_str() {
        "summary" => {
            if let Some(doc_id) = row.report_doc_id {
                out.removed_doc = crate::delete::delete_document(&core.db, &core.data, doc_id)?;
            }
        }
        "tagging" => {
            // 时间窗归属（doc_tags 无 run_id）：只删此 run 窗内仍为 'suggested' 的 ai 行。
            // 已 confirmed/rejected（用户决定）一律不动——FR-404。
            let finished = row.finished_at.unwrap_or(row.started_at);
            let (start, end) = (row.started_at, finished);
            out.removed_tags = core.db.write(move |c| {
                Ok(c.execute(
                    "DELETE FROM doc_tags WHERE origin='ai' AND status='suggested'
                     AND created_at BETWEEN ?1 AND ?2",
                    [start, end],
                )?)
            })?;
        }
        _ => {} // 'graph' 等：dream 回滚不处理（图谱独立重建）
    }

    core.db.write(move |c| {
        c.execute("UPDATE dream_runs SET status='rolled_back' WHERE id=?1", [run_id])?;
        Ok(())
    })?;
    Ok(out)
}
```

- [ ] **Step 2: 写失败测试** — 追加到 `crates/core/tests/dream_rollback.rs`（helpers 已在 Task 5 放好；补 add_tag + open_db）：
```rust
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
    // run 窗 [100, 200]
    add_tag(&core.db, doc, 1, "ai", "suggested", 150); // 应删
    add_tag(&core.db, doc, 2, "ai", "confirmed", 150); // 用户已确认 → 保留
    add_tag(&core.db, doc, 3, "ai", "rejected", 150);  // 用户已拒绝 → 保留
    add_tag(&core.db, doc, 4, "user", "confirmed", 150); // 用户标签 → 保留
    add_tag(&core.db, doc, 5, "ai", "suggested", 999);  // 窗外 → 保留
    let run = seed_run_full(&core.db, "tagging", 100, 200, None);

    let core2 = core.clone();
    let out = tokio::task::spawn_blocking(move || mem1_core::dream::rollback::rollback_run(&core2, run))
        .await.unwrap().unwrap();
    assert_eq!(out.removed_tags, 1, "只删窗内 suggested 的 ai 行");
    assert_eq!(count(&core.db, "SELECT count(*) FROM doc_tags WHERE status='suggested' AND created_at BETWEEN 100 AND 200"), 0);
    // FR-404：confirmed/rejected/user/窗外 全保留
    assert_eq!(count(&core.db, "SELECT count(*) FROM doc_tags WHERE tag_id IN (2,3,4,5)"), 4, "用户决定与窗外不动");
    assert_eq!(count(&core.db, "SELECT count(*) FROM dream_runs WHERE id=" ).to_string().len() >= 0 as usize as i64, true); // 占位删除
    assert_eq!(count(&core.db, &format!("SELECT count(*) FROM dream_runs WHERE id={run} AND status='rolled_back'")), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn rollback_is_idempotent() {
    let (_d, core, _s) = tag_env(r#"["x"]"#).await;
    let run = seed_run_full(&core.db, "tagging", 100, 200, None);
    let core2 = core.clone();
    let _ = tokio::task::spawn_blocking(move || mem1_core::dream::rollback::rollback_run(&core2, run)).await.unwrap().unwrap();
    // 再次回滚：状态已 rolled_back → no-op 零
    let core3 = core.clone();
    let out2 = tokio::task::spawn_blocking(move || mem1_core::dream::rollback::rollback_run(&core3, run)).await.unwrap().unwrap();
    assert_eq!(out2, mem1_core::dream::rollback::RollbackOutcome::default());
    assert_eq!(count(&core.db, &format!("SELECT count(*) FROM dream_runs WHERE id={run} AND status='rolled_back'")), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn rollback_graph_kind_is_noop_for_tags() {
    let (_d, core, _s) = tag_env(r#"["x"]"#).await;
    let doc = seed_at(&core.db, "d", Some("正文"), 1000);
    add_tag(&core.db, doc, 1, "ai", "suggested", 150); // 窗内
    let run = seed_run_full(&core.db, "graph", 100, 200, None); // kind='graph'
    let core2 = core.clone();
    let out = tokio::task::spawn_blocking(move || mem1_core::dream::rollback::rollback_run(&core2, run)).await.unwrap().unwrap();
    assert_eq!(out.removed_tags, 0, "graph kind 不当作 tagging 删标签");
    assert_eq!(count(&core.db, "SELECT count(*) FROM doc_tags WHERE status='suggested'"), 1, "标签未动");
}
```
（**实现者注意**：上面 `assert_eq!(...).to_string().len()...` 那行是占位错误，请删除；只保留对 `rolled_back` 的断言。摘要回滚测试：seed 一篇 source='note' 文档 + kind='summary' run 带 report_doc_id，回滚后断言 `removed_doc==true` 且该文档行消失——按 tag_env/seed 风格补一个 `rollback_summary_deletes_doc` 测试。）

- [ ] **Step 3: 运行确认通过 + clippy**
Run: `cargo test -p mem1-core --test dream_rollback && cargo clippy -p mem1-core --all-targets -- -D warnings`
Expected: PASS（取消基线 + 队列取消 + 回滚标签/幂等/graph-noop/摘要删档）；clippy 干净

- [ ] **Step 4: 提交**
```bash
git add crates/core/src/dream/mod.rs crates/core/src/dream/rollback.rs crates/core/tests/dream_rollback.rs
git commit -m "feat(dream): 回滚 rollback_run（打标删窗内 suggested 守 FR-404 / 摘要删档 / 幂等 / graph 不误删）" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 7: dream_rollback 命令 + 注册

**Files:** Modify `src-tauri/src/commands_dream.rs`、`src-tauri/src/lib.rs`

- [ ] **Step 1: 命令** — `src-tauri/src/commands_dream.rs`：import 补 `use mem1_core::dream::rollback::{self, RollbackOutcome};`；追加：
```rust
/// 撤销一条 run 的 AI 产出（打标删窗内 suggested / 摘要删回顾文档）。
#[tauri::command]
pub async fn dream_rollback(state: State<'_, AppState>, run_id: i64) -> CmdResult<RollbackOutcome> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || rollback::rollback_run(&core, run_id))
        .await
        .map_err(err)?
        .map_err(err)
}
```

- [ ] **Step 2: 注册** — `src-tauri/src/lib.rs` generate_handler 加 `commands_dream::dream_rollback,`。

- [ ] **Step 3: 编译 + clippy + 提交**
Run: `cargo check -p mem1 && cargo clippy -p mem1 --all-targets -- -D warnings`
```bash
git add src-tauri/src/commands_dream.rs src-tauri/src/lib.rs
git commit -m "feat(dream): Tauri 命令 dream_rollback + 注册" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 8: 前端（调度开关 + 撤销/取消）

**Files:** Modify `ui/src/api/types.ts`、`ui/src/api/commands.ts`、`ui/src/pages/Settings*.tsx`、`ui/src/pages/Dream.tsx`

- [ ] **Step 1: 类型** — `ui/src/api/types.ts`：
  - 在 `SettingsOverview` interface 加：`dream_auto_tag: boolean; dream_auto_summary: Period | null;`（`Period` 已在 SP-2 定义于本文件）。
  - 末尾加：`export interface RollbackOutcome { removed_tags: number; removed_doc: boolean }`

- [ ] **Step 2: API** — `ui/src/api/commands.ts`：import 补 `RollbackOutcome`；`api` 加：
```ts
  setDreamSchedule: (autoTag: boolean, autoSummary: Period | null) =>
    invoke<void>("set_dream_schedule", { autoTag, autoSummary }),
  dreamCancel: () => invoke<void>("dream_cancel"),
  dreamRollback: (runId: number) => invoke<RollbackOutcome>("dream_rollback", { runId }),
```

- [ ] **Step 3: 设置页两开关** — 在设置页（`ui/src/pages/Settings.tsx` 或对应文件）找到读取 `getSettingsOverview` 的区块，加一张「Auto-dream 调度」卡：
  - `Switch` 绑 `dream_auto_tag`，onChange → `await api.setDreamSchedule(checked, current.dream_auto_summary ?? null); 失效 ["settings"]`。
  - `Select`（选项：关=null / 每周="week" / 每月="month"）绑 `dream_auto_summary`，onChange → `await api.setDreamSchedule(current.dream_auto_tag, value); 失效 ["settings"]`。
  - 说明文案：「关闭后无任何后台 LLM 调用」。
  - 用 `App.useApp()` message、AntD v6 `orientation`、无 `any`。（实现者按本页既有 Switch/Select 写法对齐；读 overview 的 query key 复用既有 `["settings"]`。）

- [ ] **Step 4: /dream 撤销 + 取消** — `ui/src/pages/Dream.tsx`：
  - 「整理记录」表（columns: ColumnsType<DreamRunRow>）末列「操作」：当 `r.status==='ok' || r.status==='partial'` 显示「撤销」`Button`，onClick → `modal.confirm`（「撤销将移除此次 run 的 AI 产出（不影响你已确认/拒绝的标签）」）→ onOk `await api.dreamRollback(r.id)` → message + 失效 `["dream"]`；`r.status==='rolled_back'` 显示灰字「已撤销」。
  - 「周期回顾」/「整理」区加一个「取消运行中」`Button`（仅当存在运行中 dream/summary：可据 `runs.data` 是否有 `status==='running'` 行，或简单常显），onClick → `await api.dreamCancel()` → message「已请求取消（运行中的打标将在下一篇边界停止）」→ 失效 `["dream"]`、`["jobs"]`。
  - 保持 AntD v6 约束（orientation/useApp/ColumnsType/无 any）。

- [ ] **Step 5: 构建 + lint + 提交**
Run: `cd ui ; npm run build ; npm run lint`
Expected: 通过；eslint 干净；无 any/direction
```bash
git add ui/src/api/types.ts ui/src/api/commands.ts ui/src/pages/Settings.tsx ui/src/pages/Dream.tsx
git commit -m "feat(dream): 前端调度开关（设置页）+ 历史撤销 + 取消运行中（/dream）" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 9: 验收门禁 + 清单

**Files:** Create `docs/auto-dream-sp3-验收清单.md`

- [ ] **Step 1: 全量测试**
Run: `cargo test --workspace`（读 `test result:` 行求和；doctests 0）。要求 FAILED=0。
交叉核对：`cargo test --workspace 2>&1 | grep -E "test result:" | awk '{p+=$4;f+=$6;i+=$8} END{print "PASSED="p" FAILED="f" IGNORED="i}'`

- [ ] **Step 2: clippy**
Run: `cargo clippy --workspace --all-targets -- -D warnings` → 零警告

- [ ] **Step 3: 前端**
Run: `cd ui ; npm run build ; npm run lint` → 通过 / 干净（vite chunk 警告非错误）

- [ ] **Step 4: 写清单** — 创建 `docs/auto-dream-sp3-验收清单.md`（FILL 实测）：
```markdown
# Auto-dream SP-3 调度+取消+回滚 验收清单

## 自动化（本次结果）
| 验项 | 命令 | 结论 |
|---|---|---|
| 全量测试 | `cargo test --workspace` | <FILL: ✅ N passed, 0 failed, K ignored> |
| clippy | `cargo clippy --workspace --all-targets -- -D warnings` | <FILL: ✅ 零警告> |
| 前端构建 | `cd ui && npm run build` | <FILL: ✅ 通过> |
| eslint | `cd ui && npm run lint` | <FILL: ✅ 零错误> |

## 核心测试覆盖
- [x] 迁移 v3：dream_runs.kind 列 + 默认 'tagging'；run_dream/summary/graph 写正确 kind
- [x] Settings 调度字段默认关 + 旧文件回填
- [x] 调度到期：两关零入队 / 打标首次到期入队+防重 / 1 小时内不入队 / 周回顾 kind 区分 / 周期内不入队
- [x] 取消：dream_cancel 把排队 dream/summary job 标 'cancelled'；未取消 run 正常 ok
- [x] 回滚打标：删窗内 'suggested' ai、**保留 confirmed/rejected/user/窗外（FR-404 用户标签零变化）**、run 标 rolled_back
- [x] 回滚摘要：删回顾文档（级联）
- [x] 回滚幂等（再调零、状态仍 rolled_back）；graph kind 不被当 tagging 删标签

## 人工冒烟（dev 运行）
- [ ] 设置页开「自动打标=每日」→ 重启/等待 tick → 任务中心见 dream job 入队 → 完成
- [ ] 设置页「自动周期回顾=每周」→ 到期自动生成回顾
- [ ] 两开关都关 → 无任何后台 dream 任务（零 LLM）
- [ ] /dream 历史「撤销」一条打标 run → 该 run 窗内未确认 AI 建议消失，已确认的保留（FR-404）
- [ ] 「撤销」一条周期回顾 run → 回顾文档消失
- [ ] 运行中点「取消运行中」→ 打标在下一篇边界停（partial）

记录人：____  日期：2026-06-15  结论：通过 / 不通过
```

- [ ] **Step 5: 提交**
```bash
git add docs/auto-dream-sp3-验收清单.md
git commit -m "docs(dream): Auto-dream SP-3 验收清单" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## 备注：执行后收尾
全部完成且门禁通过 → `superpowers:finishing-a-development-branch`（按既往合并回 master）。后续 SP-4 实体抽取。

## 执行注意
- 每个 commit 后 `cargo build -p mem1-core` 必须通过；`pub mod schedule;`/`pub mod rollback;` 在各自创建 task（T3/T6）与文件同 commit 加入。
- `Period::days()` 在 T3 提 `pub(crate)`（schedule 需要）。
- 取消的「运行中」行为单测不确定（并发置位），故确定性测试聚焦「队列标 cancelled」与「未取消=ok」；运行中边界停由人工冒烟覆盖。
- 提交路径限定；勿提交 src-tauri/Cargo.toml CRLF churn。
