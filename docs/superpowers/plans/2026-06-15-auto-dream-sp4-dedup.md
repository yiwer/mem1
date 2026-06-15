# Auto-dream SP-4a 重复内容合并建议（dedup）Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax.

**Goal:** 后台 dedup run（纯向量、零 LLM）用 sqlite-vec 质心余弦找近重复文档对 → 落 `dedup_suggestions` 表（建议→忽略）；/dream「重复内容」区列出对（两标题+相似度+链接）+「忽略」；删除由用户用现有删除护栏完成；绝不自动合并/删除（FR-404）。

**Architecture:** 复用 `graph::build::doc_centroids`/`similar_edges` 余弦机制（`duplicate_pairs` 薄包装）；dedup = dream job kind `dedup`（仅需 `&Db`，handler 镜像 db-only 的 graph_build_handler）；新表 `dedup_suggestions`（迁移 v4）；SP-3 rollback 加 `kind='dedup'` 臂。

**Tech Stack:** Rust 2024 / rusqlite / sqlite-vec / Tauri 2 / React 19 + AntD v6。

参见设计：`docs/superpowers/specs/2026-06-15-auto-dream-sp4-dedup-design.md`。**`DEDUP_TAU=0.92`；零 LLM 无成本护栏；P1 记忆系统因 v4 顺延 v5。**

---

## 文件结构
| 动作 | 文件 | 职责 |
|---|---|---|
| 新建 | `crates/core/src/db/migrations/v4.sql` | dedup_suggestions 表 |
| 修改 | `crates/core/src/db/migrations.rs` | MIGRATIONS 追加 v4 |
| 修改 | `crates/core/tests/db_open.rs` | user_version 断言 3→4 |
| 修改 | `crates/core/src/dream/mod.rs` | `pub mod dedup;` |
| 新建 | `crates/core/src/dream/dedup.rs` | duplicate_pairs/run_dedup/handler/enqueue/list/dismiss |
| 修改 | `crates/core/src/dream/rollback.rs` | RollbackOutcome.removed_dedup + kind='dedup' 臂 |
| 修改 | `src-tauri/src/commands_dream.rs` | dedup_run/list/dismiss |
| 修改 | `src-tauri/src/lib.rs` | 注册 dedup handler + 3 命令 |
| 修改 | `ui/src/api/{types,commands}.ts` | DedupPair + RollbackOutcome.removed_dedup + 方法 |
| 修改 | `ui/src/pages/Dream.tsx` | 「重复内容」区 + 撤销文案带 removed_dedup |
| 新建 | `crates/core/tests/dream_dedup.rs` | 检测/run/FR-404/list/dismiss/级联/回滚/防重入队 |
| 新建 | `docs/auto-dream-sp4-dedup-验收清单.md` | 验收门禁 |

---

## Task 1: 迁移 v4（dedup_suggestions）

**Files:** Create `crates/core/src/db/migrations/v4.sql`; Modify `crates/core/src/db/migrations.rs`、`crates/core/tests/db_open.rs`; Test `crates/core/tests/dream_dedup.rs`

- [ ] **Step 1: 写迁移** — 创建 `crates/core/src/db/migrations/v4.sql`：
```sql
-- v4: 重复内容合并建议。dedup run 写 'suggested'，用户「忽略」→ 'dismissed'。
-- 规范对 doc_a < doc_b。ON DELETE CASCADE：删任一文档即清相关建议（重复被解决）。
CREATE TABLE dedup_suggestions (
  id          INTEGER PRIMARY KEY,
  doc_a       INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
  doc_b       INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
  similarity  REAL NOT NULL,
  status      TEXT NOT NULL DEFAULT 'suggested' CHECK (status IN ('suggested','dismissed')),
  run_id      INTEGER REFERENCES dream_runs(id),
  created_at  INTEGER NOT NULL,
  UNIQUE (doc_a, doc_b)
);
```

- [ ] **Step 2: 注册迁移** — `crates/core/src/db/migrations.rs` MIGRATIONS 追加第 4 项：
```rust
const MIGRATIONS: &[&str] = &[
    include_str!("migrations/v1.sql"),
    include_str!("migrations/v2.sql"),
    include_str!("migrations/v3.sql"),
    include_str!("migrations/v4.sql"),
];
```

- [ ] **Step 3: 更新 db_open 版本断言** — `crates/core/tests/db_open.rs`：grep 出断言 `user_version`/`version` == 3 的两处（SP-3 设为 3），改为 4。

- [ ] **Step 4: 写迁移测试** — 创建 `crates/core/tests/dream_dedup.rs`：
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
fn migration_v4_creates_dedup_suggestions() {
    let (_d, db) = open();
    // 表存在 + 约束：状态 CHECK 拒绝非法值
    assert_eq!(count(&db, "SELECT count(*) FROM dedup_suggestions"), 0);
    let bad = db.write(|c| {
        Ok(c.execute(
            "INSERT INTO dedup_suggestions(doc_a,doc_b,similarity,status,created_at) VALUES (1,2,0.9,'bogus',0)",
            [],
        ))
    });
    assert!(bad.is_err() || bad.unwrap().is_err(), "status CHECK 应拒绝非法值");
}
```
（注：`pub mod dedup;` 不在本 task 加——Task 2 与 dedup.rs 同 commit 加。）

- [ ] **Step 5: 运行 + 回归 + clippy**
Run: `cargo test --workspace`
Expected: 0 failed（含 dream_dedup 1 项 + db_open 改后通过；既有套件不受影响——dedup_suggestions 是新表）。
Run: `cargo clippy --workspace --all-targets -- -D warnings` → 干净。

- [ ] **Step 6: 提交**
```bash
git add crates/core/src/db/migrations/v4.sql crates/core/src/db/migrations.rs crates/core/tests/db_open.rs crates/core/tests/dream_dedup.rs
git commit -m "feat(dream): 迁移 v4 dedup_suggestions 表（重复内容合并建议）" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 2: dedup 检测（duplicate_pairs）

**Files:** Modify `crates/core/src/dream/mod.rs`（加 `pub mod dedup;`）; Create `crates/core/src/dream/dedup.rs`; Test `crates/core/tests/dream_dedup.rs`

- [ ] **Step 1: 挂模块 + 写 dedup.rs** — `crates/core/src/dream/mod.rs` 模块声明区加 `pub mod dedup;`。创建 `crates/core/src/dream/dedup.rs`：
```rust
//! Auto-dream SP-4a 重复内容合并建议：纯向量（零 LLM）找近重复文档对 → dedup_suggestions（建议→忽略）。
//! 复用图谱质心余弦机制。FR-404：只写自己的 AI 层表，绝不碰 documents/doc_tags/用户数据。
use std::collections::HashMap;

/// 近重复阈值：质心余弦 ≥ 此值视为疑似重复（够高才算"近重复"）。
pub const DEDUP_TAU: f32 = 0.92;

/// 近重复文档对：复用 graph::build::similar_edges 的余弦扫描，取所有 ≥ tau 的规范对 (a<b)。
/// top_k=usize::MAX → 不做 per-node 截断，返回全部高相似对（canonical 去重）。
pub fn duplicate_pairs(centroids: &HashMap<i64, Vec<f32>>, tau: f32) -> Vec<(i64, i64, f64)> {
    crate::graph::build::similar_edges(centroids, usize::MAX, tau)
}
```

- [ ] **Step 2: 写失败测试** — 追加到 `crates/core/tests/dream_dedup.rs`：
```rust
use mem1_core::dream::dedup;
use std::collections::HashMap;

fn cents(pairs: &[(i64, Vec<f32>)]) -> HashMap<i64, Vec<f32>> {
    pairs.iter().cloned().collect()
}

#[test]
fn duplicate_pairs_picks_high_cosine_canonical() {
    // 1,2 近重复（cos≈0.99）；3 正交（低）
    let m = cents(&[
        (1, vec![1.0, 0.0, 0.0, 0.0]),
        (2, vec![0.99, 0.14, 0.0, 0.0]),
        (3, vec![0.0, 0.0, 1.0, 0.0]),
    ]);
    let pairs = dedup::duplicate_pairs(&m, dedup::DEDUP_TAU);
    assert_eq!(pairs.len(), 1, "只 (1,2): {pairs:?}");
    assert_eq!((pairs[0].0, pairs[0].1), (1, 2), "canonical a<b");
    assert!(pairs[0].2 >= 0.92);
}

#[test]
fn duplicate_pairs_excludes_below_tau() {
    // cos(1,2)=0.6 < 0.92 → 零对
    let m = cents(&[
        (1, vec![1.0, 0.0, 0.0, 0.0]),
        (2, vec![0.6, 0.8, 0.0, 0.0]),
    ]);
    assert!(dedup::duplicate_pairs(&m, dedup::DEDUP_TAU).is_empty());
}
```

- [ ] **Step 3: 运行确认通过 + clippy**
Run: `cargo test -p mem1-core --test dream_dedup && cargo clippy -p mem1-core --all-targets -- -D warnings`
Expected: PASS（迁移测试 + 2 检测测试）；clippy 干净（duplicate_pairs/DEDUP_TAU 为 pub，无调用者也豁免 dead_code）。

- [ ] **Step 4: 提交**
```bash
git add crates/core/src/dream/mod.rs crates/core/src/dream/dedup.rs crates/core/tests/dream_dedup.rs
git commit -m "feat(dream): dedup 近重复检测 duplicate_pairs（复用质心余弦，DEDUP_TAU=0.92）" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 3: run_dedup + handler + 防重入队

**Files:** Modify `crates/core/src/dream/dedup.rs`、`src-tauri/src/lib.rs`; Test `crates/core/tests/dream_dedup.rs`

- [ ] **Step 1: 写失败测试** — 追加到 `crates/core/tests/dream_dedup.rs`（造嵌入向量套路对齐 graph_build.rs）：
```rust
use mem1_core::search::vector::{SqliteVecIndex, VectorIndex};

fn seed_doc(db: &Db, title: &str) -> i64 {
    let title = title.to_string();
    db.write(move |c| {
        c.execute(
            "INSERT INTO documents(source,title,text,status,uploaded_at,created_at,updated_at)
             VALUES ('upload',?1,'正文','ready',1000,1000,1000)",
            [&title],
        )?;
        Ok(c.last_insert_rowid())
    })
    .unwrap()
}
/// 给文档造一个 chunk + 指定 4 维向量。
fn embed_doc(db: &Db, vi: &SqliteVecIndex, doc: i64, v: Vec<f32>) {
    let chunk: i64 = db
        .write(move |c| {
            c.execute(
                "INSERT INTO chunks(doc_id,seq,text,fts_tokens,char_start,char_end) VALUES (?1,0,'t','t',0,1)",
                [doc],
            )?;
            Ok(c.last_insert_rowid())
        })
        .unwrap();
    vi.upsert_doc(doc, &[(chunk, v)]).unwrap();
}

#[test]
fn run_dedup_suggests_near_duplicates_and_preserves_user_data() {
    let (_d, db) = open();
    let vi = SqliteVecIndex::new(db.clone());
    vi.ensure_ready(4).unwrap();
    let a = seed_doc(&db, "甲");
    let b = seed_doc(&db, "乙"); // 与甲近重复
    let c = seed_doc(&db, "丙"); // 正交
    embed_doc(&db, &vi, a, vec![1.0, 0.0, 0.0, 0.0]);
    embed_doc(&db, &vi, b, vec![0.99, 0.14, 0.0, 0.0]);
    embed_doc(&db, &vi, c, vec![0.0, 0.0, 1.0, 0.0]);
    let docs_before = count(&db, "SELECT count(*) FROM documents");
    let tags_before = count(&db, "SELECT count(*) FROM doc_tags");

    let stats = mem1_core::dream::dedup::run_dedup(&db).unwrap();
    assert_eq!(stats.pairs, 1, "仅甲乙近重复");
    assert_eq!(stats.new, 1);
    assert_eq!(count(&db, "SELECT count(*) FROM dedup_suggestions WHERE status='suggested'"), 1);
    assert_eq!(count(&db, &format!("SELECT count(*) FROM dedup_suggestions WHERE doc_a={a} AND doc_b={b}")), 1, "canonical a<b");
    assert_eq!(count(&db, "SELECT count(*) FROM dream_runs WHERE kind='dedup' AND status='ok'"), 1);
    // FR-404：documents / doc_tags 零变化
    assert_eq!(count(&db, "SELECT count(*) FROM documents"), docs_before);
    assert_eq!(count(&db, "SELECT count(*) FROM doc_tags"), tags_before);
}

#[test]
fn run_dedup_insert_or_ignore_does_not_resurrect_dismissed() {
    let (_d, db) = open();
    let vi = SqliteVecIndex::new(db.clone());
    vi.ensure_ready(4).unwrap();
    let a = seed_doc(&db, "甲");
    let b = seed_doc(&db, "乙");
    embed_doc(&db, &vi, a, vec![1.0, 0.0, 0.0, 0.0]);
    embed_doc(&db, &vi, b, vec![0.99, 0.14, 0.0, 0.0]);
    mem1_core::dream::dedup::run_dedup(&db).unwrap();
    // 忽略该对
    db.write(|c| { c.execute("UPDATE dedup_suggestions SET status='dismissed'", [])?; Ok(()) }).unwrap();
    // 再跑：INSERT OR IGNORE 不复活
    let stats = mem1_core::dream::dedup::run_dedup(&db).unwrap();
    assert_eq!(stats.new, 0, "已存在对不重复插入");
    assert_eq!(count(&db, "SELECT count(*) FROM dedup_suggestions WHERE status='suggested'"), 0, "dismissed 不复活");
    assert_eq!(count(&db, "SELECT count(*) FROM dedup_suggestions"), 1, "仍只一行");
}

#[test]
fn enqueue_dedup_guards_reentry() {
    let (_d, db) = open();
    assert!(mem1_core::dream::dedup::enqueue_dedup(&db).unwrap().is_some());
    assert!(mem1_core::dream::dedup::enqueue_dedup(&db).unwrap().is_none());
}
```

- [ ] **Step 2: 运行确认失败**
Run: `cargo test -p mem1-core --test dream_dedup run_dedup`
Expected: FAIL（run_dedup/DedupStats/enqueue_dedup 未定义）

- [ ] **Step 3: 实现** — 追加到 `crates/core/src/dream/dedup.rs`（顶部 imports 补 `use crate::db::Db; use crate::jobs::runner::{Handler, JobCtx}; use crate::jobs::Job; use anyhow::Result; use std::sync::Arc;`）：
```rust
#[derive(Debug, Default, PartialEq)]
pub struct DedupStats {
    pub docs: usize,
    pub pairs: usize,
    pub new: usize,
}

/// 一次 dedup run：质心余弦找近重复对 → INSERT OR IGNORE dedup_suggestions（suggested）。零 LLM、cost 0。
/// 仅需 &Db（无 settings/secrets/llm）。
pub fn run_dedup(db: &Db) -> Result<DedupStats> {
    let run_start = crate::jobs::now_ms();
    let run_id = db.write(move |c| {
        c.execute(
            "INSERT INTO dream_runs(started_at, status, kind) VALUES (?1, 'running', 'dedup')",
            [run_start],
        )?;
        Ok(c.last_insert_rowid())
    })?;

    let centroids = match crate::graph::build::doc_centroids(db) {
        Ok(cs) => cs,
        Err(e) => {
            let j = serde_json::json!({ "error": format!("{e:#}") }).to_string();
            crate::dream::finalize(db, run_id, "failed", j, 0.0)?;
            return Ok(DedupStats::default());
        }
    };
    let docs = centroids.len();
    let pairs = duplicate_pairs(&centroids, DEDUP_TAU);
    let pair_count = pairs.len();
    let now = crate::jobs::now_ms();
    let new = db.write(move |c| {
        let mut n = 0usize;
        let mut ins = c.prepare(
            "INSERT OR IGNORE INTO dedup_suggestions(doc_a, doc_b, similarity, status, run_id, created_at)
             VALUES (?1, ?2, ?3, 'suggested', ?4, ?5)",
        )?;
        for (a, b, sim) in &pairs {
            n += ins.execute(rusqlite::params![a, b, sim, run_id, now])?;
        }
        Ok(n)
    })?;

    let stats = DedupStats { docs, pairs: pair_count, new };
    let stats_json = serde_json::json!({
        "docs": stats.docs, "pairs": stats.pairs, "new": stats.new
    })
    .to_string();
    crate::dream::finalize(db, run_id, "ok", stats_json, 0.0)?;
    Ok(stats)
}

/// dedup job handler（kind = "dedup"）：仅需 db，从 ctx 取（镜像 graph_build_handler）。
pub fn dedup_handler() -> Handler {
    Arc::new(|ctx: &JobCtx, _job: &Job| {
        run_dedup(&ctx.db)?;
        Ok(())
    })
}

/// 防重入队（同 graph_build/dream 守卫）。返回 job id；已有活跃 dedup 时 None。
pub fn enqueue_dedup(db: &Db) -> Result<Option<i64>> {
    let active: i64 = db.read(|c| {
        Ok(c.query_row(
            "SELECT count(*) FROM jobs WHERE kind='dedup' AND status IN ('queued','running')",
            [],
            |r| r.get(0),
        )?)
    })?;
    if active > 0 {
        return Ok(None);
    }
    Ok(Some(crate::jobs::enqueue(db, "dedup", &serde_json::json!({}))?))
}
```

- [ ] **Step 4: 注册 handler** — `src-tauri/src/lib.rs` `.setup` 内，`jobs.register("dream_summary", ...)` 之后加：
```rust
                jobs.register("dedup", mem1_core::dream::dedup::dedup_handler());
```

- [ ] **Step 5: 运行确认通过 + clippy**
Run: `cargo test -p mem1-core --test dream_dedup && cargo check -p mem1 && cargo clippy -p mem1-core --all-targets -- -D warnings`
Expected: PASS（含 run_dedup 三测试）；mem1 编译；clippy 干净。

- [ ] **Step 6: 提交**
```bash
git add crates/core/src/dream/dedup.rs src-tauri/src/lib.rs crates/core/tests/dream_dedup.rs
git commit -m "feat(dream): run_dedup 编排（质心余弦近重复→dedup_suggestions，零 LLM）+ handler + 防重入队 + 注册" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 4: 处理（list / dismiss）+ 删除级联

**Files:** Modify `crates/core/src/dream/dedup.rs`; Test `crates/core/tests/dream_dedup.rs`

- [ ] **Step 1: 写失败测试** — 追加到 `crates/core/tests/dream_dedup.rs`：
```rust
#[test]
fn list_and_dismiss_dedup_suggestions() {
    let (_d, db) = open();
    let vi = SqliteVecIndex::new(db.clone());
    vi.ensure_ready(4).unwrap();
    let a = seed_doc(&db, "甲");
    let b = seed_doc(&db, "乙");
    embed_doc(&db, &vi, a, vec![1.0, 0.0, 0.0, 0.0]);
    embed_doc(&db, &vi, b, vec![0.99, 0.14, 0.0, 0.0]);
    mem1_core::dream::dedup::run_dedup(&db).unwrap();

    let list = mem1_core::dream::dedup::list_dedup_suggestions(&db, 50).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].doc_a, a);
    assert_eq!(list[0].title_a, "甲");
    assert_eq!(list[0].doc_b, b);
    assert_eq!(list[0].title_b, "乙");
    assert!(list[0].similarity >= 0.92);

    let id = list[0].id;
    assert!(mem1_core::dream::dedup::dismiss_dedup(&db, id).unwrap(), "首次 dismiss 命中");
    assert!(!mem1_core::dream::dedup::dismiss_dedup(&db, id).unwrap(), "再 dismiss 幂等返回 false");
    assert!(mem1_core::dream::dedup::list_dedup_suggestions(&db, 50).unwrap().is_empty(), "dismissed 不再列出");
}

#[test]
fn deleting_a_doc_cascades_dedup_rows() {
    let (_d, db) = open();
    let vi = SqliteVecIndex::new(db.clone());
    vi.ensure_ready(4).unwrap();
    let a = seed_doc(&db, "甲");
    let b = seed_doc(&db, "乙");
    embed_doc(&db, &vi, a, vec![1.0, 0.0, 0.0, 0.0]);
    embed_doc(&db, &vi, b, vec![0.99, 0.14, 0.0, 0.0]);
    mem1_core::dream::dedup::run_dedup(&db).unwrap();
    assert_eq!(count(&db, "SELECT count(*) FROM dedup_suggestions"), 1);
    // 删 documents 行（foreign_keys=ON）→ ON DELETE CASCADE 直接清掉该 dedup 行。
    // 用裸 DELETE 直测 schema 的级联属性（doc 非 report_doc，无 NO-ACTION FK 阻挡）。
    db.write(move |c| { c.execute("DELETE FROM documents WHERE id=?1", [a])?; Ok(()) }).unwrap();
    assert_eq!(count(&db, "SELECT count(*) FROM dedup_suggestions"), 0, "删文档级联清 dedup 行");
}
```

- [ ] **Step 2: 运行确认失败**
Run: `cargo test -p mem1-core --test dream_dedup list_and_dismiss`
Expected: FAIL（list_dedup_suggestions/dismiss_dedup 未定义）

- [ ] **Step 3: 实现** — 追加到 `crates/core/src/dream/dedup.rs`（顶部 imports 补 `use serde::Serialize;`）：
```rust
#[derive(Debug, Serialize)]
pub struct DedupPair {
    pub id: i64,
    pub doc_a: i64,
    pub title_a: String,
    pub doc_b: i64,
    pub title_b: String,
    pub similarity: f64,
}

/// 待处理（suggested）的疑似重复对，关联两篇标题，按相似度降序。
pub fn list_dedup_suggestions(db: &Db, limit: u32) -> Result<Vec<DedupPair>> {
    let limit = limit.min(500);
    db.read(move |c| {
        let mut s = c.prepare(
            "SELECT s.id, s.doc_a, da.title, s.doc_b, dbb.title, s.similarity
             FROM dedup_suggestions s
             JOIN documents da ON da.id = s.doc_a
             JOIN documents dbb ON dbb.id = s.doc_b
             WHERE s.status='suggested'
             ORDER BY s.similarity DESC, s.id LIMIT ?1",
        )?;
        let rows = s
            .query_map([limit], |r| {
                Ok(DedupPair {
                    id: r.get(0)?,
                    doc_a: r.get(1)?,
                    title_a: r.get(2)?,
                    doc_b: r.get(3)?,
                    title_b: r.get(4)?,
                    similarity: r.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    })
}

/// 「忽略」一对：suggested → dismissed。返回是否命中（幂等：非 suggested → false）。
pub fn dismiss_dedup(db: &Db, id: i64) -> Result<bool> {
    db.write(move |c| {
        let n = c.execute(
            "UPDATE dedup_suggestions SET status='dismissed' WHERE id=?1 AND status='suggested'",
            [id],
        )?;
        Ok(n > 0)
    })
}
```

- [ ] **Step 4: 运行确认通过 + clippy**
Run: `cargo test -p mem1-core --test dream_dedup && cargo clippy -p mem1-core --all-targets -- -D warnings`
Expected: PASS；clippy 干净

- [ ] **Step 5: 提交**
```bash
git add crates/core/src/dream/dedup.rs crates/core/tests/dream_dedup.rs
git commit -m "feat(dream): dedup 处理 list_dedup_suggestions/dismiss_dedup + 删除级联测试" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 5: Tauri 命令（dedup_run/list/dismiss）+ 注册

**Files:** Modify `src-tauri/src/commands_dream.rs`、`src-tauri/src/lib.rs`

- [ ] **Step 1: 命令** — `src-tauri/src/commands_dream.rs`：import 补 `use mem1_core::dream::dedup::{self, DedupPair};`；追加：
```rust
/// 入队 dedup run（查找重复；已有活跃 → None）。
#[tauri::command]
pub async fn dedup_run(state: State<'_, AppState>) -> CmdResult<Option<i64>> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || dedup::enqueue_dedup(&core.db))
        .await
        .map_err(err)?
        .map_err(err)
}

/// 待处理的疑似重复对（最近 limit 条）。
#[tauri::command]
pub async fn dedup_list(state: State<'_, AppState>, limit: u32) -> CmdResult<Vec<DedupPair>> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || dedup::list_dedup_suggestions(&core.db, limit))
        .await
        .map_err(err)?
        .map_err(err)
}

/// 「忽略」一对（suggested → dismissed）。
#[tauri::command]
pub async fn dedup_dismiss(state: State<'_, AppState>, id: i64) -> CmdResult<bool> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || dedup::dismiss_dedup(&core.db, id))
        .await
        .map_err(err)?
        .map_err(err)
}
```

- [ ] **Step 2: 注册** — `src-tauri/src/lib.rs` generate_handler 加：
```rust
            commands_dream::dedup_run,
            commands_dream::dedup_list,
            commands_dream::dedup_dismiss,
```

- [ ] **Step 3: 编译 + clippy + 提交**
Run: `cargo check -p mem1 && cargo clippy -p mem1 --all-targets -- -D warnings`
```bash
git add src-tauri/src/commands_dream.rs src-tauri/src/lib.rs
git commit -m "feat(dream): Tauri 命令 dedup_run/list/dismiss + 注册" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```
（勿 git add src-tauri/Cargo.toml。）

---

## Task 6: rollback 扩展（kind='dedup'）

**Files:** Modify `crates/core/src/dream/rollback.rs`; Test `crates/core/tests/dream_rollback.rs`

- [ ] **Step 1: RollbackOutcome 加字段 + dedup 臂** — `crates/core/src/dream/rollback.rs`：
  - `RollbackOutcome` 加字段：
    ```rust
        pub removed_dedup: usize,
    ```
    （`Default` 派生自动给 0；前端类型 Task 7 同步。）
  - 在 `match row.kind.as_str()` 的 `"tagging" => {...}` 之后、`_ => {}` 之前加：
    ```rust
        "dedup" => {
            // 删此 run 仍为 'suggested' 的重复建议；dismissed（用户已处理）保留。
            out.removed_dedup = core.db.write(move |c| {
                Ok(c.execute(
                    "DELETE FROM dedup_suggestions WHERE run_id=?1 AND status='suggested'",
                    [run_id],
                )?)
            })?;
        }
    ```
    （falls through 到末尾 `UPDATE ... status='rolled_back'`，同 tagging。）

- [ ] **Step 2: 写测试** — 追加到 `crates/core/tests/dream_rollback.rs`（该文件已有 `count`/`seed_at`/`tag_env`/`seed_run_full` helpers from SP-3）：
```rust
#[tokio::test(flavor = "multi_thread")]
async fn rollback_dedup_removes_suggested_keeps_dismissed() {
    let (_d, core, _s) = tag_env(r#"["x"]"#).await;
    let a = seed_at(&core.db, "甲", Some("正文"), 1000);
    let b = seed_at(&core.db, "乙", Some("正文"), 1000);
    let c2 = seed_at(&core.db, "丙", Some("正文"), 1000);
    let run = seed_run_full(&core.db, "dedup", 100, 200, None);
    // 两条 dedup 建议挂在该 run：一条 suggested、一条 dismissed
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
```

- [ ] **Step 3: 运行确认通过 + SP-3 回归 + clippy**
Run: `cargo test -p mem1-core --test dream_rollback && cargo clippy -p mem1-core --all-targets -- -D warnings`
Expected: PASS（新 dedup 回滚 + SP-3 既有回滚/取消测试全过——`RollbackOutcome::default()` 现含 `removed_dedup:0`，幂等测试 `out2 == default()` 仍成立）；clippy 干净。

- [ ] **Step 4: 提交**
```bash
git add crates/core/src/dream/rollback.rs crates/core/tests/dream_rollback.rs
git commit -m "feat(dream): rollback 支持 kind='dedup'（删 suggested 留 dismissed）+ RollbackOutcome.removed_dedup" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 7: 前端（重复内容区 + 撤销文案）

**Files:** Modify `ui/src/api/types.ts`、`ui/src/api/commands.ts`、`ui/src/pages/Dream.tsx`

- [ ] **Step 1: 类型** — `ui/src/api/types.ts`：
  - `RollbackOutcome` interface 加：`removed_dedup: number;`
  - 末尾加：`export interface DedupPair { id: number; doc_a: number; title_a: string; doc_b: number; title_b: string; similarity: number }`

- [ ] **Step 2: API** — `ui/src/api/commands.ts`：import 补 `DedupPair`；`api` 加：
```ts
  dedupRun: () => invoke<number | null>("dedup_run"),
  dedupList: (limit: number) => invoke<DedupPair[]>("dedup_list", { limit }),
  dedupDismiss: (id: number) => invoke<boolean>("dedup_dismiss", { id }),
```

- [ ] **Step 3: /dream「重复内容」区 + 撤销文案** — `ui/src/pages/Dream.tsx`：
  - import 补 `DedupPair`（from ../api/types）。
  - 加 query：`const dups = useQuery({ queryKey: ["dream", "dedup"], queryFn: () => api.dedupList(50), enabled: IN_TAURI });`
  - 撤销成功文案（SP-3 加的 `api.dreamRollback` onOk）末尾追加 dedup 计数，例如：把成功 message 改为包含 `o.removed_dedup`（若 >0 显示「+ N 个重复建议」）。
  - 在「整理记录」Card 后加一张「重复内容」Card：
    - `extra`：`<Button onClick={onFindDup}>查找重复</Button>`；`onFindDup`：`const id = await api.dedupRun(); message.info(id == null ? "已有查重任务进行中" : "查重已入队（完成后自动刷新）");`（try/catch message.error）。
    - 说明文案：「找内容高度重复的文档对（仅建议，绝不自动合并/删除）」。
    - 列表：`dups.data` 每行一对——
      ```tsx
      <Space wrap>
        <Button type="link" onClick={() => nav(`/doc/${p.doc_a}`)}>{p.title_a}</Button>
        <span>↔</span>
        <Button type="link" onClick={() => nav(`/doc/${p.doc_b}`)}>{p.title_b}</Button>
        <Typography.Text type="secondary">{(p.similarity * 100).toFixed(0)}%</Typography.Text>
        <Button size="small" onClick={async () => { await api.dedupDismiss(p.id); message.success("已忽略"); qc.invalidateQueries({ queryKey: ["dream"] }); }}>忽略</Button>
      </Space>
      ```
      （空时 `<Empty description="没有疑似重复" />`；用既有 `qc`/`message`/`nav`；AntD v6 orientation/useApp/无 any。`p: DedupPair`。）
  - dedup 列表 query key 以 `["dream"]` 打头 → `jobs:changed` 已失效 `["dream"]` 自动刷新。

- [ ] **Step 4: 构建 + lint + 提交**
Run: `cd ui ; npm run build ; npm run lint`
Expected: 通过；eslint 干净；无 any/direction。
```bash
git add ui/src/api/types.ts ui/src/api/commands.ts ui/src/pages/Dream.tsx
git commit -m "feat(dream): 前端「重复内容」区（查找重复+建议对+忽略）+ 撤销文案带 removed_dedup" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 8: 验收门禁 + 清单

**Files:** Create `docs/auto-dream-sp4-dedup-验收清单.md`

- [ ] **Step 1: 全量测试** — Run: `cargo test --workspace`（求和 `test result:` 行；doctests 0）。要求 FAILED=0。
交叉核对：`cargo test --workspace 2>&1 | grep -E "test result:" | awk '{p+=$4;f+=$6;i+=$8} END{print "PASSED="p" FAILED="f" IGNORED="i}'`

- [ ] **Step 2: clippy** — Run: `cargo clippy --workspace --all-targets -- -D warnings` → 零警告

- [ ] **Step 3: 前端** — Run: `cd ui ; npm run build ; npm run lint` → 通过 / 干净（vite chunk 警告非错误）

- [ ] **Step 4: 写清单** — 创建 `docs/auto-dream-sp4-dedup-验收清单.md`（FILL 实测）：
```markdown
# Auto-dream SP-4a 重复内容合并建议 验收清单

## 自动化（本次结果）
| 验项 | 命令 | 结论 |
|---|---|---|
| 全量测试 | `cargo test --workspace` | <FILL: ✅ N passed, 0 failed, K ignored> |
| clippy | `cargo clippy --workspace --all-targets -- -D warnings` | <FILL: ✅ 零警告> |
| 前端构建 | `cd ui && npm run build` | <FILL: ✅ 通过> |
| eslint | `cd ui && npm run lint` | <FILL: ✅ 零错误> |

## 核心测试覆盖
- [x] 迁移 v4：dedup_suggestions 表 + status CHECK
- [x] duplicate_pairs：高相似入选 / 低于阈值排除 / canonical (a<b)
- [x] run_dedup：近重复产出 suggested、kind='dedup' ok、**documents/doc_tags 零变化（FR-404）**
- [x] INSERT OR IGNORE 不复活 dismissed（重跑）
- [x] list 仅 suggested + 两标题；dismiss 翻 status + 幂等
- [x] 删文档 ON DELETE CASCADE 清 dedup 行
- [x] rollback kind='dedup' 删 suggested 留 dismissed（+SP-3 回滚回归）
- [x] enqueue_dedup 防重入队

## 人工冒烟（dev 运行）
- [ ] /dream「查找重复」→ 任务中心见 dedup 任务 → 完成后「重复内容」区出现疑似对
- [ ] 点对中标题 → 跳详情页；「忽略」→ 该对消失且重跑不复活
- [ ] 在详情页删除其中一篇 → 该重复对自动消失
- [ ] /dream 历史「撤销」一条 dedup run → 其 suggested 对消失（dismissed 保留）
- [ ] 一对疑似重复：查重 + 忽略前后，两篇文档与其标签均不变（FR-404）

记录人：____  日期：2026-06-15  结论：通过 / 不通过
```

- [ ] **Step 5: 提交**
```bash
git add docs/auto-dream-sp4-dedup-验收清单.md
git commit -m "docs(dream): Auto-dream SP-4a 重复内容合并建议 验收清单" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## 备注：执行后收尾
全部完成且门禁通过 → `superpowers:finishing-a-development-branch`（按既往合并回 master）。后续 SP-4 实体/关系抽取、矛盾检测各自独立子项目。

## 执行注意
- 每个 commit 后 `cargo build -p mem1-core` 通过；`pub mod dedup;` 在 Task 2 与 dedup.rs 同 commit。
- Task 6 改 SP-3 已并入的 rollback.rs + RollbackOutcome：必跑 `dream_rollback` 全套回归（幂等测试依赖 `RollbackOutcome::default()`，加 `removed_dedup:0` 后仍成立）。前端 RollbackOutcome 消费处（Dream.tsx 撤销文案）在 Task 7 同步。
- 提交路径限定；勿提交 src-tauri/Cargo.toml CRLF churn。
- dedup 全程零 LLM、零成本护栏；run_dedup 仅 `&Db`。
