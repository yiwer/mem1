import { useState } from "react";
import { App as AntApp, Button, Card, Empty, Space, Table, Tag, Typography } from "antd";
import type { ColumnsType } from "antd/es/table";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "react-router-dom";
import { isTauri } from "@tauri-apps/api/core";
import { api } from "../api/commands";
import type { DreamRunRow, Period, SummaryEstimate, SummaryRow } from "../api/types";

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
                        `已撤销（移除 ${o.removed_tags} 个建议${o.removed_doc ? " + 回顾文档" : ""}）`,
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
