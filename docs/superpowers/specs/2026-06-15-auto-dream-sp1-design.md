# Auto-dream SP-1：Dream 引擎骨架 + 标签整理建议 + 成本护栏 + 报告 · 设计文档

> Auto-dream 子项目 1（拆分：SP-1 本块 → SP-2 周期摘要 → SP-3 每日调度+版本回滚 → SP-4 实体抽取）。
> 状态：已与用户确认，待转 writing-plans。日期：2026-06-15
> 关联：PRD FR-401(手动部分)/402c/404/405/408；设计 §5.3(dream_runs)、§5.4(FR-104 不变量)；M3 标签建议→确认流；知识图谱子项目(dream_runs/edges 已建为迁移 v2)。

## 1. 目标与范围

手动「立即整理」触发一次 dream run：对**缺口文档**批量调 LLM 补荐主题标签（复用 M3 的「建议→确认」流），run 前显示 token/费用预估并受单次上限护栏约束、run 中按文档边界兜底中止，结束生成报告。让 Auto-dream **端到端真正跑起来**的最小连贯切片。

**FR-404 硬约束天然满足**：dream 只通过 `ai_suggest_tags` 新增 `origin='ai', status='suggested'` 行，绝不改写用户标签；确认仍走既有 `user_resolve_suggestion`。一次 run 前后用户标签集合零变化。

**不在范围（YAGNI，留后续 SP）**：每日定时调度、版本回滚（SP-3）；周期摘要（SP-2）；标签合并/重命名整理（方案 B，后续）；概念实体抽取（SP-4，P3）；报告落库为文档（`report_doc_id` 本块留空）。

## 2. 关键决策（已确认）

| # | 决策 | 选择 |
|---|---|---|
| 标签任务含义 | 为缺口文档**补荐**标签（非合并整理 B） | A |
| 处理范围 | 仅**缺口文档** = `text IS NOT NULL` 且无 `status IN('confirmed','suggested')` 的 doc_tags 行（rejected-only 仍纳入）| A |
| 去重 | 复用 `ai_suggest_tags` 内置去重（user 行跳过、ai 行 INSERT OR IGNORE 含 rejected 不复活）| ✓ |
| 成本护栏 | 确认弹窗预估 + 设置单次上限 + run 中按文档边界兜底中止 | A |
| 报告/落点 | 新增「整理」导航页（UI 视图读 dream_runs）；建议沿用详情页确认流 | A |
| 调度形态 | 仅**手动**「立即整理」（每日定时留 SP-3）| — |
| 与图谱关系 | dream 只跑标签任务；图谱构建仍是图谱页独立按钮 | — |

## 3. 现状核实（设计据此成立）

- **`tags::ai_suggest_tags(db, doc_id, names) -> Result<usize>`**（tags.rs:96）：INSERT-only，`normalize_names` 去逗号；同名 **user 行存在则跳过**（line 109）；`INSERT OR IGNORE` 于 PK `(doc_id,tag_id,'ai')`——**已存在的 ai 行（suggested/confirmed/rejected）一律静默跳过**（line 112-118，rejected 不复活是有意行为）。→ **Q2 去重保证由它天然满足**，dream 直接复用。
- **`pipeline::stage_tag`**（pipeline.rs:467）：resolve `LlmTask::Tagging` → 提示词（`head_chars(text, LLM_INPUT_CHARS)`）→ `core.llm.chat_once(.., "tagging", .., Some(2048))` → `parse_tag_array`（pipeline.rs:507，容忍 ```json 围栏）→ `ai_suggest_tags`。→ 提取为共用 `suggest_tags_for_doc`，ingest 与 dream 共用。
- **`llm_usage`**（v1）：`chat_once` 内部 `record_usage` 记 `task='tagging'` 的 `prompt_tokens`/`completion_tokens`；**`cost_estimate` 列恒为 NULL**（record_usage 不落成本；成本在聚合时由 tokens × `price_table` 算出——见 usage_stats 命令）。→ **dream 自行按 `SUM(tokens) × price_table[tagging模型]` 计算成本**（估算与 run 中护栏同口径）。`Price` = ¥/百万 token（`prompt_per_1m`/`completion_per_1m`）。
- **JobRunner**：`register(kind, handler)`、`Handler=Arc<Fn(&JobCtx,&Job)->Result<()>>`、`jobs:changed` 事件桥、`enqueue`/防重入队（同 `enqueue_reembed`）均就绪。
- **dream_runs**（v2，图谱子项目建）：`id, started_at, finished_at, status, stats TEXT, report_doc_id, cost_estimate`。复用，不新增迁移。
- **settings**（settings.json + Mutex，§5.x）：`price_table` 已在；新增标量字段须 `#[serde(default=...)]`（兼容旧文件）。

## 4. 数据模型

- **不新增迁移**（dream_runs 已在 v2）。
- `settings.rs` 新增 `dream_cost_cap: f64`（单次 run 费用上限，`#[serde(default = "default_dream_cost_cap")]`，默认 `5.0`——宽松，套 price_table 估算口径，非账单）。
- `dream_runs` 用法：run 起插一行（started_at、status='running'）；结束 UPDATE（finished_at、status `'ok'|'partial'|'failed'`、stats、cost_estimate=实际累计）。`stats` JSON：`{processed, suggested, docs_with_suggestions, aborted_at_cap}`。

## 5. dream 引擎（`crates/core/src/dream/`）

模块：`mod.rs`（类型 + 编排 + handler/enqueue）、`estimate.rs`（缺口与估费）。

### 5.1 缺口与估费（estimate.rs）
```rust
pub struct DreamEstimate { pub docs: i64, pub est_tokens: i64, pub est_cost: Option<f64> }

/// 缺口文档：有正文且无 confirmed/suggested 标签行。
pub fn eligible_doc_ids(db: &Db) -> Result<Vec<i64>>;   // SELECT id FROM documents d WHERE d.text IS NOT NULL
                                                        // AND NOT EXISTS (doc_tags WHERE doc_id=d.id AND status IN ('confirmed','suggested'))
pub fn estimate(db: &Db, settings: &Settings) -> Result<DreamEstimate>;
```
- `est_tokens` = Σ 缺口文档 `min(chars, LLM_INPUT_CHARS) + 固定提示开销`（中文 ~1 char/token，同 reembed 口径；仅估输入侧，输出 ~100 token 忽略）。
- tagging 模型名 = `task_models.tagging.model`（未绑定则取该 provider 默认 model）。`est_cost = est_tokens / 1_000_000 × price_table[model].prompt_per_1m`；**price_table 查不到该 model → `None`**（弹窗显示「费用未知（模型无定价）」，护栏无法约束——可接受）。

### 5.2 标签建议提取（共用）
从 `pipeline::stage_tag` 提取 `pub fn suggest_tags_for_doc(core: &AppCore, doc_id: i64, text: &str) -> Result<usize>`（resolve Tagging → chat_once → parse_tag_array → ai_suggest_tags，返回新增数）。`stage_tag` 改为调用它（行为不变，回归 ingest_llm_stages 测试）。`parse_tag_array` 一并提升为该模块可见。

### 5.3 编排（mod.rs）
```rust
pub struct DreamStats { pub processed: usize, pub suggested: usize, pub docs_with_suggestions: usize, pub aborted_at_cap: bool }
pub fn run_dream(core: &AppCore) -> Result<DreamStats>;
pub fn dream_handler(core: Arc<AppCore>) -> Handler;       // Arc::new(move |_ctx,_job| run_dream(&core).map(|_| ()))
pub fn enqueue_dream(db: &Db) -> Result<Option<i64>>;      // 防重入队：kind='dream' 有 queued/running 则 None
```
`run_dream`：
1. `run_start = now_ms()`；插 dream_runs（status='running'）→ `run_id`。
2. 读 `dream_cost_cap`（block-scope 取出即放锁，settings Mutex 不跨网络调用）。
3. `eligible_doc_ids`；逐文档：取 text → `suggest_tags_for_doc`（累加 suggested、processed、docs_with_suggestions when added>0）。
4. **每文档边界算累计实际 cost**：`SELECT COALESCE(SUM(prompt_tokens),0), COALESCE(SUM(completion_tokens),0) FROM llm_usage WHERE ts >= run_start AND task='tagging'` → `cost = pt/1e6×prompt_per_1m + ct/1e6×completion_per_1m`（用本 run 的 tagging model 价；price_table 无该 model → 成本视为 0，护栏不约束，与「费用未知」一致）；`cost > cap` → 置 `aborted_at_cap=true`、跳出循环（partial）。（口径：按 ts 窗口求和；并发 ingest 的打标会一并计入使护栏略早触发——安全方向，可接受。不用 `llm_usage.cost_estimate`——record_usage 不落它。）
5. finalize：UPDATE dream_runs（finished_at、status `partial` if aborted else `ok`、stats JSON、cost_estimate=累计实际）。
6. 整个 run 不在事务内（逐文档 ai_suggest_tags 各自事务，与 ingest 一致；崩溃留部分建议无害、下次 run 续补）。
- 注册 `jobs.register("dream", dream::dream_handler(core.clone()))`。

## 6. 命令层（`src-tauri/src/commands_dream.rs`）
- `dream_estimate() -> DreamEstimate`（缺口数 + token/费用预估，供确认弹窗）。
- `dream_run() -> Option<i64>`（`enqueue_dream`；已有活跃 run 返回 None）。
- `dream_runs_list(limit) -> Vec<DreamRunRow>`（历史：id/started/finished/status/stats/cost）。
- `dream_run_detail(run_id) -> Vec<DocSuggestion>`（该 run 后「仍待确认的新建议」清单：doc_id/title/标签名——按 `doc_tags.created_at >= run.started_at AND origin='ai' AND status='suggested'` 关联；用户已确认/拒绝的自然移出清单。口径：时间窗关联，并发 ingest 的建议理论上会混入，可接受；精确归属待将来给 doc_tags 加 run_id，本块不做）。
- 注册进 generate_handler；spawn_blocking（含 LLM/DB）。

## 7. 前端（`ui/src/pages/Dream.tsx`）
- 新增路由 `/dream` + 导航项「整理」（图标如 `ThunderboltOutlined`/`BulbOutlined`）。
- 「立即整理」按钮 → 调 `dreamEstimate` → `Modal` 显示「预计 N 文档 / ~X tokens / ~¥Y（上限 ¥Z）」（Y>Z 标红；Y 未知显示「费用未知」）→ 确认 → `dreamRun()`（None → message「已有整理任务进行中」）。`confirmLoading` 防双击。
- run 历史表（`dream_runs_list`）：时间/状态(ok/partial/failed)/processed/suggested/cost。
- 最近 run 报告：统计 + **「有新建议的文档」清单（`dream_run_detail`）→ 点击 `nav('/doc/:id')` 用既有流确认**。
- `jobs:changed` 事件已会失效查询；本页查询键 `["dream"]`，在 events.ts 的监听里追加失效 `["dream"]`。
- api：`dreamEstimate/dreamRun/dreamRunsList/dreamRunDetail`；types：`DreamEstimate/DreamRunRow/DocSuggestion`。

## 8. FR-404 合规
- dream 仅调 `ai_suggest_tags`（INSERT ai/suggested）；**任何新增 SQL 不得 UPDATE/DELETE `doc_tags WHERE origin='user'`**（grep 可审计，承接 §5.4 清单）。
- **测试红线**：构造若干 user 确认标签 + 跑一次 run，断言 `doc_tags WHERE origin='user'` 集合（doc_id,tag_id 对）run 前后完全一致。

## 9. 测试（TDD）
- `eligible_doc_ids`：选 0 confirmed+0 suggested 的；有 user 确认或 ai suggested 的跳过；**rejected-only 仍纳入**；无正文跳过。
- `run_dream`（mock LLM，wiremock 同 ingest_embed 套路）：缺口文档得 suggested 行；已治理文档不动；**user 标签集合零变化（FR-404 红线）**；已 rejected 标签不被重提（ai_suggest_tags 去重）。
- 成本护栏：设极低 `dream_cost_cap` → run 在文档边界中止（`aborted_at_cap=true`、status='partial'、剩余文档无建议）；`estimate` 数值随缺口数单调。
- `dream_runs` 记录 started/finished/stats/cost；`enqueue_dream` 防重入队（有 running 返回 None）。
- `suggest_tags_for_doc` 提取后 `stage_tag` 行为不变（ingest_llm_stages 回归）。
- `dream_run_detail`：只列该 run 期间新增 suggested 的文档。

## 10. 文件清单
| 动作 | 文件 | 职责 |
|---|---|---|
| 新建 | `crates/core/src/dream/mod.rs` | 编排 run_dream + handler + enqueue + 类型 |
| 新建 | `crates/core/src/dream/estimate.rs` | eligible_doc_ids + estimate |
| 修改 | `crates/core/src/lib.rs` | `pub mod dream;` |
| 修改 | `crates/core/src/ingest/pipeline.rs` | 提取 `suggest_tags_for_doc`（+ `parse_tag_array` 可见性）；`stage_tag` 改调它 |
| 修改 | `crates/core/src/settings.rs` | `dream_cost_cap` + default |
| 修改 | `src-tauri/src/lib.rs` | 注册 dream handler + 4 命令 |
| 新建 | `src-tauri/src/commands_dream.rs` | dream_estimate/run/list/detail |
| 修改 | `ui/src/api/{commands,types,events}.ts` | API/类型/`["dream"]` 失效 |
| 新建 | `ui/src/pages/Dream.tsx` | 整理页 |
| 修改 | `ui/src/App.tsx` | 路由 + 导航 |
| 新建 | `crates/core/tests/dream.rs` | 引擎/护栏/FR-404/缺口/报告测试 |
| 新建 | `docs/auto-dream-sp1-验收清单.md` | 验收门禁 |

## 11. 与后续 SP 的衔接
- dream 引擎做成「逐任务」可扩展形状：SP-2 周期摘要、SP-3 调度+回滚、SP-4 实体抽取 各加 dream 任务 / 扩展 run 编排。
- `dream_runs.report_doc_id` 留待 SP-2（周期摘要本就是文档）。
- 成本护栏（estimate + cap + 边界中止）为所有未来 LLM dream 任务复用。
