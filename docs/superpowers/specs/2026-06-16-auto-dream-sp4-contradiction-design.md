# Auto-dream SP-4c 新旧观点矛盾检测（contradiction）设计

> Auto-dream FR-402 v2 的第三块、也是最后一块（最难/最贵）。SP-1（补荐标签）、SP-2（周期回顾）、SP-3（调度+取消+回滚）、SP-4a（重复内容合并建议）、SP-4b（概念实体与关系抽取）已交付并合并 master（HEAD 5d48e83，全量 255 测试）。本设计经 brainstorming 确认。

## 1. 背景与范围

FR-402 v2 之三：**新旧观点矛盾检测**——找出知识库里相互矛盾的观点（如旧笔记说 X、新笔记说非 X），列出疑似矛盾对供用户处理。

**本子项目做**：后台 contradiction run——向量预筛同主题候选文档对 → 逐对一次 LLM 判定「是否含矛盾观点 + 置信度 + 冲突点一句话」→ 落 `contradictions` 表（每个判过的对一条 verdict 行）→ /dream 整理页「矛盾」区列出疑似矛盾对（两标题 + 冲突点摘要 + 置信度 + 「忽略」）；删除由用户在详情页用**现有删除护栏**完成。

**关键设计点（与 dedup 的本质差异）**：矛盾判定每对花一次 LLM，**故判过的对（无论结果）必须落库记账**，否则每次 run 重判同一对、重复烧钱。因此表里每个判过的对存一条 verdict 行，候选预筛排除「已判过的对」→ 每对一生只判一次。dedup 检测免费/确定性可重判，无此约束。

**不做（YAGNI / 后续）**：claim 级抽取后比对（最难，本期用文档级配对）、矛盾「确认」动作（纯提示，仅「忽略」）、自动调度（先手动触发）、矛盾进知识图谱可视化、跨语言/时间维度的复杂矛盾推理。

## 2. 迁移 v6（唯一 schema 变更）

```sql
-- v6: 新旧观点矛盾检测。每个判过的文档对一条 verdict 行（避免重判烧钱）。
-- 规范对 doc_a < doc_b。status: 'suggested'(LLM 判矛盾,待处理) / 'dismissed'(用户忽略) / 'none'(LLM 判不矛盾,存着只为下次跳过,永不展示)。
-- ON DELETE CASCADE：删任一文档即清掉相关行。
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
- 在 `MIGRATIONS` 数组追加 v6（user_version=index+1，第 6 项）。
- `db_open` 版本断言 5→6。
- **迁移槽顺延**：v6 被矛盾检测占用，将来 P1 记忆系统改为 v7。

## 3. 预筛（向量，零 LLM）

`crates/core/src/dream/contradiction.rs`：
- 复用 `crate::graph::build::doc_centroids(db) -> HashMap<i64, Vec<f32>>`（L2 归一化质心，已 pub）+ `crate::graph::build::similar_edges(centroids, top_k, tau) -> Vec<(i64,i64,f64)>`（规范对 a<b，已 pub，SP-4a dedup 已复用）。
- `candidate_pairs(db) -> Result<Vec<(i64,i64,f64)>>`：
  1. `doc_centroids` → `similar_edges(usize::MAX, CONTRA_TAU)`。`CONTRA_TAU: f32 = 0.80`（常量；比 dedup 0.92 低——矛盾只需同主题，非近重复）。
  2. **排除已判对**：读 `contradictions` 现有 (doc_a,doc_b) 对入 `HashSet`，过滤掉候选里已存在的（无论 status）→ 每对一生只判一次（省钱关键）。
  3. 按相似度 **降序**（最可能同主题的先判，配合配对上限优先判高价值对）。
- 复杂度 O(N²) 向量点积，个人库规模可接受，与 SP-graph/SP-4a 同量级；放后台 job 不阻塞 UI。

## 4. 运行（dream kind=`contradiction`，逐对 LLM + 成本护栏 + 配对上限）

`run_contradiction(core: &AppCore) -> Result<ContradictionStats>`，`ContradictionStats{ pairs_judged: usize, found: usize, aborted_at_cap: bool }`：
1. 插 `dream_runs(started_at, status='running', kind='contradiction')` → run_id。
2. `router::resolve(&settings, secrets, LlmTask::Tagging)`（复用 Tagging 绑定；失败 → `finalize 'failed'` 提前返回 default）。读 `dream_cost_cap` + `price_table.get(model)`。
3. `candidate_pairs(db)` → 降序候选。逐对：
   - 载两篇 `documents.text`（缺正文跳过，不计 pairs_judged）；各取 `head_chars(text, CONTRA_INPUT_CHARS=1500)`。
   - `chat_once(&resolved, "contradiction", &[判定 prompt], Some(512))` → `parse_verdict(raw) -> Option<Verdict{contradicts:bool, confidence:f64, summary:String}>`（剥围栏 + serde；失败 → 跳过该对不落行，warn——下次可重判）。
   - 一写：`INSERT OR IGNORE INTO contradictions(doc_a,doc_b,status,confidence,summary,run_id,created_at)`，`status = if contradicts {'suggested'} else {'none'}`，`summary/confidence` 填 LLM 输出（'none' 行也填，便于审计）。`pairs_judged += 1`；contradicts 时 `found += 1`。
   - **护栏**：每对后 `crate::dream::run_cost(db, run_start, "contradiction", &price) > cap` → `aborted_at_cap=true` break；或 `pairs_judged >= MAX_PAIRS_PER_RUN`（默认 200）→ break（不算 aborted_at_cap，记为正常上限）。
4. finalize ok/partial（aborted_at_cap 时 partial），`stats={pairs_judged, found, aborted_at_cap}`，cost 由 `run_cost(task='contradiction')` 计。
- `contradiction_handler(core: Arc<AppCore>)`（需完整 core 跑 LLM，镜像 dream_handler/entity_handler）+ `enqueue_contradiction(db) -> Result<Option<i64>>`（防重入队守卫 kind='contradiction'）；`src-tauri/src/lib.rs` 注册 handler。

**判定 prompt（要点）**：给两篇内容，要求判断是否表达**相互矛盾的观点/结论**（非仅措辞不同），输出 JSON `{"contradicts": bool, "confidence": 0~1, "summary": "一句话说明冲突点（若不矛盾留空）"}`，只输出 JSON。`CONTRA_INPUT_CHARS=1500`/篇。

## 5. 估费

`contradiction_estimate(db, settings) -> Result<ContradictionEstimate>`，`ContradictionEstimate{ pairs: i64, est_tokens: i64, est_cost: Option<f64> }`：
- `pairs` = `candidate_pairs` 长度（未判过的相似对数）。
- `est_tokens` ≈ pairs × (2 × CONTRA_INPUT_CHARS + PROMPT_OVERHEAD)。
- `est_cost` 由 `settings.task_models.tagging` 绑定模型在 `price_table` 的 `prompt_per_1m` 换算；无绑定/无定价 → None。
- 前端「检测矛盾」前展示 pairs/tokens/cost 供确认（逐对 LLM 贵，估费尤为重要）。

## 6. 处理（建议→忽略）

- `list_contradictions(db, limit) -> Vec<ContradictionPair>`：`status='suggested'` 的行，JOIN documents 取两标题；`ContradictionPair{ id, doc_a, title_a, doc_b, title_b, confidence, summary }`，按 confidence DESC。
- `dismiss_contradiction(db, id) -> Result<bool>`：`UPDATE contradictions SET status='dismissed' WHERE id=? AND status='suggested'`，返回是否命中（幂等）。
- 无「确认矛盾」动作——删除由用户在详情页用现有 `delete_document` 完成（`ON DELETE CASCADE` 自动清行）。
- 'none' 行永不出现在 list（仅供预筛跳过 + 审计）。

## 7. 命令 + 前端

- 命令（薄封装 spawn_blocking + core，仿 commands_dream 既有）：`contradiction_estimate() -> ContradictionEstimate` / `contradiction_run() -> Option<i64>`（入队）/ `contradiction_list(limit) -> Vec<ContradictionPair>` / `contradiction_dismiss(id) -> bool`；`lib.rs` 注册。
- 前端 `/dream` 加「矛盾」区：「检测矛盾」按钮 → `contradiction_estimate` → `modal.confirm`（pairs/tokens/cost；pairs=0 提示无新候选）→ `contradiction_run`（null→「已有检测任务进行中」toast）；下方建议对列表（每行：两篇标题 `Button type="link"` 跳 `/doc/:id` + 冲突点摘要 + 置信度百分比 + 「忽略」`Button` → `contradiction_dismiss` → 失效）。query key 以 `["dream"]` 打头自动随 `jobs:changed` 刷新。AntD v6：`App.useApp()`/`orientation`/无 any。

## 8. rollback 扩展（与 SP-3/4a/4b 一致）

`crates/core/src/dream/rollback.rs` 的 `rollback_run` 加 `kind="contradiction"` 臂：`DELETE FROM contradictions WHERE run_id=? AND status != 'dismissed'`（删本 run 的 suggested+none，**保留用户已 dismissed**）。`removed_contradictions` 计其中 `status='suggested'` 的删除数（用户可见的；'none' 行一并删但不计入展示数）——实现：先 `DELETE ... AND status='suggested'`（拿 changes 计数），再 `DELETE ... AND status='none'`（不计），合一事务（与 entity 臂双删合一事务范式一致）。给 `RollbackOutcome` 加 `removed_contradictions: usize`（第 6 字段；SP-3/4a/4b 幂等不破，`Default` 0）；前端 `RollbackOutcome` 类型同步加、撤销成功文案带上。其余 kind 行为不变。

## 9. FR-404 红线

contradiction 全程只 INSERT 自己的 AI 层表 `contradictions` + 读 `doc_centroids`/`documents.text`；「忽略」只翻该表 status；**绝不 INSERT/UPDATE/DELETE `documents`/`doc_tags`/`doc_entities`/任何用户数据**。删除由用户显式发起（现有删除护栏）。验收：run + dismiss 前后 documents 与 doc_tags 零变化（测试种 user/confirmed doc_tags 行验证原样保留）。

## 10. 错误处理

| 情形 | 行为 |
|---|---|
| 空库 / 无嵌入文档 | centroids 空 → 零候选 → ok run、无建议 |
| 候选对某篇无正文 | 跳过该对，不计 pairs_judged |
| LLM 调用失败 / 解析失败 | 跳过该对**不落行**（下次可重判）、warn，不毒化 run |
| 重跑已判对（含 dismissed/none） | `candidate_pairs` 预筛已排除 → 不重判、不重复烧钱；`UNIQUE(a,b)` 双保险 |
| 成本超 cap | 逐对边界 break，finalize partial |
| 配对数达 MAX_PAIRS_PER_RUN | break（正常上限，非 aborted_at_cap）；剩余候选下次 run 继续 |
| 用户删掉对中一篇 | `ON DELETE CASCADE` 自动清该 contradictions 行 |
| dismiss 不存在/已 dismissed 的 id | 返回 false，幂等 |

## 11. 测试策略（`crates/core/tests/dream_contradiction.rs`）

- 迁移：contradictions 表存在、约束（UNIQUE、CHECK status）。
- `candidate_pairs`：高相似入选、低相似（<tau）不入选、canonical (a<b)、**已判对排除**（表里已有则不再候选）、降序。
- `parse_verdict`：普通 / ```json 围栏 / 缺字段 / 坏 JSON → None。
- `run_contradiction`（mock LLM，仿 SP-4b entity_env）：mock 返回矛盾 → 落 'suggested' + summary/confidence；返回不矛盾 → 落 'none'；kind='contradiction' run ok；**FR-404 零触 doc_tags/documents（种 user/confirmed 标签验证保留）**；已判对二次 run 不重判（pairs_judged=0）。
- 成本护栏：低 cap → partial 边界中止；MAX_PAIRS_PER_RUN 上限停。
- `contradiction_estimate`：候选计数 + 定价/无定价。
- `list_contradictions` 仅列 suggested + 两标题；`dismiss_contradiction` 翻 status + 幂等；'none' 不出现在 list。
- 删除级联：`delete_document` 删一篇 → 其 contradictions 行消失。
- rollback：`kind='contradiction'` 删本 run suggested+none、留 dismissed；`removed_contradictions` 计 suggested 数；SP-3/4a/4b 回滚全回归（RollbackOutcome 现 6 字段，Default 幂等不破）。
- `enqueue_contradiction` 防重入队。
- mock LLM 构造：参考 SP-4b `entity_env`（wiremock /chat/completions 返回固定 JSON content + usage；AppCore::init + MemorySecretStore；push ProviderConfig + task_models.tagging 绑定）；嵌入向量构造参考 SP-graph/SP-4a 测试（SqliteVecIndex upsert_doc）。

## 12. 复用与不变量
- **复用**：`graph::build::doc_centroids` + `similar_edges`（预筛）、dream job 框架（kind/防重入队/handler 注册）、`dream_runs(+kind)`、`run_cost(task=)`/`finalize`/`dream_cost_cap`/逐项护栏（SP-1）、`chat_once`/`router::resolve`/`LlmTask::Tagging` 绑定（SP-4b）、`head_chars`、`delete_document`（级联）、`jobs:changed` 事件桥、/dream 整理页、SP-3 rollback 框架（kind 臂模式）、SP-4a dedup 的 list/dismiss 范式、SP-4b 的 mock env / 解析容错 / 单事务落库范式。
- **不变量**：FR-404（仅 AI 层、零触用户数据）；判过的对落库记账、每对一生只判一次（省钱）；**chat_once 内部经 record_usage 做 db.write，故 LLM 调用必须在落库 db.write 之外**（否则单写 actor 自死锁——同 SP-4b extract_doc）；kind 取值新增 `'contradiction'`；规范对 a<b + UNIQUE 防重；'none' 永不展示；contradiction 不接入 SP-3 自动调度（手动触发）；提交中文+Co-Authored-By 且路径限定；勿动 src-tauri/Cargo.toml CRLF churn；AntD v6。

## 13. 后续
SP-4 三块（实体抽取 / 重复合并建议 / 矛盾检测）至此全部交付，FR-402 v2 完结。可选后续：claim 级矛盾抽取（更精细定位）、矛盾进知识图谱可视化、contradiction 接入自动调度。之后回到 P1（JSONL 导入、记忆系统[迁移 v7]、MCP 补齐、导出）。
