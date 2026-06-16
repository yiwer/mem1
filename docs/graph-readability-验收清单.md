# 知识图谱可视化改善 KGV-1 验收清单

## 自动化（本次结果）
| 验项 | 命令 | 结论 |
|---|---|---|
| 前端构建 | `cd ui && npm run build` | ✅ tsc 通过，vite built in 488ms，零 TS 错误 |
| eslint | `cd ui && npm run lint` | ✅ 零错误 |
| 后端回归（未动） | `cargo test --workspace` | ✅ 267 passed, 0 failed, 1 ignored |
| clippy（未动） | `cargo clippy --workspace --all-targets -- -D warnings` | ✅ 零警告 |

## 改动范围
- 仅 `ui/src/pages/Graph.tsx` + `ui/package.json`（新增 d3-force 声明依赖）。后端/graph_data/类型零改动。

## 人工冒烟（dev 运行，需已构建图谱）
- [ ] 标签三态：缩小时仅 hub（高度数）节点显标签；放大过阈值全部显；hover 某节点显其标签
- [ ] hover 聚焦：点亮 hover 节点 + 直接邻居 + 连它的边，其余节点/边淡出；移开恢复
- [ ] 布局：节点明显拉开、不再压成重叠团（forceCollide 生效，控制台无 d3/force 报错）；首次加载/重建后自动缩放居中（zoom-to-fit）
- [ ] 图例：4 项（按标签着色/未标注/同主题边/相似边）与画布对应
- [ ] 选中环：点击节点出现蓝色高亮环 + 选中侧卡（打开文档/以此两跳）照旧
- [ ] 既有交互回归：全局/局部·两跳、边权重滑块、构建/重建按钮、上次构建信息、空/加载/错误态均照旧
- [ ] 边界：空图 Empty 文案；单节点居中显示；较大图（数百节点）不崩、标签不糊

记录人：____  日期：2026-06-16  结论：通过 / 不通过
