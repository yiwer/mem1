# Auto-dream SP-2 周期摘要 设计

> 子项目：Auto-dream 引擎第 2 块。SP-1（缺口文档补荐标签 + 成本护栏）已交付并合并 master（HEAD 7dde168，214 测试）。本设计经 brainstorming 确认后落库。

## 1. 背景与范围

FR-402 v1 三产出之一：**周期摘要（周/月回顾文档）**——把一段时间内新增的资料/会话浓缩成一篇人类可读的回顾文档。

**本子项目做**：手动触发（与 SP-1「立即整理」同形，自动调度属 SP-3）的滚动窗口周/月回顾——预估 → 确认 → 后台单次 LLM roll-up → 产出一篇回顾文档（落 `documents`、进检索/图谱）、回填 `dream_runs.report_doc_id`、整理页可见可点开。

**不做（YAGNI / 后续 SP）**：自动调度与「立即整理」之外的定时（SP-3）；版本回滚（SP-3）；map-reduce 分批摘要；月窗口超长时的自适应分批；实体/矛盾抽取（SP-4）；详情页「周期回顾」徽标（标题前缀已足够标识，留待后续）。

## 2. 触发与时间窗

- **触发**：整理页 `/dream` 新增「周期回顾」区，两个按钮「生成周回顾」「生成月回顾」。点击先估费 → 确认弹窗 → 入队后台 job。
- **窗口（滚动）**：`Period::Week → since = now - 7天`；`Period::Month → since = now - 30天`。窗口 = `[since, now]`，按 `documents.uploaded_at` 取。
- 常量：`WEEK_DAYS = 7`、`MONTH_DAYS = 30`（计划阶段可调）。

## 3. 数据模型（零迁移）

复用既有表，**不新增迁移**：

- **回顾文档 = `documents` 一行**，`source = 'note'`（复用既有合法取值，免重建 CHECK 约束）。`title = "周回顾 · 6月8日~6月14日"` / `"月回顾 · …"`；`text = LLM 回顾正文（Markdown）`；`summary = 正文前 150 字`；`uploaded_at = created_at = updated_at = now`。
- **run 记录 = `dream_runs` 一行**（SP-1 同表）：`started_at/finished_at/status/stats(JSON)/cost_estimate`，并**回填 `report_doc_id = 新回顾文档 id`**（该 FK 列本就为周期摘要预留）。
- **「是否周期回顾」的判定**：一篇文档是周期回顾 ⟺ 它被某条 `dream_runs.report_doc_id` 引用。无需新增列/新 source。
- **排除递归**：窗口候选集**排除**已是回顾的文档（`id NOT IN (SELECT report_doc_id FROM dream_runs WHERE report_doc_id IS NOT NULL)`），避免「回顾摘要回顾」。

## 4. 模块与接口

### 4.1 `crates/core/src/dream/summary.rs`（新）

```rust
/// 周期窗口。serde 小写上线（"week"/"month"）。
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Period { Week, Month }
impl Period { fn days(self) -> i64 { match self { Week => 7, Month => 30 } } }

/// 一篇候选文档的紧凑表示（构造 roll-up 输入用）。
struct DocRep { id: i64, title: String, summary: Option<String>, text: Option<String>, uploaded_at: i64 }

/// 估费结果（供确认弹窗）。
#[derive(Serialize, PartialEq)]
pub struct SummaryEstimate { pub period: Period, pub docs: i64, pub est_tokens: i64, pub est_cost: Option<f64> }

/// run 统计（落 dream_runs.stats）。
#[derive(Default, PartialEq)]
pub struct SummaryStats { pub docs: usize, pub used: usize, pub dropped: usize,
                          pub aborted_at_cap: bool, pub doc_id: Option<i64> }

pub fn eligible_docs(db: &Db, since: i64) -> Result<Vec<DocRep>>;   // 见 §3 排除规则，按 uploaded_at DESC
pub fn estimate_summary(db: &Db, period: Period, settings: &Settings) -> Result<SummaryEstimate>;
pub fn run_summary(core: &AppCore, period: Period) -> Result<SummaryStats>;  // 同步上下文调用（JobRunner worker）
pub fn summary_handler(core: Arc<AppCore>) -> Handler;               // kind = "dream_summary"
pub fn enqueue_summary(db: &Db, period: Period) -> Result<Option<i64>>;  // 防重入队，已有活跃→None
```

### 4.2 输入构造（混合紧凑 + 显式上限）

- 每篇 `rep`：有非空 `summary` → `「{title}」：{summary}`；否则 → `「{title}」：{head_chars(text, PER_DOC_CHARS)}`。`PER_DOC_CHARS = 200`。
- **总预算上限**：按 `uploaded_at DESC` 累加 rep，超 `MAX_INPUT_CHARS = 24000` 即停；被丢弃的较旧文档计入 `stats.dropped`（**不静默截断**，报告里写明「另有 N 篇较早资料未纳入」）。
- prompt（中文 roll-up）：给出「过去一周/月新增资料清单（标题+摘要/片段）」，要求输出结构化回顾正文（总览一句 → 按主题 3–6 条要点、每条注明涉及标题 → 结尾可跟进方向），只输出 Markdown 正文。
- 注：`head_chars` 现为 `pipeline.rs` 私有；计划阶段提升为 `pub(crate)` 或在 `summary.rs` 内联等价的按字符截断（二选一，避免重复实现）。
- LLM 调用：`chat_once(&resolved, "periodic_summary", &[user msg], Some(4096))`（max_tokens 计划可调；回顾比 150 字摘要长，留足额度）。

### 4.3 `run_summary` 编排

1. 插 `dream_runs(started_at, status='running')` → `run_id`。
2. `resolve(LlmTask::Summary)`（复用既有 summary 绑定）；失败 → `finalize(failed)`、返回 `Ok(default)`（不刷屏重试，仿 SP-1）。
3. 读 `dream_cost_cap` 与 `price_table[resolved.model]`。
4. `eligible_docs(db, now - period.days())`：
   - **空窗口** → `finalize(ok)`，`stats.docs=0`，**不调用 LLM、不产出文档**（report_doc_id 留空）。
   - 估费（同 §4.2 紧凑输入）`est_cost > cap` → `finalize(partial)`、`stats.aborted_at_cap=true`、**不调用 LLM、不产出文档**。
5. 构造 prompt → 单次 `chat_once(…, "periodic_summary", …)`；返回为空/解析失败 → `finalize(failed)`、不产出文档。
6. 插回顾 `documents` 行（§3）→ 拿 `doc_id`；回填 `dream_runs.report_doc_id = doc_id`。
7. 入队 ingest 补齐 chunk/fts/embed/tag（跳过 parse/summary——text 与 summary 已终）；入队失败仅记 warn（文档仍可读，暂未进索引），不致 run 失败。
8. `cost = run_cost(db, run_start, &price)`；`finalize(ok)`，`stats = {docs, used, dropped, doc_id}`。

### 4.4 成本口径（复用 SP-1）

```
run_cost = SUM(prompt_tokens, completion_tokens)  -- llm_usage WHERE ts >= run_start AND task='periodic_summary'
           × price_table[model]   (¥/1M token；price=None → 0，无定价不约束)
```
`task='periodic_summary'` 与 ingest 的 per-doc `'summary'` 调用清晰隔离（即便回顾文档随后被 ingest 二次摘要也不混入本 run 计费）。`cost_estimate` 列恒 NULL 的事实沿用——成本由 tokens×price 现算。

### 4.5 成本护栏（FR-408）

单次 roll-up 调用无法「中途」中止 → 护栏为**前置预估**：`estimate_summary` 的 `est_cost > dream_cost_cap` 时 `run_summary` 直接中止（记 `partial`/`aborted_at_cap`，不调 LLM），前端提示「预计超过单次上限，请收窄窗口或在设置调高 dream_cost_cap」。`est_cost` 为 `None`（模型无定价）时**不约束**、照常生成（与 SP-1「无定价不约束」一致）。复用 SP-1 的 `dream_cost_cap`（单一旋钮）。

### 4.6 Tauri 命令 + 前端

- 命令（薄封装，spawn_blocking + 查询下沉 `core::dream`，仿 SP-1 commands_graph 模式）：
  - `summary_estimate(period) -> SummaryEstimate`
  - `summary_run(period) -> Option<i64>`（入队 job id；已有活跃→None）
  - `summary_list(limit) -> Vec<SummaryRow>`：`core::dream::report::list_summaries`——`dream_runs JOIN documents ON documents.id = dream_runs.report_doc_id`，返回 `{run_id, doc_id, title, created_at, status, cost}`，按 run_id DESC。
- 注册 `summary_handler` 于 `src-tauri/src/lib.rs`（紧随 dream 注册）。
- 前端 `/dream` 页加「周期回顾」区：两按钮 → `summary_estimate` → 估费确认弹窗（docs/tokens/费用或「费用未知」）→ `summary_run`，toast（null→「已有整理/回顾任务进行中」）。下方 `summary_list` 表格，每行「打开」跳 `/doc/:id`。`jobs:changed` 已失效 `["dream"]`，列表随 job 完成自动刷新。

## 5. 数据流

按钮 → `summary_estimate` → 确认弹窗 → `summary_run`（入队 `dream_summary`）→ JobRunner worker 跑 `run_summary` → 单次 LLM → 插回顾文档 + 回填 report_doc_id + 入队 ingest → `jobs:changed` → 前端刷新 → 点开 `/doc/:id` 读回顾（已可被搜索 / 在图谱中关联其所摘文档）。

## 6. FR-404 红线（硬约束）

周期回顾是 AI 产出。整个 run 只 INSERT `documents`/`chunks` 与 `ai_suggest_tags`（origin='ai'，INSERT OR IGNORE）；**绝不 UPDATE/DELETE `doc_tags WHERE origin='user'`**，绝不改用户分类。验收：一次完整 run 前后 `origin='user'` 标签集合零变化（集合比较，非计数）。

## 7. 错误处理

| 情形 | 行为 |
|---|---|
| 未配置 Summary 模型（resolve 失败） | 记 `failed` run，返回 Ok（不刷屏重试） |
| 窗口内无文档 | 记 `ok` run，无产出文档，report_doc_id 留空 |
| 估费 > cap | 记 `partial`/`aborted_at_cap`，不调 LLM、不产出文档 |
| LLM 返回空/解析失败 | 记 `failed` run，不产出文档 |
| ingest 入队失败 | 文档已插（仍可读），记 warn，run 仍 `ok`（暂未进索引，可后续重试） |

## 8. 测试策略（`crates/core/tests/dream_summary.rs`，mock LLM 仿 ingest_llm_stages）

- `eligible_docs`：窗口边界（uploaded_at < since 排除）、排除既有回顾文档、排除无正文。
- `estimate_summary`：紧凑输入 token 计数 + 定价/无定价（None）。
- `run_summary` 正常：窗口内文档 → 生成 `source='note'` 回顾文档、`report_doc_id` 回填、`dream_runs` 记 ok、**用户标签集合零变化（FR-404）**、ingest 已入队。
- `run_summary` 超 cap：低 `dream_cost_cap` → 记 partial、`aborted_at_cap`、无产出文档、**无 LLM 调用**（mock 未被命中）。
- `run_summary` 空窗口：记 ok、无文档。
- `run_summary` 未配置 Summary → 记 failed。
- 输入上限：文档数/字符超预算 → `stats.dropped > 0`、报告含未纳入说明。
- `enqueue_summary` 防重入队（kind='dream_summary'）。
- `report::list_summaries` 只列 `report_doc_id NOT NULL`，按 run_id DESC。

## 9. 复用清单与关键不变量

- **复用**：`dream_runs`（+ report_doc_id）、`run_cost`/`finalize`/`enqueue` 防重入队套路、`LlmTask::Summary` 绑定与 `router::resolve`、`chat_once`、`settings.price_table`/`dream_cost_cap`、ingest 管线（chunk/fts/embed/tag）、`jobs:changed` 事件桥、`ai_suggest_tags`、`head_chars`。
- **不变量**：FR-404（仅 AI 图层、用户标签零改写）；FR-104（标签建议 INSERT-only）；`cost_estimate` 列恒 NULL（成本现算）；新 job kind = `"dream_summary"`（与 SP-1 `"dream"` 区分）；提交路径限定（共享工作区并发）。

## 10. 后续 SP（衔接）
- SP-3：自动调度（每日/周期）、版本回滚（dream_runs 已带 run 行基础）。
- SP-4：实体/关系抽取、重复合并、矛盾检测。
