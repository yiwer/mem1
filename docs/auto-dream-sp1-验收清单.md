# Auto-dream SP-1 验收清单

## 自动化（本次结果）
| 验项 | 命令 | 结论 |
|---|---|---|
| 全量测试 | `cargo test --workspace` | ✅ 214 passed, 0 failed, 1 ignored |
| clippy | `cargo clippy --workspace --all-targets -- -D warnings` | ✅ 零警告 |
| 前端构建 | `cd ui && npm run build` | ✅ 通过 |
| eslint | `cd ui && npm run lint` | ✅ 零错误 |

## 核心测试覆盖
- [x] 缺口筛选（纳入 gap/rejected-only，排除 confirmed/suggested、无正文）
- [x] 估费（tokens 计数 + 定价/无定价）
- [x] run_dream：缺口文档得 suggested、已治理不动、**用户标签集合零变化（FR-404）**、记 ok run
- [x] 成本护栏：低 cap → 边界中止（partial/aborted_at_cap）
- [x] 未配置打标 → 记 failed run（不刷屏重试）
- [x] enqueue_dream 防重入队
- [x] dream 报告 list_runs/run_detail（按时间窗列出有新建议的文档）

## 人工冒烟（dev 运行）
- [ ] 整理页「立即整理」→ 估费弹窗（缺口数/tokens/费用或「费用未知」）→ 确认 → 任务中心可见 → 完成后记录刷新
- [ ] 报告列「有新建议的文档」→ 点击跳详情页 → 既有流确认建议
- [ ] 设置 dream_cost_cap 调低 → 整理在边界中止（partial）
- [ ] 一篇有用户标签的文档：整理前后用户标签不变（FR-404）

记录人：____  日期：2026-06-15  结论：通过 / 不通过
