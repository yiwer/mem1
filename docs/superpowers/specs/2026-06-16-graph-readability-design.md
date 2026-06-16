# 知识图谱可视化改善 KGV-1 可读性基础 设计

> 知识图谱「深度重构」拆为三个顺序子项目（KGV-1 可读性基础 / KGV-2 实体节点入图 / KGV-3 社群聚类与着色），各自 spec→plan→实现→合并。本设计是 **KGV-1**，经 brainstorming 确认。基线：master HEAD 83152af（SP-4c 已合并，全量 267 测试）。

## 1. 背景与范围

当前图谱页（[ui/src/pages/Graph.tsx](../../../ui/src/pages/Graph.tsx)，用 `react-force-graph-2d`）渲染粗略、不阅读友好：节点无常驻标签（`nodeLabel="title"` 仅 hover tooltip）、默认力参导致拥挤重叠、颜色（首标签 hash，无标签→灰）无图例、similar/same_topic 边噪声、hover 不聚焦。

**KGV-1 做（纯前端，主要改 Graph.tsx）**：
1. **标签**：`nodeCanvasObject` 自绘，缩放自适应 + hub 常显 + hover/选中显示。
2. **hover 聚焦**：悬停点亮节点+邻居+连边、淡化其余。
3. **布局调优**：`forceCollide` 防重叠 + 斥力/连接距离调参 + 加载 `zoomToFit`。
4. **颜色图例 + 选中环**。

**不做（后续子项目 / YAGNI）**：实体节点入图（KGV-2，需后端 graph_data/edges 扩展）、社群聚类与丰富着色（KGV-3）、搜索定位、按标签/来源筛选（本期边界外）、后端/迁移改动、新增 graph_data 字段。

**不变量**：不动后端、不动 `crates/core/src/graph/*`、不动 `graph_data` 命令与 `GraphNode`/`GraphEdge`/`GraphData` 类型（现有 title/tags/source/degree/relation/weight 已够用）。

## 2. 架构

渲染层改造，集中在 `ui/src/pages/Graph.tsx`；可抽一个小图例组件（`ui/src/components/GraphLegend.tsx`，可选）与一个着色/常量 helper（沿用现有 `colorOf` + PALETTE）。复用 `react-force-graph-2d` 既有 API：`nodeCanvasObject`、`nodePointerAreaPaint`、`onNodeHover`、`linkColor`/`linkWidth`、`d3Force`、`onEngineStop`/`ref.zoomToFit`、`onZoom`/`globalScale`。无新增 npm 依赖（react-force-graph-2d 已在 KG11 引入）。

常量（模块顶部）：
- `LABEL_ZOOM = 1.5`：`globalScale ≥` 此值时显示全部标签。
- `HUB_TOP_N = 12`：默认常显标签的最高度数节点数（按 degree 降序取前 N，平局按 id）。
- `DIM_ALPHA = 0.15`：hover 时非邻居节点/边的透明度。
- `COLLIDE_PAD = 4`：碰撞半径附加像素。

## 3. 标签（`nodeCanvasObject` 自绘）

`nodeCanvasObject(node, ctx, globalScale)`：
1. 画节点圆：半径 `r = baseR(node.val)`（由 degree 推，收敛差异：如 `4 + Math.sqrt(val)*1.5`），`ctx.fillStyle = node.color`，描边（选中→高亮环、hover→加粗边）。
2. 决定是否画标签：`show = isHoverOrNeighbor(node) || node._hub || globalScale >= LABEL_ZOOM`。`_hub` 由 `hubIds: Set<number>`（useMemo：按 degree 取 top-N）预标。
3. 画标签：`node.title`，字号 `fontPx = 12 / globalScale`（视觉恒定 ~12px；canvas 已被 globalScale 缩放），置节点正下方居中；先画半透明底衬矩形（`--color-background-primary` 等价的浅色，避免压线）再画文字（深色，dim 时降 alpha）。截断过长标题（如 `…` 超 18 字）。
4. `nodePointerAreaPaint(node, color, ctx)`：画与圆等大的命中区（保证点击/hover 命中）。

字号下限：`fontPx` 实际渲染像素 = `fontPx * globalScale ≈ 12`，恒 ≥ 11px 约束满足。

## 4. hover 聚焦

- `adjacency: Map<number, Set<number>>`（useMemo，由 links 双向建）。
- `const [hoverId, setHoverId] = useState<number | null>(null)`；`onNodeHover(node) => setHoverId(node?.id ?? null)`；容器 `cursor: pointer`。
- 派生：`activeIds = hoverId == null ? null : new Set([hoverId, ...adjacency.get(hoverId)])`。
- 渲染读 `activeIds`：
  - 节点：`activeIds && !activeIds.has(node.id)` → 圆与标签按 `DIM_ALPHA` 画（`ctx.globalAlpha`）。
  - 边 `linkColor`/`linkWidth`：`activeIds` 非空且边两端不全在 `activeIds` → 暗淡色（如 `rgba(...,0.08)`）；否则正常（same_topic 实线深、similar 虚线浅）+ hover 关联边加粗。
- `linkDirectionalParticles` 可选不加（YAGNI）。离开 hover（hoverId=null）恢复全亮。

## 5. 布局调优

- 在组件 mount/数据就绪后通过 `fgRef.current` 配置 `d3Force`：
  - `d3Force('charge').strength(-Δ)`：更强斥力拉开（如 -120，按规模微调）。
  - `d3Force('link').distance(d => 30 + (1-d.weight)*40)`：弱关系拉远、强关系拉近。
  - 新增 `d3Force('collide', d3.forceCollide(node => baseR(node.val) + COLLIDE_PAD))` 防节点重叠（`import { forceCollide } from "d3-force"`——d3-force 是 react-force-graph 传递依赖；若不可直接 import 则用 `fgRef.current.d3Force('collide', ...)` 配合库导出的 d3）。
- `nodeRelSize` 调小 + `baseR` 收敛，避免 hub 巨型团。
- 加载/数据变化：`onEngineStop={() => fgRef.current?.zoomToFit(400, 60)}`（力学稳定后 400ms 动画适配视图，padding 60）；仅首帧/数据变化时触发一次（用 ref flag 防反复 zoom 打断用户平移）。

## 6. 颜色图例 + 选中环

- **图例**：Graph.tsx 顶部工具行下方加一行（AntD `Space`）：`● 彩色`=按首要标签、`● 灰`=未标注、`—— 实线`=同主题边、`- - 虚线`=相似边。色点用现有 PALETTE 取样 + 灰 `#9aa0a6`；线样例用小 `<svg>` 或 CSS。AntD v6、无 any。
- **选中环**：`nodeCanvasObject` 内 `sel?.id === node.id` 时额外描高亮环（如 `#378ADD` 2px）。保留现有选中侧卡（打开文档 / 以此为中心两跳）。

## 7. 交互保留（回归不破）

全部现有交互照旧叠加增强：点击选中→侧卡、全局/局部·两跳 Segmented、边权重 ≥ 滑块、构建/重建按钮、上次构建信息、空态/加载/错误态、`IN_TAURI` 守卫、`jobs:changed` 自动刷新（query key `["graph",...]`）。

## 8. 错误与边界

| 情形 | 行为 |
|---|---|
| 空图（无节点） | 现有 Empty 文案照旧 |
| 单节点/无边 | 正常渲染单圆 + 标签；zoomToFit 居中 |
| 大图（数百节点） | hub-only 标签 + 缩放自适应避免糊；canvas 自绘 + useMemo 邻接表保性能 |
| 局部·两跳视图 | 标签/hover/聚焦/碰撞在子图同样生效 |
| hover 离开 | 恢复全亮 |

## 9. 测试 / 验收

前端无单测惯例（项目 UI 靠 build+lint + 人工冒烟）。
- 门禁：`cd ui && npm run build`（tsc 无错）+ `npm run lint`（eslint 零错误，无 any、无 `direction`、无未用 import）。
- 后端未动：`cargo test --workspace` 复跑确认 0 failed（不应受影响）；`cargo clippy --workspace --all-targets -- -D warnings` 仍零警告。
- 人工冒烟（dev，需已构建图谱）：① 标签三态——缩小只 hub 显、放大全显、hover 显该节点；② hover 点亮节点+邻居+连边、淡化其余，离开恢复；③ 布局不重叠 + 加载自动适配视图；④ 图例正确对应颜色/线型；⑤ 选中环 + 侧卡（打开文档/两跳）+ 全局/局部/权重滑块照旧；⑥ 空/单节点/大图不崩。
- 写 `docs/graph-readability-验收清单.md`。

## 10. 复用与不变量
- **复用**：现有 `colorOf`/PALETTE、`react-force-graph-2d`、`ForceGraph2D` 既有 props、AntD v6 组件、`useQuery(["graph",...])` + `jobs:changed`、选中侧卡/两跳逻辑、`graph_data`（不改）。
- **不变量**：纯前端、零后端/迁移改动；`GraphNode/GraphEdge/GraphData` 类型不变；AntD v6（`App.useApp`/`orientation`/无 any）；font ≥ 11px；保留全部既有交互；提交中文+Co-Authored-By 路径限定；勿动无关文件。

## 11. 后续
KGV-2 实体节点入图（后端 graph build/query 用 edges.src_type/dst_type 产 doc↔entity/entity↔entity 边 + GraphNode.node_type + 前端按类型分形）；KGV-3 社群聚类与着色（连通分量/简化 Louvain + 簇感知布局）。搜索定位 / 标签筛选可在 KGV-3 或单列。
