# Auto-dream SP-4a 重复内容合并建议 验收清单

## 自动化（本次结果）
| 验项 | 命令 | 结论 |
|---|---|---|
| 全量测试 | `cargo test --workspace` | ✅ 246 passed, 0 failed, 1 ignored |
| clippy | `cargo clippy --workspace --all-targets -- -D warnings` | ✅ 零警告 |
| 前端构建 | `cd ui && npm run build` | ✅ 通过 |
| eslint | `cd ui && npm run lint` | ✅ 零错误 |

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
