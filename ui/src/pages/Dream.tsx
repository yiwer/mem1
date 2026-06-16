import { useState } from "react";
import { App as AntApp, Button, Card, Empty, Space, Table, Tag, Typography } from "antd";
import type { ColumnsType } from "antd/es/table";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "react-router-dom";
import { isTauri } from "@tauri-apps/api/core";
import { api } from "../api/commands";
import type { ContradictionPair, DedupPair, DocEntitySuggestion, DreamRunRow, EntitySug, Period, RelationSuggestion, SummaryEstimate, SummaryRow } from "../api/types";

const IN_TAURI = isTauri();

function fmt(ms: number | null): string {
  return ms != null ? new Date(ms).toLocaleString("zh-CN", { hour12: false }) : "—";
}

// 本地时区算好的日期范围标签（core 无时区信息，故由前端构造）。
function periodLabel(period: Period): string {
  const days = period === "week" ? 7 : 30;
  const end = new Date();
  const start = new Date(end.getTime() - days * 86_400_000);
  const d = (x: Date) => `${x.getMonth() + 1}月${x.getDate()}日`;
  return `${d(start)}~${d(end)}`;
}

export default function Dream() {
  const { message, modal } = AntApp.useApp();
  const nav = useNavigate();
  const qc = useQueryClient();
  const [selRun, setSelRun] = useState<number | null>(null);
  const [estimating, setEstimating] = useState(false);
  const [generating, setGenerating] = useState<Period | null>(null);
  const [extracting, setExtracting] = useState(false);
  const [detecting, setDetecting] = useState(false);

  const runs = useQuery({
    queryKey: ["dream", "runs"],
    queryFn: () => api.dreamRunsList(50),
    enabled: IN_TAURI,
  });
  const detail = useQuery({
    queryKey: ["dream", "detail", selRun],
    queryFn: () => api.dreamRunDetail(selRun!),
    enabled: IN_TAURI && selRun != null,
  });
  const summaries = useQuery({
    queryKey: ["dream", "summaries"],
    queryFn: () => api.summaryList(50),
    enabled: IN_TAURI,
  });
  const dups = useQuery({
    queryKey: ["dream", "dedup"],
    queryFn: () => api.dedupList(50),
    enabled: IN_TAURI,
  });
  const ents = useQuery({
    queryKey: ["dream", "entities"],
    queryFn: () => api.entityList(50),
    enabled: IN_TAURI,
  });
  const rels = useQuery({
    queryKey: ["dream", "relations"],
    queryFn: () => api.relationList(50),
    enabled: IN_TAURI,
  });
  const contras = useQuery({
    queryKey: ["dream", "contradictions"],
    queryFn: () => api.contradictionList(50),
    enabled: IN_TAURI,
  });

  const onStart = async () => {
    setEstimating(true);
    let e;
    try {
      e = await api.dreamEstimate();
    } catch (err) {
      message.error(`估算失败：${String(err)}`);
      return;
    } finally {
      setEstimating(false);
    }
    const costText = e.est_cost == null ? "费用未知（模型无定价）" : `~¥${e.est_cost.toFixed(4)}`;
    modal.confirm({
      title: "立即整理",
      content: `将为 ${e.docs} 篇缺口文档补荐标签，预计 ~${e.est_tokens} tokens，${costText}。`,
      okText: "开始",
      cancelText: "取消",
      onOk: async () => {
        try {
          const id = await api.dreamRun();
          message.info(id == null ? "已有整理任务进行中" : "整理已入队（完成后自动刷新）");
        } catch (err) {
          message.error(`整理失败：${String(err)}`);
        }
      },
    });
  };

  const onFindDup = async () => {
    try {
      const id = await api.dedupRun();
      message.info(id == null ? "已有查重任务进行中" : "查重已入队（完成后自动刷新）");
    } catch (e) {
      message.error(`查重失败：${String(e)}`);
    }
  };

  const onExtract = async () => {
    setExtracting(true);
    let e;
    try {
      e = await api.entityEstimate();
    } catch (err) {
      message.error(`估算失败：${String(err)}`);
      return;
    } finally {
      setExtracting(false);
    }
    if (e.docs === 0) {
      message.info("没有待抽取的新文档");
      return;
    }
    const costText = e.est_cost == null ? "费用未知（模型无定价）" : `~¥${e.est_cost.toFixed(4)}`;
    modal.confirm({
      title: "抽取实体与关系",
      content: `将为 ${e.docs} 篇文档抽取实体与关系，预计 ~${e.est_tokens} tokens，${costText}。`,
      okText: "开始",
      cancelText: "取消",
      onOk: async () => {
        try {
          const id = await api.entityRun();
          message[id == null ? "info" : "success"](id == null ? "已有抽取任务进行中" : "已加入抽取队列");
        } catch (err) {
          message.error(`抽取失败：${String(err)}`);
        }
      },
    });
  };

  const onDetect = async () => {
    setDetecting(true);
    let e;
    try {
      e = await api.contradictionEstimate();
    } catch (err) {
      message.error(`估算失败：${String(err)}`);
      return;
    } finally {
      setDetecting(false);
    }
    if (e.pairs === 0) {
      message.info("没有待检测的新文档对");
      return;
    }
    const costText = e.est_cost == null ? "费用未知（模型无定价）" : `~¥${e.est_cost.toFixed(4)}`;
    modal.confirm({
      title: "检测矛盾",
      content: `将判定 ${e.pairs} 对文档，预计 ~${e.est_tokens} tokens，${costText}。`,
      okText: "开始",
      cancelText: "取消",
      onOk: async () => {
        try {
          const id = await api.contradictionRun();
          message[id == null ? "info" : "success"](id == null ? "已有检测任务进行中" : "已加入检测队列");
        } catch (err) {
          message.error(`检测失败：${String(err)}`);
        }
      },
    });
  };

  const onGenerate = async (period: Period) => {
    setGenerating(period);
    let e: SummaryEstimate;
    try {
      e = await api.summaryEstimate(period);
    } catch (err) {
      message.error(`估算失败：${String(err)}`);
      return;
    } finally {
      setGenerating(null);
    }
    const days = period === "week" ? 7 : 30;
    if (e.docs === 0) {
      message.info(`最近 ${days} 天没有新增资料`);
      return;
    }
    const costText = e.est_cost == null ? "费用未知（模型无定价）" : `~¥${e.est_cost.toFixed(4)}`;
    const label = periodLabel(period);
    modal.confirm({
      title: `生成${period === "week" ? "周" : "月"}回顾`,
      content: `将把最近 ${e.docs} 篇资料浓缩为一篇回顾，预计 ~${e.est_tokens} tokens，${costText}。`,
      okText: "生成",
      cancelText: "取消",
      onOk: async () => {
        try {
          const id = await api.summaryRun(period, label);
          message.info(id == null ? "已有回顾任务进行中" : "回顾已入队（完成后自动刷新）");
        } catch (err) {
          message.error(`生成失败：${String(err)}`);
        }
      },
    });
  };

  if (!IN_TAURI) return <Empty description="浏览器预览模式无后端数据" />;

  const columns: ColumnsType<DreamRunRow> = [
    { title: "时间", dataIndex: "started_at", render: fmt },
    { title: "状态", dataIndex: "status" },
    {
      title: "处理",
      render: (_: unknown, r: DreamRunRow) => {
        try {
          const s = JSON.parse(r.stats || "{}");
          return `${s.processed ?? 0} 篇 / ${s.suggested ?? 0} 建议`;
        } catch {
          return "—";
        }
      },
    },
    { title: "费用", dataIndex: "cost", render: (c: number | null) => (c != null ? `¥${c.toFixed(4)}` : "—") },
    {
      title: "",
      render: (_: unknown, r: DreamRunRow) => (
        <Button type="link" size="small" onClick={() => setSelRun(r.id)}>
          报告
        </Button>
      ),
    },
    {
      title: "操作",
      render: (_: unknown, r: DreamRunRow) => {
        if (r.status === "ok" || r.status === "partial") {
          return (
            <Button
              type="link"
              size="small"
              onClick={() => {
                modal.confirm({
                  title: "撤销此次整理",
                  content: "将移除此次 run 的 AI 产出（不影响你已确认/拒绝的标签）",
                  okText: "撤销",
                  cancelText: "取消",
                  onOk: async () => {
                    try {
                      const o = await api.dreamRollback(r.id);
                      void message.success(
                        `已撤销（移除 ${o.removed_tags} 个标签建议${o.removed_doc ? " + 回顾文档" : ""}${o.removed_dedup ? ` + ${o.removed_dedup} 个重复建议` : ""}${o.removed_entities ? ` + ${o.removed_entities} 实体` : ""}${o.removed_relations ? ` + ${o.removed_relations} 关系` : ""}${o.removed_contradictions ? ` + ${o.removed_contradictions} 矛盾` : ""}）`,
                      );
                    } catch (e) {
                      void message.error(`撤销失败：${String(e)}`);
                    } finally {
                      void qc.invalidateQueries({ queryKey: ["dream"] });
                    }
                  },
                });
              }}
            >
              撤销
            </Button>
          );
        }
        if (r.status === "rolled_back") {
          return <Typography.Text type="secondary">已撤销</Typography.Text>;
        }
        return null;
      },
    },
  ];

  const summaryCols: ColumnsType<SummaryRow> = [
    {
      title: "回顾",
      render: (_: unknown, r: SummaryRow) => (
        <Button type="link" size="small" onClick={() => nav(`/doc/${r.doc_id}`)}>
          {r.title}
        </Button>
      ),
    },
    { title: "时间", dataIndex: "created_at", render: fmt },
    { title: "状态", dataIndex: "status" },
    { title: "费用", dataIndex: "cost", render: (c: number | null) => (c != null ? `¥${c.toFixed(4)}` : "—") },
  ];

  return (
    <Space orientation="vertical" size="middle" style={{ width: "100%" }}>
      <Space wrap>
        <Typography.Title level={4} style={{ margin: 0 }}>
          整理（Auto-dream）
        </Typography.Title>
        <Button type="primary" loading={estimating} onClick={onStart}>
          立即整理
        </Button>
        <Button
          onClick={async () => {
            try {
              await api.dreamCancel();
              void message.info("已请求取消（运行中的打标将在下一篇边界停止）");
              void qc.invalidateQueries({ queryKey: ["dream"] });
              void qc.invalidateQueries({ queryKey: ["jobs"] });
            } catch (e) {
              void message.error(String(e));
            }
          }}
        >
          取消运行中
        </Button>
        <Typography.Text type="secondary">为缺口文档补荐标签，确认后生效（不改用户标签）</Typography.Text>
      </Space>

      <Card
        title="周期回顾"
        size="small"
        extra={
          <Space>
            <Button loading={generating === "week"} onClick={() => onGenerate("week")}>
              生成周回顾
            </Button>
            <Button loading={generating === "month"} onClick={() => onGenerate("month")}>
              生成月回顾
            </Button>
          </Space>
        }
      >
        <Typography.Paragraph type="secondary" style={{ marginBottom: 8 }}>
          把最近一周/一月新增的资料浓缩成一篇回顾文档（可被搜索、进图谱）。
        </Typography.Paragraph>
        <Table
          rowKey="run_id"
          size="small"
          loading={summaries.isLoading}
          dataSource={summaries.data ?? []}
          columns={summaryCols}
          pagination={{ pageSize: 5 }}
          locale={{ emptyText: "还没有周期回顾" }}
        />
      </Card>

      <Card title="整理记录" size="small">
        <Table
          rowKey="id"
          size="small"
          loading={runs.isLoading}
          dataSource={runs.data ?? []}
          columns={columns}
          pagination={{ pageSize: 10 }}
        />
      </Card>

      <Card
        title="重复内容"
        size="small"
        extra={<Button onClick={onFindDup}>查找重复</Button>}
      >
        <Typography.Paragraph type="secondary">
          找内容高度重复的文档对（仅建议，绝不自动合并/删除）
        </Typography.Paragraph>
        {(dups.data?.length ?? 0) === 0 ? (
          <Empty description="没有疑似重复" />
        ) : (
          <Space orientation="vertical" style={{ width: "100%" }}>
            {dups.data!.map((p: DedupPair) => (
              <Space key={p.id} wrap>
                <Button type="link" onClick={() => nav(`/doc/${p.doc_a}`)}>{p.title_a}</Button>
                <span>↔</span>
                <Button type="link" onClick={() => nav(`/doc/${p.doc_b}`)}>{p.title_b}</Button>
                <Typography.Text type="secondary">{(p.similarity * 100).toFixed(0)}%</Typography.Text>
                <Button size="small" onClick={async () => {
                  try { await api.dedupDismiss(p.id); message.success("已忽略"); }
                  catch (e) { message.error(`忽略失败：${String(e)}`); }
                  finally { void qc.invalidateQueries({ queryKey: ["dream"] }); }
                }}>忽略</Button>
              </Space>
            ))}
          </Space>
        )}
      </Card>

      <Card
        title="矛盾"
        size="small"
        extra={<Button onClick={onDetect} loading={detecting}>检测矛盾</Button>}
      >
        <Typography.Paragraph type="secondary">
          找知识库里相互矛盾的观点（仅建议，逐对判定较贵）
        </Typography.Paragraph>
        {(contras.data?.length ?? 0) === 0 ? (
          <Empty description="没有检测到矛盾" />
        ) : (
          <Space orientation="vertical" style={{ width: "100%" }}>
            {contras.data!.map((p: ContradictionPair) => (
              <Space key={p.id} orientation="vertical" style={{ width: "100%" }}>
                <Space wrap>
                  <Button type="link" onClick={() => nav(`/doc/${p.doc_a}`)}>{p.title_a}</Button>
                  <span>⚡</span>
                  <Button type="link" onClick={() => nav(`/doc/${p.doc_b}`)}>{p.title_b}</Button>
                  {p.confidence != null && (
                    <Typography.Text type="secondary">{Math.round(p.confidence * 100)}%</Typography.Text>
                  )}
                  <Button size="small" onClick={async () => {
                    try { await api.contradictionDismiss(p.id); message.success("已忽略"); }
                    catch (e) { message.error(`忽略失败：${String(e)}`); }
                    finally { void qc.invalidateQueries({ queryKey: ["dream"] }); }
                  }}>忽略</Button>
                </Space>
                {p.summary && (
                  <Typography.Text type="secondary" style={{ paddingLeft: 8 }}>{p.summary}</Typography.Text>
                )}
              </Space>
            ))}
          </Space>
        )}
      </Card>

      <Card
        title="实体与关系"
        size="small"
        extra={<Button onClick={onExtract} loading={extracting}>抽取实体</Button>}
      >
        <Typography.Paragraph type="secondary">
          找文档里的概念实体与关系（仅建议，确认后生效）
        </Typography.Paragraph>
        <Typography.Text strong>实体</Typography.Text>
        {(ents.data?.length ?? 0) === 0 ? (
          <Empty description="没有待确认的实体建议" />
        ) : (
          <Space orientation="vertical" style={{ width: "100%" }}>
            {ents.data!.map((p: DocEntitySuggestion) => (
              <Space key={p.doc_id} orientation="vertical" style={{ width: "100%" }}>
                <Button type="link" onClick={() => nav(`/doc/${p.doc_id}`)}>{p.title}</Button>
                <Space wrap>
                  {p.entities.map((en: EntitySug) => (
                    <Space key={en.entity_id} wrap>
                      <Tag>{en.name}{en.entity_type ? ` · ${en.entity_type}` : ""}</Tag>
                      <Button size="small" onClick={async () => {
                        try { await api.entityResolve(p.doc_id, en.entity_id, true); }
                        catch (err) { message.error(`确认失败：${String(err)}`); }
                        finally { void qc.invalidateQueries({ queryKey: ["dream"] }); }
                      }}>确认</Button>
                      <Button size="small" onClick={async () => {
                        try { await api.entityResolve(p.doc_id, en.entity_id, false); }
                        catch (err) { message.error(`忽略失败：${String(err)}`); }
                        finally { void qc.invalidateQueries({ queryKey: ["dream"] }); }
                      }}>忽略</Button>
                    </Space>
                  ))}
                </Space>
              </Space>
            ))}
          </Space>
        )}
        <Typography.Text strong style={{ display: "block", marginTop: 12 }}>关系</Typography.Text>
        {(rels.data?.length ?? 0) === 0 ? (
          <Empty description="没有待确认的关系建议" />
        ) : (
          <Space orientation="vertical" style={{ width: "100%" }}>
            {rels.data!.map((r: RelationSuggestion) => (
              <Space key={r.id} wrap>
                <span>{r.src_name} —{r.relation}→ {r.dst_name}</span>
                <Button size="small" onClick={async () => {
                  try { await api.relationResolve(r.id, true); }
                  catch (err) { message.error(`确认失败：${String(err)}`); }
                  finally { void qc.invalidateQueries({ queryKey: ["dream"] }); }
                }}>确认</Button>
                <Button size="small" onClick={async () => {
                  try { await api.relationResolve(r.id, false); }
                  catch (err) { message.error(`忽略失败：${String(err)}`); }
                  finally { void qc.invalidateQueries({ queryKey: ["dream"] }); }
                }}>忽略</Button>
              </Space>
            ))}
          </Space>
        )}
      </Card>

      {selRun != null && (
        <Card
          title={`报告 · run #${selRun}：有新建议的文档`}
          size="small"
          extra={
            <Button size="small" onClick={() => setSelRun(null)}>
              关闭
            </Button>
          }
        >
          {(detail.data?.length ?? 0) === 0 ? (
            <Empty description="该 run 无待确认的新建议" />
          ) : (
            <Space orientation="vertical" style={{ width: "100%" }}>
              {detail.data!.map((d) => (
                <Space key={d.doc_id} wrap>
                  <Button type="link" onClick={() => nav(`/doc/${d.doc_id}`)}>
                    {d.title}
                  </Button>
                  {d.tags.map((t) => (
                    <Tag key={t} color="processing">
                      {t}
                    </Tag>
                  ))}
                </Space>
              ))}
            </Space>
          )}
        </Card>
      )}
    </Space>
  );
}
