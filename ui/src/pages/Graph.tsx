import { useMemo, useState } from "react";
import { App as AntApp, Button, Card, Empty, Segmented, Slider, Space, Spin, Tag, Typography } from "antd";
import ForceGraph2D from "react-force-graph-2d";
import type { NodeObject } from "react-force-graph-2d";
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

      {empty ? (
        <Empty description={noEdges ? "还没有图谱——点「构建 / 重建图谱」生成" : "无匹配节点"} />
      ) : (
        <div style={{ display: "flex", gap: 12 }}>
          <Card styles={{ body: { padding: 0 } }} style={{ flex: 1, height: 560, overflow: "hidden" }}>
            <ForceGraph2D<GNode, GLink>
              graphData={data}
              nodeId="id"
              nodeLabel="title"
              nodeColor={(n) => n.color}
              nodeVal={(n) => n.val}
              linkColor={(l) => (l.relation === "same_topic" ? "#8e8e93" : "#c7c7cc")}
              linkLineDash={(l) => (l.relation === "similar" ? [4, 4] : null)}
              linkWidth={(l) => Math.max(1, l.weight * 3)}
              onNodeClick={(n: NodeObject<GNode>) => setSel(n as GNode)}
              cooldownTicks={100}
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
