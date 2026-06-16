import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { forceCollide } from "d3-force";
import { App as AntApp, Button, Card, Empty, Segmented, Slider, Space, Spin, Tag, Typography } from "antd";
import ForceGraph2D from "react-force-graph-2d";
import type { ForceGraphMethods, NodeObject } from "react-force-graph-2d";
import { useQuery } from "@tanstack/react-query";
import { useNavigate } from "react-router-dom";
import { isTauri } from "@tauri-apps/api/core";
import { api } from "../api/commands";
import type { DateDim, DocFilters, GraphNode } from "../api/types";

// Shapes for the force-graph generic slots.
type GNode = GraphNode & { color: string; val: number };
type GLink = { source: number; target: number; relation: string; weight: number };

const IN_TAURI = isTauri();

// 主题→稳定颜色（按标签名 hash 取色相）。
const PALETTE = ["#0071e3", "#34c759", "#bf5af2", "#ff9f0a", "#ff3b30", "#5ac8fa", "#af52de", "#ffcc00"];
function colorOf(tag: string | undefined): string {
  if (!tag) return "#9aa0a6";
  let h = 0;
  for (let i = 0; i < tag.length; i++) h = (h * 31 + tag.charCodeAt(i)) >>> 0;
  return PALETTE[h % PALETTE.length];
}

// 标签/布局常量。
const LABEL_ZOOM = 1.5;   // globalScale ≥ 此值显示全部标签
const HUB_TOP_N = 12;     // 默认常显标签的最高度数节点数
const DIM_ALPHA = 0.15;   // 非 hover 焦点节点/边的淡化透明度
const COLLIDE_PAD = 4;    // forceCollide 额外间距（px），防节点重叠

// 节点半径：由 val(=degree) 推，收敛差异避免 hub 巨型团。
const baseR = (val: number) => 4 + Math.sqrt(Math.max(1, val)) * 1.5;

// react-force-graph 处理后 link.source/target 会从 number 变成节点对象；统一取 id。
const lid = (e: unknown): number =>
  typeof e === "object" && e !== null ? (e as GNode).id : (e as number);

export default function Graph() {
  const { message } = AntApp.useApp();
  const nav = useNavigate();
  const [view, setView] = useState<"global" | "local">("global");
  const [minWeight, setMinWeight] = useState(0);
  const [sel, setSel] = useState<GraphNode | null>(null);

  // dim/filters 当前固定（全局图、无筛选）；将来接入筛选 UI 时在此扩展。
  const dim: DateDim = "uploaded";
  const filters: DocFilters = useMemo(() => ({}), []);

  const q = useQuery({
    queryKey: ["graph", dim, filters],
    queryFn: () => api.graphData(dim, filters),
    enabled: IN_TAURI,
  });

  const data = useMemo((): { nodes: GNode[]; links: GLink[] } => {
    const g = q.data;
    if (!g) return { nodes: [], links: [] };
    let links = g.edges.filter((e) => e.weight >= minWeight);
    let nodeIds = new Set(g.nodes.map((n) => n.id));
    if (view === "local" && sel) {
      const adj = new Map<number, number[]>();
      for (const e of links) {
        (adj.get(e.src) ?? adj.set(e.src, []).get(e.src)!).push(e.dst);
        (adj.get(e.dst) ?? adj.set(e.dst, []).get(e.dst)!).push(e.src);
      }
      const keep = new Set<number>([sel.id]);
      let frontier = [sel.id];
      for (let hop = 0; hop < 2; hop++) {
        const next: number[] = [];
        for (const u of frontier)
          for (const v of adj.get(u) ?? []) if (!keep.has(v)) { keep.add(v); next.push(v); }
        frontier = next;
      }
      nodeIds = keep;
      links = links.filter((e) => keep.has(e.src) && keep.has(e.dst));
    }
    const nodes: GNode[] = g.nodes
      .filter((n) => nodeIds.has(n.id))
      .map((n) => ({ ...n, color: colorOf(n.tags[0]), val: Math.max(1, n.degree) }));
    const linksMapped: GLink[] = links.map((e) => ({ source: e.src, target: e.dst, relation: e.relation, weight: e.weight }));
    return { nodes, links: linksMapped };
  }, [q.data, minWeight, view, sel]);

  const fgRef = useRef<ForceGraphMethods<NodeObject<GNode>, NodeObject<GLink>> | undefined>(undefined);

  // hub = 度数最高的前 N 个节点（标签常显）。平局按 id 稳定。
  const hubIds = useMemo(() => {
    const top = [...data.nodes]
      .sort((a, b) => b.val - a.val || a.id - b.id)
      .slice(0, HUB_TOP_N)
      .map((n) => n.id);
    return new Set(top);
  }, [data.nodes]);

  const [hoverId, setHoverId] = useState<number | null>(null);

  // 双向邻接表（由当前可见 links 构建）。
  const adjacency = useMemo(() => {
    const m = new Map<number, Set<number>>();
    const add = (a: number, b: number) => {
      let s = m.get(a);
      if (!s) {
        s = new Set();
        m.set(a, s);
      }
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

  // 力学调参 + 防重叠（数据变化后应用）。
  useEffect(() => {
    const fg = fgRef.current;
    if (!fg) return;
    const charge = fg.d3Force("charge");
    if (charge) (charge as unknown as { strength: (s: number) => unknown }).strength(-130);
    const link = fg.d3Force("link");
    if (link) (link as unknown as { distance: (fn: (l: GLink) => number) => unknown }).distance((l) => 30 + (1 - l.weight) * 40);
    fg.d3Force("collide", forceCollide<NodeObject<GNode>>((n) => baseR(n.val ?? 1) + COLLIDE_PAD) as never);
    fg.d3ReheatSimulation();
  }, [data]);

  // 加载/数据变化后自动适配视图（每份数据只 fit 一次，避免打断用户平移）。
  const fitted = useRef(false);
  useEffect(() => {
    fitted.current = false;
  }, [q.data]);
  const handleEngineStop = useCallback(() => {
    if (!fitted.current) {
      fgRef.current?.zoomToFit(400, 60);
      fitted.current = true;
    }
  }, []);

  // 自绘节点：圆 + 条件标签（hub 或放大才显）。
  const drawNode = useCallback(
    (node: NodeObject<GNode>, ctx: CanvasRenderingContext2D, globalScale: number) => {
      const x = node.x ?? 0;
      const y = node.y ?? 0;
      const r = baseR(node.val);
      ctx.save();
      const dim = activeIds != null && !activeIds.has(node.id);
      if (dim) ctx.globalAlpha = DIM_ALPHA;
      ctx.beginPath();
      ctx.arc(x, y, r, 0, 2 * Math.PI);
      ctx.fillStyle = node.color;
      ctx.fill();
      if (sel?.id === node.id) {
        ctx.lineWidth = 2.5 / globalScale;
        ctx.strokeStyle = "#378ADD";
        ctx.stroke();
      }
      const show = (activeIds?.has(node.id) ?? false) || hubIds.has(node.id) || globalScale >= LABEL_ZOOM;
      if (show) {
        const fontPx = 12 / globalScale;
        ctx.font = `${fontPx}px sans-serif`;
        const label = node.title.length > 18 ? `${node.title.slice(0, 17)}…` : node.title;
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
    [hubIds, activeIds, sel],
  );

  // 命中区与圆等大（保证点击/hover）。
  const paintPointer = useCallback(
    (node: NodeObject<GNode>, color: string, ctx: CanvasRenderingContext2D) => {
      ctx.beginPath();
      ctx.arc(node.x ?? 0, node.y ?? 0, baseR(node.val), 0, 2 * Math.PI);
      ctx.fillStyle = color;
      ctx.fill();
    },
    [],
  );

  const build = async () => {
    try {
      const id = await api.graphBuild();
      message.info(id === null ? "已有构建任务在进行中" : "图谱构建已入队（任务中心可见，完成后自动刷新）");
    } catch (e) {
      message.error(`构建失败：${String(e)}`);
    }
  };

  if (!IN_TAURI) return <Empty description="浏览器预览模式无后端数据" />;
  if (q.isLoading) return <div style={{ textAlign: "center", marginTop: 64 }}><Spin /></div>;
  if (q.isError) return <Empty description={`图谱加载失败：${String(q.error)}`} />;

  const empty = (q.data?.nodes.length ?? 0) === 0;
  const noEdges = (q.data?.edges.length ?? 0) === 0;

  return (
    <Space orientation="vertical" size="middle" style={{ width: "100%" }}>
      <Space wrap>
        <Typography.Title level={4} style={{ margin: 0 }}>知识图谱</Typography.Title>
        <Button type="primary" onClick={build}>构建 / 重建图谱</Button>
        <Segmented
          options={[{ label: "全局", value: "global" }, { label: "局部·两跳", value: "local" }]}
          value={view}
          onChange={(v) => setView(v as "global" | "local")}
          disabled={view === "global" && !sel}
          title={view === "global" && !sel ? "点击图中节点后可切换至局部视图" : undefined}
        />
        <Space>
          <Typography.Text type="secondary">边权重 ≥</Typography.Text>
          <Slider style={{ width: 120 }} min={0} max={1} step={0.05} value={minWeight} onChange={setMinWeight} />
        </Space>
        {q.data?.built_at && (
          <Typography.Text type="secondary">
            上次构建 {new Date(q.data.built_at).toLocaleString("zh-CN", { hour12: false })}
            {q.data.stats ? `· ${q.data.stats.similar + q.data.stats.same_topic} 边` : ""}
          </Typography.Text>
        )}
      </Space>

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
          <svg width="24" height="6" aria-hidden="true">
            <line x1="0" y1="3" x2="24" y2="3" stroke="#8e8e93" strokeWidth="2" />
          </svg>
          <Typography.Text type="secondary">同主题边</Typography.Text>
        </Space>
        <Space size={4}>
          <svg width="24" height="6" aria-hidden="true">
            <line x1="0" y1="3" x2="24" y2="3" stroke="#c7c7cc" strokeWidth="2" strokeDasharray="4 3" />
          </svg>
          <Typography.Text type="secondary">相似边</Typography.Text>
        </Space>
      </Space>

      {empty ? (
        <Empty description={noEdges ? "还没有图谱——点「构建 / 重建图谱」生成" : "无匹配节点"} />
      ) : (
        <div style={{ display: "flex", gap: 12 }}>
          <Card
            styles={{ body: { padding: 0 } }}
            style={{ flex: 1, height: 560, overflow: "hidden" }}
            onMouseLeave={() => setHoverId(null)}
          >
            <ForceGraph2D<GNode, GLink>
              ref={fgRef}
              graphData={data}
              nodeId="id"
              nodeLabel="title"
              nodeRelSize={4}
              nodeCanvasObject={drawNode}
              nodePointerAreaPaint={paintPointer}
              linkColor={(l) => {
                if (hoverId != null && lid(l.source) !== hoverId && lid(l.target) !== hoverId)
                  return "rgba(150,150,150,0.08)";
                return l.relation === "same_topic" ? "#8e8e93" : "#c7c7cc";
              }}
              linkLineDash={(l) => (l.relation === "similar" ? [4, 4] : null)}
              linkWidth={(l) => {
                const w = Math.max(1, l.weight * 3);
                return hoverId != null && (lid(l.source) === hoverId || lid(l.target) === hoverId) ? w + 1.5 : w;
              }}
              onNodeClick={(n: NodeObject<GNode>) => setSel(n as GNode)}
              onNodeHover={(n: NodeObject<GNode> | null) => setHoverId(n?.id ?? null)}
              cooldownTicks={100}
              onEngineStop={handleEngineStop}
            />
          </Card>
          {sel && (
            <Card title="选中节点" style={{ width: 260 }} size="small">
              <Typography.Paragraph strong style={{ marginBottom: 4 }}>{sel.title}</Typography.Paragraph>
              <Typography.Text type="secondary">{sel.source} · 度 {sel.degree}</Typography.Text>
              <div style={{ margin: "8px 0" }}>{sel.tags.map((t) => <Tag key={t}>{t}</Tag>)}</div>
              <Space orientation="vertical" style={{ width: "100%" }}>
                <Button type="primary" block onClick={() => nav(`/doc/${sel.id}`)}>打开文档</Button>
                <Button block onClick={() => setView("local")}>以此为中心展开两跳</Button>
              </Space>
            </Card>
          )}
        </div>
      )}
    </Space>
  );
}
