# Auto-dream SP-4a 重复内容合并建议（dedup）设计

> Auto-dream FR-402 v2 的第一块。SP-1（补荐标签）、SP-2（周期回顾）、SP-3（调度+取消+回滚）已交付并合并 master（HEAD d39db43，237 测试）。SP-4 v2 三块（实体抽取 / 重复合并建议 / 矛盾检测）经评估为三个独立子项目；本设计是其中**重复内容合并建议**，经 brainstorming 确认。

## 1. 背景与范围

FR-402 v2 之一：**重复内容合并建议**——找出内容高度重复的文档，列出疑似重复对供用户处理。

**本子项目做**：后台 dedup run（复用 sqlite-vec 质心余弦，**零 LLM**）找近重复文档对 → 落 `dedup_suggestions` 表（建议→忽略流）；/dream 整理页「重复内容」区列出对（两标题+相似度+链接）+「忽略」；删除由用户在详情页用**现有删除护栏**完成。

**不做（YAGNI / 后续）**：真·内容合并（破坏性、踩 FR-404）、LLM 辅助判重（v1 纯向量）、dedup 进自动调度（先手动触发）、实体/关系抽取与矛盾检测（SP-4 后续独立子项目）。

## 2. 迁移 v4（唯一 schema 变更）

```sql
-- v4: 重复内容合并建议表。dedup run 写 'suggested'，用户「忽略」→ 'dismissed'。
-- 规范对 doc_a < doc_b。ON DELETE CASCADE：删任一文档即清掉相关建议（重复被解决）。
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
- 在 `MIGRATIONS` 数组追加 v4（user_version=index+1，第 4 项）。
- **迁移槽顺延**：v4 被 dedup 占用，将来 P1 记忆系统改为 v5。

## 3. 检测（纯向量，零 LLM）

`crates/core/src/dream/dedup.rs`：
- 复用 `crate::graph::build::doc_centroids(db) -> HashMap<i64, Vec<f32>>`（L2 归一化质心，已 pub）。
- `duplicate_pairs(centroids, tau) -> Vec<(i64, i64, f64)>`：枚举规范对 `(a<b)`，余弦（归一化向量点积）≥ `tau` 的入选，按 (a,b) 升序。`DEDUP_TAU: f32 = 0.92`（常量，可调；够高才算近重复）。
- 复杂度 O(N²) 向量点积，个人库规模（百~千文档）可接受，与 SP-graph `similar_edges` 同量级；放后台 job 不阻塞 UI。

## 4. 运行（dream kind=`dedup`，无成本护栏）

`run_dedup(core: &AppCore) -> Result<DedupStats>`，`DedupStats{ docs: usize, pairs: usize, new: usize }`：
1. 插 `dream_runs(started_at, status='running', kind='dedup')` → run_id。
2. `doc_centroids` → `duplicate_pairs(.., DEDUP_TAU)`。
3. 对每对 `INSERT OR IGNORE INTO dedup_suggestions(doc_a, doc_b, similarity, status='suggested', run_id, created_at)`；`changes()` 累加 `new`（实际新插入数）。**`INSERT OR IGNORE` + `UNIQUE(doc_a,doc_b)` 保证已 `dismissed` 的对重跑不复活**（已存在行不被覆盖）。
4. finalize ok，`stats={docs, pairs, new}`，cost 0（零 LLM，不调 `run_cost`，直接 finalize cost=0.0）。
- `dedup_handler(core: Arc<AppCore>)` / `enqueue_dedup(db) -> Result<Option<i64>>`（防重入队守卫 kind='dedup'，同 reembed/dream）；`src-tauri/src/lib.rs` 注册 handler。
- **无成本护栏 / 无估费**：零 LLM 调用，`dream_cost_cap` 不适用。

## 5. 处理（建议→忽略）

`crates/core/src/dream/dedup.rs`（或 report.rs）：
- `list_dedup_suggestions(db, limit) -> Vec<DedupPair>`：`status='suggested'` 的对，JOIN documents 取两标题；`DedupPair{ id, doc_a, title_a, doc_b, title_b, similarity }`，按 similarity DESC。
- `dismiss_dedup(db, id) -> Result<bool>`：`UPDATE dedup_suggestions SET status='dismissed' WHERE id=? AND status='suggested'`，返回是否命中。
- 无「确认合并」动作——删除由用户在详情页用现有 `delete_document` 完成（`ON DELETE CASCADE` 自动清该文档的 dedup 行）。

## 6. 命令 + 前端

- 命令（薄封装 spawn_blocking + core，仿 commands_dream）：`dedup_run() -> Option<i64>`（入队）/ `dedup_list(limit) -> Vec<DedupPair>` / `dedup_dismiss(id) -> bool`；`lib.rs` 注册。
- 前端 `/dream` 加「重复内容」区：「查找重复」按钮 → `dedup_run` → toast（null→「已有查重任务进行中」）；下方建议对列表（每行：两篇标题 `Button type="link"` 跳 `/doc/:id` + 相似度百分比 + 「忽略」`Button` → `dedup_dismiss` → 失效）。`jobs:changed` 已失效 `["dream"]`；dedup 列表 query key 以 `["dream"]` 打头自动刷新。AntD v6：orientation/useApp/无 any/ColumnsType。

## 7. rollback 扩展（与 SP-3 一致）

`crates/core/src/dream/rollback.rs` 的 `rollback_run` 加 `kind="dedup"` 臂：删该 `run_id` 仍为 `'suggested'` 的 `dedup_suggestions` 行（`dismissed` 保留）。给 `RollbackOutcome` 加字段 `removed_dedup: usize` 计删除数（前端 `RollbackOutcome` 类型同步加、撤销成功文案带上）；其余 kind 行为不变。使 /dream 历史「撤销」对 dedup run 也有意义。

## 8. FR-404 红线

dedup 全程只 INSERT 自己的 AI 层表 `dedup_suggestions` + 读 centroids；「忽略」只翻该表 status；**绝不 INSERT/UPDATE/DELETE `documents`/`doc_tags`/任何用户数据**。删除由用户显式发起（现有删除护栏）。验收：dedup run + dismiss 前后 documents 与 doc_tags 零变化。

## 9. 错误处理

| 情形 | 行为 |
|---|---|
| 空库 / 无嵌入文档 | centroids 空 → 零对 → ok run、无建议 |
| centroids 读取失败 | run failed（不刷屏） |
| 重跑已有 dismissed 对 | `INSERT OR IGNORE` 跳过，dismissed 不复活 |
| 用户删掉重复对中一篇 | `ON DELETE CASCADE` 自动清该 dedup 行 |
| dismiss 不存在/已 dismissed 的 id | 返回 false，幂等 |

## 10. 测试策略（`crates/core/tests/dream_dedup.rs`）

- 迁移：dedup_suggestions 表存在、约束（UNIQUE、CHECK status）。
- `duplicate_pairs`：高相似两文档入选、低相似不入选、canonical (a<b)、阈值边界。
- `run_dedup`：构造两近重复文档（同/近向量）→ 产出 1 对 suggested、kind='dedup' run ok、**documents/doc_tags 零变化（FR-404）**。
- `INSERT OR IGNORE` 不复活：先 dismiss 一对，再 run_dedup → 该对仍 dismissed（不回 suggested）。
- `list_dedup_suggestions` 仅列 suggested + 两标题；`dismiss_dedup` 翻 status + 幂等。
- 删除级联：`delete_document` 删一篇 → 其 dedup 行消失。
- rollback：dedup run 的 `rollback_run` 删 suggested 留 dismissed。
- `enqueue_dedup` 防重入队。
- 测试构造嵌入向量：参考 SP-graph 测试如何写 vec_chunks / 设置 embedding（若复杂，用直接写 vec 表或最小 mock；实现时对齐既有 graph 测试套路）。

## 11. 复用与不变量
- **复用**：`graph::build::doc_centroids`、dream job 框架（kind/防重入队/handler 注册）、`dream_runs(+kind)`、`finalize`、`delete_document`（级联）、`jobs:changed` 事件桥、/dream 整理页、SP-3 rollback 框架。
- **不变量**：FR-404（仅 AI 层、零触用户数据）；dedup 零 LLM（无成本）；kind 取值新增 `'dedup'`；规范对 a<b + UNIQUE 防重；dismissed 重跑不复活；提交中文+Co-Authored-By 且路径限定；勿动 src-tauri/Cargo.toml CRLF churn。

## 12. 后续
SP-4 实体/关系抽取、矛盾检测各自独立子项目。dedup 进自动调度（kind='dedup' 接入 SP-3 scheduler）、LLM 辅助判重视需要再做。
