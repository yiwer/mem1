# Auto-dream SP-3 调度 + 取消 + 回滚 设计

> Auto-dream 引擎第 3 块。SP-1（手动补荐标签）、SP-2（手动周期回顾）已交付并合并 master（HEAD 08f1b57，224 测试）。本设计经 brainstorming 确认后落库。用户已选：调度+取消+回滚合为一个 spec。

## 1. 背景与范围

当前两种 dream run（打标 / 周期回顾）都只能手动触发，且产出无法成批撤销。SP-3 补齐：

- **FR-401 调度**：可配置地自动触发打标 / 周期回顾；关闭后零后台 LLM；可取消运行中/排队中的 run。
- **FR-403 版本与回滚**：每条 run 可一键「撤销」——移除该 run 的 AI 产出（不触用户数据）。

桌面应用、无常驻后台进程，故「调度」= **应用启动时 + 运行中每 ~30min tick 检查是否到期再入队**，复用 SP-1/SP-2 的防重入队守卫。

**不做（YAGNI / 后续）**：精确 run_id 标签归属（见 §4.3 局限）、运行中「周期回顾」的中途中断（单次 LLM 调用所限）、知识图谱回滚（图谱由独立 `graph_build` 重建，与 dream run 无关）、SP-4 实体抽取。

## 2. 迁移 v3（唯一 schema 变更）

`graph_build` 也向 `dream_runs` 写日志行（`report_doc_id` 为 NULL），故「report_doc_id NULL = 打标 run」被污染。需显式 run 类型判别列：

```sql
ALTER TABLE dream_runs ADD COLUMN kind TEXT NOT NULL DEFAULT 'tagging';
UPDATE dream_runs SET kind='summary' WHERE report_doc_id IS NOT NULL;
```

- 是 `ADD COLUMN`（带常量默认，SQLite 廉价），非表重建。
- 回填：历史摘要 run（report_doc_id 非空）→ 'summary'；其余（真打标 + 历史 graph run）留默认 'tagging'——历史 graph run 残留为 'tagging' 无害（仅历史，且其时间窗无 ai/suggested 产出可被误删）。
- 此后写入点显式设 kind：`run_dream`→'tagging'、`run_summary`→'summary'、`graph::build`→'graph'。
- **迁移槽顺延**：此为 v3，将来 P1 记忆系统改为 v4。

## 3. 调度（FR-401）

### 3.1 配置（Settings 字段，field-level serde default，仿 dream_cost_cap）
```rust
#[serde(default)] pub dream_auto_tag: bool,              // 默认 false；开=每日自动打标
#[serde(default)] pub dream_auto_summary: Option<Period> // 默认 None=关；Some(Week)=每周 / Some(Month)=每月（复用 SP-2 Period）
```
（`Settings` 已有 struct 级 `#[serde(default)]`，旧文件缺字段自动回填。）

### 3.2 到期判定与入队（`crates/core/src/dream/schedule.rs`）
```rust
pub fn check_and_enqueue_due(core: &AppCore) -> Result<()>;
```
- 读 settings 快照。
- **打标**：`dream_auto_tag` 为真且 `now - last_tag_started >= 1 天`（或从未跑）→ `enqueue_dream(&db)`。`last_tag_started = MAX(started_at) FROM dream_runs WHERE kind='tagging'`（无则视为到期）。
- **摘要**：`dream_auto_summary = Some(p)` 且 `now - last_summary_started >= p.days()*86_400_000`（或从未跑）→ `enqueue_summary(&db, p, "最近{7/30}天")`。`last_summary_started = MAX(started_at) WHERE kind='summary'`。
- 调度路径 core 无本地时区，故摘要标签用 TZ 无关的 `"最近{N}天"`（手动路径仍传精确日期范围；标题重复由历史列表的时间列区分）。
- `enqueue_dream`/`enqueue_summary` 自带防重入队：已有活跃/排队的同类 job 时返回 None，不重复。
- 过期补跑**一次**（基于「上次 started_at」判定，不会因关停多日而连补多次）。

### 3.3 触发机制
- `AppCore::start_scheduler()`：起一条线程 `loop { let _ = check_and_enqueue_due(&core); sleep(30min); }`（同 worker 线程模式，进程退出即止）。
- `src-tauri/src/lib.rs` setup：`start_workers` 后调一次 `check_and_enqueue_due`（启动即补到期）+ `start_scheduler()`。
- **关闭语义**：两开关都关时，tick 仅做一次 settings 读 + 不入队、零 LLM。

## 4. 取消（FR-401「取消不留半成品」）

### 4.1 机制
- `AppCore.dream_cancel: Arc<AtomicBool>`（仿 `qa_abort`）。`run_dream`/`run_summary` 入口 `store(false)`（每次 run 从未取消态开始）。
- **命令 `dream_cancel()`**：`dream_cancel.store(true)` + `UPDATE jobs SET status='cancelled', updated_at=? WHERE kind IN ('dream','dream_summary') AND status='queued'`（'cancelled' 已在 jobs schema CHECK 内，此前未用；`claim_next` 只取 'queued'，故标 'cancelled' 即不再被认领）。

### 4.2 运行中
- **打标 run**：`run_dream` 循环每篇 doc 处理后查 `dream_cancel.load()`；置则 `break`，按现有路径 finalize（aborted 标记），已补的建议保留（可读、可被回滚清理）。
- **周期回顾 run**：单次 LLM 调用，**无法中途中断**；仅在调用前查 flag（已取消则不调用、不产文档、finalize partial）。文档明示「运行中的回顾不可中断，可完成后撤销」。

### 4.3 不留半成品
取消的打标 run 落 'partial'（或现有 aborted 语义），状态自洽、可读、可回滚；取消前的摘要 run 不产出文档。无不一致态。

## 5. 回滚（FR-403）

### 5.1 `crates/core/src/dream/rollback.rs`
```rust
pub fn rollback_run(core: &AppCore, run_id: i64) -> Result<RollbackOutcome>; // {removed_tags, removed_doc}
```
- 加载 run（kind/started_at/finished_at/report_doc_id/status）。仅 `status IN ('ok','partial')` 可回滚；'running'/'failed'/'rolled_back' → 幂等 no-op（返回零）。
- **kind='summary'**：若 `report_doc_id` 存在 → `delete::delete_document(db, data_dir, report_doc_id)`（复用删除子项目级联：chunks/vec/fts/doc_tags/edges/blob/孤儿会话/排队 ingest job）。
- **kind='tagging'**：`DELETE FROM doc_tags WHERE origin='ai' AND status='suggested' AND created_at BETWEEN started_at AND finished_at`，返回删除数。
- run 标 `status='rolled_back'`（dream_runs.status 无 CHECK，可用）。

### 5.2 FR-404 红线
回滚只删 `origin='ai' AND status='suggested'`（AI 未确认建议）。用户已确认（'confirmed'）/已拒绝（'rejected'）的行是用户决定，**一律不动**。摘要文档是 AI 产出（source='note'），删之不涉用户标签。验收：回滚前后 `origin='user'` 标签集合零变化。

### 5.3 时间窗归属的已知局限
`doc_tags` 无 run_id，故打标回滚按 `created_at ∈ [started_at, finished_at]` 归属（同现有 `report::run_detail`）。打标 run 互不重叠（防重入队保证）。局限：若回滚目标 run 的时间窗内恰有**并发 ingest** 补了 AI 建议，会被一并删除——**仅 AI 建议（可由再次打标重生），绝不触用户数据，FR-404 仍守**。精确归属（`doc_tags.dream_run_id`）留作后续硬化（避免改动 FR-104 关键的 `ai_suggest_tags`）。

## 6. 命令 + 前端

- 命令：`dream_cancel()` / `dream_rollback(run_id) -> RollbackOutcome` / 调度配置 `set_dream_schedule(auto_tag: bool, auto_summary: Option<Period>)`（薄封装 spawn_blocking + core，查询/写入下沉 core；仿 commands_graph/commands_dream 模式）。
- 设置页：两个调度开关（自动打标 开/关；自动周期回顾 关/每周/每月）+ 说明「关闭后零后台调用」。
- 整理页 `/dream`：历史表加列——'ok'/'partial' 行显示「撤销」（confirm 弹窗 → dream_rollback → 列表刷新，run 显 'rolled_back'）；有运行中 dream/summary job 时显示「取消」（→ dream_cancel）。`jobs:changed` 已失效 `["dream"]`，自动刷新。

## 7. 错误处理

| 情形 | 行为 |
|---|---|
| 调度 tick DB/读配置出错 | 只 `tracing::warn` 不崩溃；下个 tick 再试 |
| 两开关都关 | tick 不入队、零 LLM |
| 取消运行中打标 | 边界 break、finalize partial，建议保留 |
| 取消运行中摘要 | 不可中断；调用前取消则不产文档 |
| 回滚 running/failed/已回滚的 run | 幂等 no-op（返回零计数） |
| 回滚摘要但文档已被手动删除 | delete_document 优雅降级（不存在即跳过），run 仍标 rolled_back |

## 8. 测试策略（`crates/core/tests/dream_schedule.rs` + `dream_rollback.rs`）

**调度**：kind 回填正确；到期判定（kind 区分 tagging/summary/graph、period 边界、首次=立即到期、过期只补一次）；两开关关→零入队；`check_and_enqueue_due` 调 enqueue 守卫（已活跃不重复）。
**取消**：`dream_cancel` 标队列 job 为 'cancelled'；运行中打标 run 边界停（mock 多文档，flag 置后 processed < total、落 partial）。
**回滚**：打标回滚删 'suggested'、**保留 confirmed/rejected（FR-404 集合零变化）**、按时间窗；摘要回滚删文档（report_doc_id 文档消失、级联）；回滚幂等（再调返回零、状态仍 rolled_back）；graph kind 的 run 不被当作 tagging 回滚（kind 判别）。

## 9. 复用与不变量
- **复用**：`enqueue_dream`/`enqueue_summary`（防重入队）、`dream_runs`、`Period`（SP-2）、`delete::delete_document`（级联）、`qa_abort` 取消模式、`jobs` 'cancelled' 状态、Settings serde-default、worker 线程模式、`jobs:changed` 事件桥、`report::list_runs`/`list_summaries`。
- **不变量**：FR-404（仅 AI 图层、回滚不触 origin='user'）；FR-104（不改 `ai_suggest_tags` INSERT-only）；`cost_estimate` 恒 NULL（成本现算）；提交中文+Co-Authored-By 且路径限定；勿动 src-tauri/Cargo.toml CRLF churn。

## 10. 后续
SP-4 实体/关系抽取、重复合并、矛盾检测。精确 run_id 归属与 graph 回滚视需要再做。
