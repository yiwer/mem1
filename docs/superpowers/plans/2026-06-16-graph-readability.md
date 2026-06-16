# 知识图谱可视化改善 KGV-1 可读性基础 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax.

**Goal:** 把图谱页从「无字圆圈+拥挤重叠」改造为阅读友好：缩放自适应+hub常显标签、hover 聚焦邻居淡化其余、布局防重叠+加载自适应、颜色图例+选中环。

**Architecture:** 纯前端，集中改 `ui/src/pages/Graph.tsx`。用 `react-force-graph-2d` 的 `nodeCanvasObject` 自绘节点/标签、`onNodeHover` 聚焦、`d3Force` + `forceCollide` 调布局、`zoomToFit` 自适应。不动后端、不动 `graph_data`/类型。

**Tech Stack:** React 19 + TS + AntD v6 + react-force-graph-2d@1.29 + d3-force（T3 新增声明依赖）。

参见设计：`docs/superpowers/specs/2026-06-16-graph-readability-design.md`。

---

## 前置说明（实现者必读）
- **无前端单测惯例**：每任务「门禁」= `cd ui && npm run build`（tsc -b 无错）+ `npm run lint`（eslint 零错误）。无 `any`、无 AntD `direction`（用 `orientation`）、无未用 import、font ≥ 11px。
- 所有代码改动集中在 `ui/src/pages/Graph.tsx`（T3 另动 `ui/package.json` + lockfile）。子代理逐任务顺序编辑同一文件——**开工先 Read 当前 Graph.tsx 全文**再改。
- **保留全部既有交互**（回归不破）：点击选中→侧卡（打开文档/两跳）、全局/局部·两跳 Segmented、边权重滑块、构建按钮、上次构建信息、空/加载/错误态、`IN_TAURI` 守卫、`useQuery(["graph",...])` + `jobs:changed` 刷新、`colorOf`/PALETTE。
- 颜色沿用现状（浅色画布假设，与既有 PALETTE/`#8e8e93` 硬编码一致）；KGV-1 不做暗色主题适配。
- **运行时陷阱**：react-force-graph 处理后会把 `link.source`/`link.target` 由 number **原地替换为节点对象**。取 id 一律用下面的 `lid()` helper。节点回调里 `node.x/node.y` 类型为 `number | undefined`，用 `?? 0` 兜。
- 提交：中文 + `Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>`，路径限定。

---

## Task 1: 自绘节点 + 缩放自适应/hub 标签（地基）

**Files:** Modify `ui/src/pages/Graph.tsx`

- [ ] **Step 1: 顶部常量 + helper** — 在 `colorOf` 函数之后、`export default function Graph()` 之前加：
```tsx
// 标签/布局常量。
const LABEL_ZOOM = 1.5;   // globalScale ≥ 此值显示全部标签
const HUB_TOP_N = 12;     // 默认常显标签的最高度数节点数
const DIM_ALPHA = 0.15;   // hover 时非邻居的透明度（T2 用）
const COLLIDE_PAD = 4;    // 碰撞半径附加像素（T3 用）

// 节点半径：由 val(=degree) 推，收敛差异避免 hub 巨型团。
const baseR = (val: number) => 4 + Math.sqrt(Math.max(1, val)) * 1.5;

// react-force-graph 处理后 link.source/target 会从 number 变成节点对象；统一取 id。
const lid = (e: unknown): number =>
  typeof e === "object" && e !== null ? (e as GNode).id : (e as number);
```

- [ ] **Step 2: import 补充** — 把第 3-4 行的 import 改为（加 `ForceGraphMethods`；`useRef`/`useCallback` 从 react 引入）：
```tsx
import { useCallback, useMemo, useRef, useState } from "react";
```
并把 `import ForceGraph2D from "react-force-graph-2d";` + `import type { NodeObject } from "react-force-graph-2d";` 改为：
```tsx
import ForceGraph2D from "react-force-graph-2d";
import type { ForceGraphMethods, NodeObject } from "react-force-graph-2d";
```

- [ ] **Step 3: ref + hubIds + 自绘回调** — 在组件内 `const data = useMemo(...)` 之后加：
```tsx
  const fgRef = useRef<ForceGraphMethods<GNode, GLink> | undefined>(undefined);

  // hub = 度数最高的前 N 个节点（标签常显）。平局按 id 稳定。
  const hubIds = useMemo(() => {
    const top = [...data.nodes]
      .sort((a, b) => b.val - a.val || a.id - b.id)
      .slice(0, HUB_TOP_N)
      .map((n) => n.id);
    return new Set(top);
  }, [data.nodes]);

  // 自绘节点：圆 + 条件标签（hover/选中/hub/放大才显）。
  const drawNode = useCallback(
    (node: NodeObject<GNode>, ctx: CanvasRenderingContext2D, globalScale: number) => {
      const n = node as NodeObject<GNode>;
      const x = n.x ?? 0;
      const y = n.y ?? 0;
      const r = baseR(n.val);
      ctx.save();
      ctx.beginPath();
      ctx.arc(x, y, r, 0, 2 * Math.PI);
      ctx.fillStyle = n.color;
      ctx.fill();
      const show = hubIds.has(n.id) || globalScale >= LABEL_ZOOM;
      if (show) {
        const fontPx = 12 / globalScale;
        ctx.font = `${fontPx}px sans-serif`;
        const label = n.title.length > 18 ? `${n.title.slice(0, 17)}…` : n.title;
        const tw = ctx.measureText(label).width;
        const ty = y + r + fontPx * 0.4;
        ctx.fillStyle = "rgba(255,255,255,0.78)";
        ctx.fillRect(x - tw / 2 - 2 / globalScale, ty, tw + 4 / globalScale, fontPx * 1.25);
        ctx.fillStyle = "#1d1d1f";
        ctx.textAlign = "center";
        ctx.textBaseline = "top";
        ctx.fillText(label, x, ty + fontPx * 0.1);
      }
      ctx.restore();
    },
    [hubIds],
  );

  // 命中区与圆等大（保证点击/hover）。
  const paintPointer = useCallback((node: NodeObject<GNode>, color: string, ctx: CanvasRenderingContext2D) => {
    const n = node as NodeObject<GNode>;
    ctx.beginPath();
    ctx.arc(n.x ?? 0, n.y ?? 0, baseR(n.val), 0, 2 * Math.PI);
    ctx.fillStyle = color;
    ctx.fill();
  }, []);
```

- [ ] **Step 4: 接到 ForceGraph2D** — 把现有 `<ForceGraph2D ...>` 块（约 117-128 行）替换为（去掉 `nodeColor`/`nodeVal`，改用自绘；保留 `nodeLabel="title"` 作 hover 全标题 tooltip；保留 link* 与 onNodeClick）：
```tsx
            <ForceGraph2D<GNode, GLink>
              ref={fgRef}
              graphData={data}
              nodeId="id"
              nodeLabel="title"
              nodeRelSize={4}
              nodeCanvasObject={drawNode}
              nodePointerAreaPaint={paintPointer}
              linkColor={(l) => (l.relation === "same_topic" ? "#8e8e93" : "#c7c7cc")}
              linkLineDash={(l) => (l.relation === "similar" ? [4, 4] : null)}
              linkWidth={(l) => Math.max(1, l.weight * 3)}
              onNodeClick={(n: NodeObject<GNode>) => setSel(n as GNode)}
              cooldownTicks={100}
            />
```

- [ ] **Step 5: 门禁**
Run: `cd ui ; npm run build ; npm run lint`
Expected: tsc 通过、eslint 零错误。无 `any`（`lid` 用 `unknown`、节点用 `NodeObject<GNode>`）。
手工核对点（dev 时）：节点圆按颜色/大小绘制；缩小时仅 hub(度数高) 显标签、放大过 1.5x 全显；hover 仍出原 tooltip（全标题）；点击节点仍弹侧卡。

- [ ] **Step 6: 提交**
```bash
git add ui/src/pages/Graph.tsx
git commit -m "feat(graph): 自绘节点 + 缩放自适应/hub 常显标签（nodeCanvasObject）" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 2: hover 聚焦（点亮邻居、淡化其余）

**Files:** Modify `ui/src/pages/Graph.tsx`

- [ ] **Step 1: hover 状态 + 邻接表 + activeIds** — 在 `const [sel, setSel] = useState...` 附近加 `hoverId` 状态；在 `hubIds` useMemo 之后加邻接表与 activeIds：
```tsx
  const [hoverId, setHoverId] = useState<number | null>(null);

  // 双向邻接表（由当前可见 links 构建）。
  const adjacency = useMemo(() => {
    const m = new Map<number, Set<number>>();
    const add = (a: number, b: number) => {
      let s = m.get(a);
      if (!s) { s = new Set(); m.set(a, s); }
      s.add(b);
    };
    for (const l of data.links) {
      const a = lid(l.source);
      const b = lid(l.target);
      add(a, b);
      add(b, a);
    }
    return m;
  }, [data.links]);

  // hover 聚焦集合：hover 节点 + 其直接邻居；无 hover 时 null（全亮）。
  const activeIds = useMemo(() => {
    if (hoverId == null) return null;
    const s = new Set<number>([hoverId]);
    for (const v of adjacency.get(hoverId) ?? []) s.add(v);
    return s;
  }, [hoverId, adjacency]);
```

- [ ] **Step 2: drawNode 读 activeIds 淡化** — 修改 Task1 的 `drawNode`：
  - 依赖数组加 `activeIds`、`sel`（选中环在 T4，本任务先接 activeIds）：`[hubIds, activeIds]`。
  - 在 `ctx.save()` 之后、画圆之前加淡化与「邻居也显标签」：
```tsx
      const dim = activeIds != null && !activeIds.has(n.id);
      if (dim) ctx.globalAlpha = DIM_ALPHA;
```
  - 把 `show` 改为（hover 集合内也显标签）：
```tsx
      const show = (activeIds?.has(n.id) ?? false) || hubIds.has(n.id) || globalScale >= LABEL_ZOOM;
```

- [ ] **Step 3: 边淡化 + 关联边加粗 + onNodeHover** — 改 ForceGraph2D 的 `linkColor`/`linkWidth`，加 `onNodeHover`，容器加 `cursor`：
```tsx
              linkColor={(l) => {
                if (hoverId != null && lid(l.source) !== hoverId && lid(l.target) !== hoverId)
                  return "rgba(150,150,150,0.08)";
                return l.relation === "same_topic" ? "#8e8e93" : "#c7c7cc";
              }}
              linkWidth={(l) => {
                const w = Math.max(1, l.weight * 3);
                return hoverId != null && (lid(l.source) === hoverId || lid(l.target) === hoverId) ? w + 1.5 : w;
              }}
              onNodeHover={(n: NodeObject<GNode> | null) => setHoverId(n?.id ?? null)}
```
  并把包住 ForceGraph2D 的 `<Card styles={{ body: { padding: 0 } }} ...>` 加 `onMouseLeave` 兜底清 hover（指针快速移出画布时）：在该 `<Card` 上加 prop `onMouseLeave={() => setHoverId(null)}`。

- [ ] **Step 4: 门禁**
Run: `cd ui ; npm run build ; npm run lint`
Expected: 通过 / 零错误。
手工核对：hover 某节点 → 它+直接邻居+连它的边全亮且显标签，其余节点/边淡出；移开恢复。

- [ ] **Step 5: 提交**
```bash
git add ui/src/pages/Graph.tsx
git commit -m "feat(graph): hover 聚焦——点亮节点+邻居+连边，淡化其余" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 3: 布局调优（防重叠 + 加载自适应）

**Files:** Modify `ui/package.json`（+ lockfile）、`ui/src/pages/Graph.tsx`

- [ ] **Step 1: 加 d3-force 声明依赖** — react-force-graph 内部用 d3-force-3d 但未导出 forceCollide；显式声明 `d3-force` + 类型：
```bash
cd ui && npm install d3-force@^3.0.0 && npm install -D @types/d3-force@^3.0.0
```
（forceCollide 作用于节点 x/y，与 2D 模拟兼容。若安装/类型异常，见 Step 5 兜底。）

- [ ] **Step 2: import forceCollide + useEffect 调力 + zoomToFit** — 顶部加 `import { forceCollide } from "d3-force";`；react import 补 `useEffect`：`import { useCallback, useEffect, useMemo, useRef, useState } from "react";`。在组件内（activeIds 之后）加：
```tsx
  // 力学调参 + 防重叠（数据变化后应用）。
  useEffect(() => {
    const fg = fgRef.current;
    if (!fg) return;
    const charge = fg.d3Force("charge");
    if (charge) (charge as { strength: (s: number) => unknown }).strength(-130);
    const link = fg.d3Force("link");
    if (link) (link as { distance: (fn: (l: GLink) => number) => unknown }).distance((l) => 30 + (1 - l.weight) * 40);
    fg.d3Force("collide", forceCollide<GNode>((n) => baseR(n.val) + COLLIDE_PAD));
    fg.d3ReheatSimulation();
  }, [data]);

  // 加载/数据变化后自动适配视图（每份数据只 fit 一次，避免打断用户平移）。
  const fitted = useRef(false);
  useEffect(() => { fitted.current = false; }, [q.data]);
  const handleEngineStop = useCallback(() => {
    if (!fitted.current) {
      fgRef.current?.zoomToFit(400, 60);
      fitted.current = true;
    }
  }, []);
```
（`d3Force(name)` 在库类型里较松，用最小结构化类型断言访问 `.strength`/`.distance`，避免 `any`。`forceCollide<GNode>` 的半径回调拿到节点取 `baseR(n.val)`。）

- [ ] **Step 3: 接 onEngineStop** — 给 ForceGraph2D 加 prop（替换/补充 `cooldownTicks` 同区）：
```tsx
              onEngineStop={handleEngineStop}
```

- [ ] **Step 4: 门禁**
Run: `cd ui ; npm run build ; npm run lint`
Expected: 通过 / 零错误（含新依赖类型解析）。
手工核对：节点明显拉开、低度数节点不再压成团；首次加载/重建后画布自动缩放到合适大小居中。

- [ ] **Step 5: 提交**（含 package.json + lockfile）
```bash
git add ui/package.json ui/src/pages/Graph.tsx
git add ui/package-lock.json   # lockfile 名以实际为准（npm→package-lock.json）；若该文件未被追踪/不存在则跳过此行
git commit -m "feat(graph): 布局调优——forceCollide 防重叠 + 斥力/连接距离调参 + 加载 zoomToFit" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```
**兜底**：若 `d3-force`/`@types/d3-force` 导致 build 失败或与 react-force-graph 的 d3-force-3d 模拟不兼容（collide 报错），退化为「不加 collide」：删 `import forceCollide` 与 `fg.d3Force("collide", ...)` 行、撤销 package.json 改动（`git checkout ui/package.json ui/package-lock.json` 后 `npm install`），仅保留 charge(-130)/link.distance 调参 + zoomToFit（已显著改善间距），并在提交信息注明「collide 因依赖兼容退化为斥力调参」。

---

## Task 4: 颜色图例 + 选中环

**Files:** Modify `ui/src/pages/Graph.tsx`

- [ ] **Step 1: 选中环（drawNode 内）** — 修改 `drawNode`：依赖数组加 `sel`（`[hubIds, activeIds, sel]`）；在画圆 `ctx.fill()` 之后加：
```tsx
      if (sel?.id === n.id) {
        ctx.lineWidth = 2.5 / globalScale;
        ctx.strokeStyle = "#378ADD";
        ctx.stroke();
      }
```

- [ ] **Step 2: 图例行** — 在顶部工具 `<Space wrap>...</Space>`（标题/构建/Segmented/Slider 那块）之后、`{empty ? ... }` 之前，加一行图例：
```tsx
      <Space size="middle" wrap>
        <Space size={4}>
          <span style={{ display: "inline-block", width: 10, height: 10, borderRadius: "50%", background: "#bf5af2" }} />
          <Typography.Text type="secondary">按首要标签着色</Typography.Text>
        </Space>
        <Space size={4}>
          <span style={{ display: "inline-block", width: 10, height: 10, borderRadius: "50%", background: "#9aa0a6" }} />
          <Typography.Text type="secondary">未标注</Typography.Text>
        </Space>
        <Space size={4}>
          <svg width="24" height="6" aria-hidden><line x1="0" y1="3" x2="24" y2="3" stroke="#8e8e93" strokeWidth="2" /></svg>
          <Typography.Text type="secondary">同主题边</Typography.Text>
        </Space>
        <Space size={4}>
          <svg width="24" height="6" aria-hidden><line x1="0" y1="3" x2="24" y2="3" stroke="#c7c7cc" strokeWidth="2" strokeDasharray="4 3" /></svg>
          <Typography.Text type="secondary">相似边</Typography.Text>
        </Space>
      </Space>
```
（颜色取 PALETTE 中的紫 `#bf5af2` 作「彩色」示意 + 灰 `#9aa0a6` 同 `colorOf` 无标签色；线样例用内联 svg。AntD v6 `Space`、`Typography.Text`，无 any。）

- [ ] **Step 3: 门禁**
Run: `cd ui ; npm run build ; npm run lint`
Expected: 通过 / 零错误。
手工核对：图例 4 项与画布颜色/线型对应；点击节点出现高亮蓝环 + 侧卡照旧；切局部·两跳照旧。

- [ ] **Step 4: 提交**
```bash
git add ui/src/pages/Graph.tsx
git commit -m "feat(graph): 颜色图例 + 选中节点高亮环" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## Task 5: 门禁 + 验收清单

**Files:** Create `docs/graph-readability-验收清单.md`

- [ ] **Step 1: 前端门禁** — Run: `cd ui ; npm run build ; npm run lint`。要求 tsc 通过、eslint 零错误。

- [ ] **Step 2: 后端未受影响复核** — Run: `cargo test --workspace`（求和 `test result:`，要求 FAILED=0，应与改前一致 267 passed/1 ignored 量级）+ `cargo clippy --workspace --all-targets -- -D warnings`（零警告）。本子项目未动后端，应无变化。
交叉核对：`cargo test --workspace 2>&1 | grep -E "test result:" | awk '{p+=$4;f+=$6;i+=$8} END{print "PASSED="p" FAILED="f" IGNORED="i}'`

- [ ] **Step 3: 写验收清单** — 创建 `docs/graph-readability-验收清单.md`（FILL 实测）：
```markdown
# 知识图谱可视化改善 KGV-1 验收清单

## 自动化（本次结果）
| 验项 | 命令 | 结论 |
|---|---|---|
| 前端构建 | `cd ui && npm run build` | <FILL: ✅ tsc 通过> |
| eslint | `cd ui && npm run lint` | <FILL: ✅ 零错误> |
| 后端回归（未动） | `cargo test --workspace` | <FILL: ✅ N passed, 0 failed, K ignored> |
| clippy（未动） | `cargo clippy --workspace --all-targets -- -D warnings` | <FILL: ✅ 零警告> |

## 改动范围
- 仅 `ui/src/pages/Graph.tsx` + `ui/package.json`（新增 d3-force 声明依赖）。后端/`graph_data`/类型零改动。

## 人工冒烟（dev 运行，需已构建图谱）
- [ ] 标签三态：缩小时仅 hub（高度数）节点显标签；放大过阈值全部显；hover 某节点显其标签
- [ ] hover 聚焦：点亮 hover 节点 + 直接邻居 + 连它的边，其余节点/边淡出；移开恢复
- [ ] 布局：节点明显拉开、不再压成重叠团；首次加载/重建后自动缩放居中（zoom-to-fit）
- [ ] 图例：4 项（按标签着色/未标注/同主题边/相似边）与画布对应
- [ ] 选中环：点击节点出现蓝色高亮环 + 选中侧卡（打开文档/以此两跳）照旧
- [ ] 既有交互回归：全局/局部·两跳、边权重滑块、构建/重建按钮、上次构建信息、空/加载/错误态均照旧
- [ ] 边界：空图 Empty 文案；单节点居中显示；较大图（数百节点）不崩、标签不糊

记录人：____  日期：2026-06-16  结论：通过 / 不通过
```

- [ ] **Step 4: 提交**
```bash
git add docs/graph-readability-验收清单.md
git commit -m "docs(graph): KGV-1 可读性基础 验收清单" -m "Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>"
```

---

## 备注：执行后收尾
全部完成且门禁通过 → `superpowers:finishing-a-development-branch`（按既往合并回 master）。后续 KGV-2 实体节点入图、KGV-3 社群聚类与着色。

## 执行注意
- 每 commit `npm run build`+`npm run lint` 干净；无 `any`（用 `unknown`/`NodeObject<GNode>`/最小结构化断言）、AntD v6（`orientation`/`App.useApp` 既有）、font ≥ 11px（`fontPx*globalScale≈12`）。
- `lid()` 取 link 端点 id（运行时 source/target 会变节点对象）；`node.x/y` 用 `?? 0`。
- T3 唯一动 package.json（d3-force 声明依赖）；其余任务只动 Graph.tsx。勿动后端/Cargo。
- 保留全部既有交互；canvas 自绘(T1)+hover 聚焦(T2) 正确性建议 opus 质量评审，余 sonnet。
