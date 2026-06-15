# Auto-dream SP-4b 概念实体与关系抽取 设计

> Auto-dream FR-402 v2 的第二块。SP-1（补荐标签）、SP-2（周期回顾）、SP-3（调度+取消+回滚）、SP-4a（重复内容合并建议）已交付并合并 master（HEAD 90cfab9，246 测试）。SP-4 v2 三块经评估为独立子项目：SP-4a 已交付；本设计是**概念实体与关系抽取**；矛盾检测（SP-4c）留最后。经 brainstorming 确认。

## 1. 背景与范围

FR-402 v2 之二：**概念实体与关系抽取**——用 LLM 从文档抽取概念实体（人物/组织/概念/项目…）及实体间有向关系，建议给用户确认。

**本子项目做**：逐文档 LLM 抽取（dream job kind=`entity`，复用 Tagging 模型绑定、SP-1 式逐文档成本护栏）→ 落 `entities`/`doc_entities`/`entity_relations` 三表（建议→确认/忽略）→ /dream「实体与关系」区统一评审。

**不做（YAGNI / 后续）**：知识图谱可视化加实体节点（/graph 的 GraphNode node_type 改造留后续）、模糊实体归并（仅精确同名）、关系自动推理、新旧观点矛盾检测（SP-4c 独立子项目）。

## 2. 迁移 v5（唯一 schema 变更）

镜像既有 tags/doc_tags 双表模式（实体≈「带类型+关系的标签」）：
```sql
-- v5: 概念实体与关系抽取。
CREATE TABLE entities (
  id          INTEGER PRIMARY KEY,
  name        TEXT NOT NULL UNIQUE,    -- 跨文档按精确同名归并（同 tags.name）
  entity_type TEXT,                    -- LLM 给的类型（人物/组织/概念/项目…），可空、自由文本、首次写入
  created_at  INTEGER NOT NULL
);
CREATE TABLE doc_entities (            -- 文档↔实体「提及」（建议→确认，完全镜像 doc_tags）
  doc_id     INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
  entity_id  INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
  origin     TEXT NOT NULL CHECK (origin IN ('user','ai')),
  status     TEXT NOT NULL CHECK (status IN ('confirmed','suggested','rejected')),
  run_id     INTEGER REFERENCES dream_runs(id),
  created_at INTEGER NOT NULL,
  PRIMARY KEY (doc_id, entity_id, origin)
);
CREATE TABLE entity_relations (        -- 实体↔实体有向关系（建议→确认）
  id            INTEGER PRIMARY KEY,
  src_entity_id INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
  dst_entity_id INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
  relation      TEXT NOT NULL,         -- 简短中文动词短语
  origin        TEXT NOT NULL CHECK (origin IN ('user','ai')),
  status        TEXT NOT NULL CHECK (status IN ('confirmed','suggested','rejected')),
  doc_id        INTEGER REFERENCES documents(id) ON DELETE CASCADE,  -- 出处文档
  run_id        INTEGER REFERENCES dream_runs(id),
  created_at    INTEGER NOT NULL,
  UNIQUE (src_entity_id, dst_entity_id, relation, origin)
);
```
- `MIGRATIONS` 追加 v5（第 5 项）。**迁移槽顺延：P1 记忆系统改为 v6。**
- `entities` 表本身无 status（同 tags 表）；建议→确认的状态全在 `doc_entities`/`entity_relations` 的 status 列。

## 3. 抽取（`crates/core/src/dream/entity.rs`，kind=`entity`）

### 3.1 缺口文档
`text IS NOT NULL AND NOT EXISTS (SELECT 1 FROM doc_entities WHERE doc_id=d.id AND status IN ('confirmed','suggested'))`——重跑跳过已抽取过的文档（同 SP-1 缺口语义；rejected-only 仍纳入重抽）。

### 3.2 逐文档 LLM 抽取
- `resolve(LlmTask::Tagging)`（复用 Tagging 绑定，无新增 provider 配置）；失败 → 记 failed run、返回 Ok。
- prompt：「从内容提取概念实体（每个含 name 与 type，type 如 人物/组织/概念/项目）及实体间有向关系，输出 JSON：`{"entities":[{"name":"..","type":".."}],"relations":[{"src":"..","dst":"..","relation":".."}]}`，relation 用简短中文动词短语，src/dst 必须是 entities 里的 name。只输出 JSON，不要解释或代码块标记。」+ `head_chars(text, LLM_INPUT_CHARS=3000)`。
- `chat_once(&resolved, "entity", &[user msg], Some(4096))`（实体+关系 JSON 比标签数组大，留足额度）。
- 解析：剥 ```json 围栏 → `serde_json` 解析为 `{entities, relations}`；容错——解析失败/空 → 跳过该文档（`tracing::warn`），不崩、不计入产出。

### 3.3 落库（单文档一写事务）
- 每实体：`INSERT OR IGNORE INTO entities(name, entity_type, created_at)`（同名已存在则保留首次 type）→ 取 entity_id（**注：INSERT OR IGNORE 命中既有行时 `last_insert_rowid` 不可靠，故落库后一律按 `SELECT id FROM entities WHERE name=?` 取 entity_id**）；`INSERT OR IGNORE INTO doc_entities(doc_id, entity_id, 'ai', 'suggested', run_id, now)`。
- 每关系：把 src/dst name 映射到本文档本次抽取的 entity_id（不在本次实体集 → 丢弃该关系）；`INSERT OR IGNORE INTO entity_relations(src_entity_id, dst_entity_id, relation, 'ai', 'suggested', doc_id, run_id, now)`。
- `INSERT OR IGNORE` + UNIQUE 保证已 confirmed/rejected 的建议重跑不复活（同 SP-1/SP-4a）。

### 3.4 编排 + 护栏
`run_entity(core) -> EntityStats{processed, entities, relations, docs_with, aborted_at_cap}`：插 dream_runs(kind='entity', running) → resolve → 读 cap/price → 缺口文档循环（载 text → 抽取落库 → 累计）→ 每文档后 `run_cost(db, run_start, "entity", &price) > cap` 则 `aborted_at_cap` break → finalize ok/partial；resolve 失败 → failed。`entity_estimate(db, settings)` 估费（缺口数、token 估同 SP-1 口径、费用按 Tagging 绑定模型定价）。
`entity_handler(core: Arc<AppCore>)`（需完整 core 跑 LLM）+ `enqueue_entity(db)`（kind='entity' 防重入队）+ lib.rs 注册。

## 4. 评审（/dream「实体与关系」区，建议→确认/忽略）

- `list_entity_suggestions(db, limit) -> Vec<DocEntitySuggestion{doc_id, title, entities:[{entity_id, name, entity_type}]}>`：按文档分组列待确认（doc_entities status='suggested'）实体。
- `list_relation_suggestions(db, limit) -> Vec<RelationSuggestion{id, src_name, dst_name, relation}>`：待确认（status='suggested'）关系。
- `resolve_entity_suggestion(db, doc_id, entity_id, accept) -> bool`：`UPDATE doc_entities SET status=? WHERE doc_id=? AND entity_id=? AND origin='ai' AND status='suggested'`（accept→'confirmed' 否则 'rejected'）。镜像 `tags::user_resolve_suggestion`。
- `resolve_relation_suggestion(db, rel_id, accept) -> bool`：`UPDATE entity_relations SET status=? WHERE id=? AND origin='ai' AND status='suggested'`。
- 命令（薄封装 spawn_blocking）：`entity_estimate/entity_run/entity_list/entity_resolve/relation_resolve` + 注册。
- 前端 `/dream`「实体与关系」区：「抽取实体」按钮 → estimate → 确认弹窗（缺口数/tokens/费用或「费用未知」）→ entity_run；下方两列表——实体（按文档分组，每项确认/忽略，标题链接 /doc/:id）+ 关系三元组（src —关系→ dst，确认/忽略）。`jobs:changed` 已失效 `["dream"]`。AntD v6（orientation/useApp/无 any/ColumnsType）。

## 5. rollback 扩展（与 SP-3/SP-4a 一致）

`rollback_run` 加 `kind="entity"` 臂：删该 `run_id` 仍为 `'suggested'` 的 `doc_entities` 与 `entity_relations`（confirmed/rejected 保留）；`RollbackOutcome` 加 `removed_entities: usize`、`removed_relations: usize`（前端类型同步、撤销文案带上）。其余 kind 不变。**改 SP-3 已并入 master 的 rollback.rs + 前端类型，需回归 SP-3/SP-4a 全套回滚测试。**（孤儿 entities——无任何 doc_entities 引用——不清，无害，YAGNI。）

## 6. FR-404 红线

实体/关系全在 AI 图层：抽取只 `INSERT OR IGNORE`（entities 无 status；doc_entities/entity_relations origin='ai' status='suggested'）；确认只把 `origin='ai' AND status='suggested'` 翻 confirmed/rejected；rollback 只删 `origin='ai' status='suggested'`。**绝不 UPDATE/DELETE origin='user' 或用户已 confirmed/rejected 的行。** 验收：一次抽取 + 确认/忽略前后不触 documents/doc_tags；`origin='user'` 集合零变化（本期无 user 行，应恒空且不被创建）；**因 user 行为空，红线主体落在 confirmed-ai：已 `confirmed` 的 ai 行绝不被后续抽取（INSERT OR IGNORE 跳过）、resolve（仅翻 suggested）或 rollback（仅删 suggested）改动/删除**。

## 7. 错误处理

| 情形 | 行为 |
|---|---|
| 未配置 Tagging 模型 | 记 failed run，返回 Ok（不刷屏重试） |
| 某文档 LLM 返回空/JSON 解析失败 | 跳过该文档（warn），继续下一篇；不崩 |
| 关系 src/dst 不在本次实体集 | 丢弃该关系（不建悬空关系） |
| 空缺口（无未处理文档） | 记 ok run，无产出 |
| 估费 > cap | 边界中止，记 partial、aborted_at_cap |
| 重跑已 confirmed/rejected 的实体/关系 | INSERT OR IGNORE 跳过，不复活 |
| 删文档 | ON DELETE CASCADE 清其 doc_entities + 出处该文档的 entity_relations |

## 8. 测试策略（`crates/core/tests/dream_entity.rs`，mock LLM 仿 dream/dream_summary）

- 迁移：entities/doc_entities/entity_relations 表 + 约束（UNIQUE、CHECK status/origin、CASCADE）。
- 解析：`{entities,relations}` 正常解析；剥 ```json 围栏；relation 端不在实体集 → 丢弃；空/坏 JSON → 跳过。
- 缺口：纳入未处理 + rejected-only，排除已 confirmed/suggested、无正文。
- `run_entity`：mock 返回固定实体+关系 → 产出 suggested doc_entities + entity_relations + entities 去重（同名一行）、kind='entity' ok run、缺口跳过已处理、**FR-404 origin='user' 零变化 + 不触 doc_tags**。
- 估费：tokens 计数 + 定价/无定价。
- 成本护栏：低 cap → partial 边界中止。
- list/resolve：list 仅 suggested + 分组/三元组；resolve 翻 confirmed/rejected 仅 ai/suggested、幂等。
- 删文档级联清 doc_entities/entity_relations。
- rollback kind='entity'：删本 run suggested 实体/关系，留 confirmed；+ SP-3/SP-4a 回滚回归。
- enqueue_entity 防重入队。
- 测试造 LLM：mock /chat/completions 返回 JSON content（仿 dream_summary 的 summary_env）。

## 9. 复用与不变量
- **复用**：dream job 框架（kind/防重入队/handler/JobRunner/调度/取消）、dream_runs(+kind)、`run_cost(task)`/`finalize`/`dream_cost_cap`/估费口径（SP-1）、`chat_once`/`router::resolve(Tagging)`、tags/doc_tags 双表 + `user_resolve_suggestion` 确认模式、`head_chars`、SP-3 rollback 框架（加 kind 臂）、/dream 整理页、`jobs:changed`、delete_document 级联。
- **不变量**：FR-404（仅 AI 图层、零触用户数据）；INSERT OR IGNORE + UNIQUE 防重/不复活；kind 取值新增 `'entity'`；实体精确同名归并；`cost_estimate` 列恒 NULL（成本现算）；提交中文+Co-Authored-By 路径限定；勿动 src-tauri/Cargo.toml CRLF churn。

## 10. 后续
SP-4c 新旧观点矛盾检测（最难/最贵，最后做）。知识图谱可视化实体节点（GraphNode node_type）、模糊实体归并视需要再做。
