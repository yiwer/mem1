# Auto-dream SP-2 周期摘要 验收清单

## 自动化（本次结果）
| 验项 | 命令 | 结论 |
|---|---|---|
| 全量测试 | `cargo test --workspace` | ✅ 224 passed, 0 failed, 1 ignored |
| clippy | `cargo clippy --workspace --all-targets -- -D warnings` | ✅ 零警告 |
| 前端构建 | `cd ui && npm run build` | ✅ 通过（chunk >500 kB advisory，非错误） |
| eslint | `cd ui && npm run lint` | ✅ 零错误 |

## 核心测试覆盖
- [x] 估费窗口：仅窗口内、有正文、非既有回顾的文档计数（排除窗外/无正文/回顾）；NULL report_doc_id run 共存时守卫不失效
- [x] 估费定价/无定价（summary 绑定模型有价→Some，未知→None）；空窗口→0
- [x] run_summary：生成 source='note' 回顾文档、标题前缀、report_doc_id 回填、ok run、**用户标签集合零变化（FR-404）**、ingest 已入队
- [x] 成本护栏：低 cap → 前置中止（partial、无文档、**无 LLM 调用**）
- [x] 空窗口 → ok run、无产出、无 LLM 调用
- [x] 未配置 Summary → failed run（不刷屏重试）
- [x] 输入超预算 → dropped>0、used+dropped=docs
- [x] enqueue_summary 防重入队（kind='dream_summary'）
- [x] list_summaries 只列 report_doc_id 非空、按 run_id DESC

## 人工冒烟（dev 运行）
- [ ] 整理页「生成周回顾」→ 估费弹窗（资料数/tokens/费用或「费用未知」）→ 确认 → 任务中心可见 → 完成后「周期回顾」表刷新
- [ ] 点回顾标题 → 跳详情页读回顾正文；搜索页能搜到回顾内容（ingest 完成后）
- [ ] 最近窗口无新增资料 → 提示「最近 N 天没有新增资料」，不入队
- [ ] 设置 dream_cost_cap 调低 → 生成在前置预估即中止（partial）
- [ ] 一篇有用户标签的窗口文档：生成回顾前后用户标签不变（FR-404）

记录人：____  日期：2026-06-15  结论：通过 / 不通过
