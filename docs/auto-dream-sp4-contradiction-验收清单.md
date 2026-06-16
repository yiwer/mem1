# Auto-dream SP-4c 新旧观点矛盾检测 验收清单

## 自动化（本次结果）
| 验项 | 命令 | 结论 |
|---|---|---|
| 全量测试 | `cargo test --workspace` | ✅ 267 passed, 0 failed, 1 ignored |
| clippy | `cargo clippy --workspace --all-targets -- -D warnings` | ✅ 零警告 |
| 前端构建 | `cd ui && npm run build` | ✅ 通过 |
| eslint | `cd ui && npm run lint` | ✅ 零错误 |

## 核心测试覆盖
- [x] 迁移 v6：contradictions 表 + UNIQUE/CHECK
- [x] parse_verdict：普通/```json 围栏/缺字段默认/坏 JSON
- [x] candidate_pairs：高相似入选、低相似排除、canonical a<b、**已判对排除**、降序
- [x] contradiction_estimate：候选计数 + 定价/无定价
- [x] run_contradiction：矛盾→suggested+summary、不矛盾→none、kind='contradiction' ok、**FR-404 零触 doc_tags（用户已确认标签原样保留）**、**已判对二次 run pairs_judged=0（不重判烧钱）**
- [x] 成本护栏：低 cap→partial；MAX_PAIRS_PER_RUN 上限
- [x] list（仅 suggested，none/dismissed 不列）+ dismiss（幂等）
- [x] 删文档 ON DELETE CASCADE 清 contradictions
- [x] rollback kind='contradiction' 删 run 的 suggested+none 留 dismissed（单事务）+ removed_contradictions 计 suggested + SP-3/4a/4b 回归
- [x] enqueue_contradiction 防重入队

## 人工冒烟（dev 运行，需配置 Tagging provider + 已嵌入文档）
- [ ] /dream「检测矛盾」→ 估费弹窗（pairs/tokens/cost）→ 任务中心见 contradiction 任务 → 完成后「矛盾」区出现疑似矛盾对（两标题 + 冲突点摘要 + 置信度）
- [ ] 「忽略」一对 → 该对消失、列表更新；点标题跳详情页
- [ ] 再次「检测矛盾」→ 已判过的对不重判（pairs 减少/为 0）
- [ ] 删除矛盾对中一篇 → 该矛盾行消失
- [ ] /dream 历史「撤销」一条 contradiction run → 其 suggested 矛盾消失（已忽略的保留）
- [ ] 检测前后，文档与其标签（doc_tags）不变（FR-404）

记录人：____  日期：2026-06-16  结论：通过 / 不通过
