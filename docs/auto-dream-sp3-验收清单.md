# Auto-dream SP-3 调度+取消+回滚 验收清单

## 自动化（本次结果）
| 验项 | 命令 | 结论 |
|---|---|---|
| 全量测试 | `cargo test --workspace` | ✅ 237 passed, 0 failed, 1 ignored |
| clippy | `cargo clippy --workspace --all-targets -- -D warnings` | ✅ 零警告 |
| 前端构建 | `cd ui && npm run build` | ✅ 通过（chunk >500kB advisory，非错误） |
| eslint | `cd ui && npm run lint` | ✅ 零错误 |

## 核心测试覆盖
- [x] 迁移 v3：dream_runs.kind 列 + 默认 'tagging'；run_dream/summary/graph 写正确 kind
- [x] Settings 调度字段默认关 + 旧文件回填
- [x] 调度到期：两关零入队 / 打标首次到期入队+防重 / 1 小时内不入队 / 周回顾 kind 区分 / 周期内不入队
- [x] 取消：dream_cancel 把排队 dream/summary job 标 'cancelled'；未取消 run 正常 ok
- [x] 回滚打标：删窗内 'suggested' ai、**保留 confirmed/rejected/user/窗外（FR-404 用户标签零变化）**、run 标 rolled_back
- [x] 回滚摘要：删回顾文档（先清 report_doc_id 避 FK，再级联删档）
- [x] 回滚幂等（再调零、状态仍 rolled_back）；graph kind 不被当 tagging 删标签

## 人工冒烟（dev 运行）
- [ ] 设置页开「自动打标=每日」→ 重启/等待 tick → 任务中心见 dream job 入队 → 完成
- [ ] 设置页「自动周期回顾=每周」→ 到期自动生成回顾
- [ ] 两开关都关 → 无任何后台 dream 任务（零 LLM）
- [ ] /dream 历史「撤销」一条打标 run → 该 run 窗内未确认 AI 建议消失，已确认的保留（FR-404）
- [ ] 「撤销」一条周期回顾 run → 回顾文档消失
- [ ] 运行中点「取消运行中」→ 打标在下一篇边界停（partial）

记录人：____  日期：2026-06-15  结论：通过 / 不通过
