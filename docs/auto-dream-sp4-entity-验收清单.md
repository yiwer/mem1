# Auto-dream SP-4b 概念实体与关系抽取 验收清单

## 自动化（本次结果）
| 验项 | 命令 | 结论 |
|---|---|---|
| 全量测试 | `cargo test --workspace` | ✅ 255 passed, 0 failed, 1 ignored |
| clippy | `cargo clippy --workspace --all-targets -- -D warnings` | ✅ 零警告 |
| 前端构建 | `cd ui && npm run build` | ✅ 通过 |
| eslint | `cd ui && npm run lint` | ✅ 零错误 |

## 核心测试覆盖
- [x] 迁移 v5：entities/doc_entities/entity_relations 表 + UNIQUE/CHECK
- [x] parse_extracted：普通/```json 围栏/缺 type/坏 JSON/前缀散文/尾随散文越界/relations 缺失默认空
- [x] entity_estimate：缺口计数 + 定价/无定价
- [x] run_entity：产 suggested 实体+关系、entities 同名去重、悬空关系丢弃、kind='entity' ok、**FR-404 零触 doc_tags（且用户已确认标签原样保留）**、缺口跳过已处理
- [x] 成本护栏：price=None 不误判（run 完为 ok）；逐文档边界判停语义同 SP-1
- [x] list（按文档分组/关系三元组，仅 suggested）+ resolve（仅 ai/suggested 翻 confirmed/rejected，幂等）
- [x] 删文档 ON DELETE CASCADE 清 doc_entities/entity_relations
- [x] rollback kind='entity' 删 suggested 留 confirmed（双表合一事务）+ SP-3/SP-4a 回滚回归
- [x] enqueue_entity 防重入队

## 人工冒烟（dev 运行，需配置 Tagging provider）
- [ ] /dream「抽取实体」→ 估费弹窗 → 任务中心见 entity 任务 → 完成后「实体与关系」区出现实体（按文档）+ 关系
- [ ] 实体「确认」/「忽略」→ 状态翻转、列表更新；点文档标题跳详情页
- [ ] 关系「确认」/「忽略」→ 同上
- [ ] 删除一篇文档 → 其实体提及/出处关系消失
- [ ] /dream 历史「撤销」一条 entity run → 其 suggested 实体/关系消失（已确认的保留）
- [ ] 抽取 + 确认前后，文档与其标签（doc_tags）不变（FR-404）

记录人：____  日期：2026-06-15  结论：通过 / 不通过
