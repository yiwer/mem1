import { useState } from "react";
import { App as AntApp, Button, Card, Empty, Space, Table, Tag, Typography } from "antd";
import type { ColumnsType } from "antd/es/table";
import { useQuery } from "@tanstack/react-query";
import { useNavigate } from "react-router-dom";
import { isTauri } from "@tauri-apps/api/core";
import { api } from "../api/commands";
import type { DreamRunRow } from "../api/types";

const IN_TAURI = isTauri();

function fmt(ms: number | null): string {
  return ms != null ? new Date(ms).toLocaleString("zh-CN", { hour12: false }) : "—";
}

export default function Dream() {
  const { message, modal } = AntApp.useApp();
  const nav = useNavigate();
  const [selRun, setSelRun] = useState<number | null>(null);
  const [estimating, setEstimating] = useState(false);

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

  if (!IN_TAURI) return <Empty description="浏览器预览模式无后端数据" />;

  const columns: ColumnsType<DreamRunRow> = [
    { title: "时间", dataIndex: "started_at", render: fmt },
    { title: "状态", dataIndex: "status" },
    { title: "处理", render: (_: unknown, r: DreamRunRow) => {
        try { const s = JSON.parse(r.stats || "{}"); return `${s.processed ?? 0} 篇 / ${s.suggested ?? 0} 建议`; }
        catch { return "—"; } } },
    { title: "费用", dataIndex: "cost", render: (c: number | null) => c != null ? `¥${c.toFixed(4)}` : "—" },
    { title: "", render: (_: unknown, r: DreamRunRow) => <Button type="link" size="small" onClick={() => setSelRun(r.id)}>报告</Button> },
  ];

  return (
    <Space orientation="vertical" size="middle" style={{ width: "100%" }}>
      <Space wrap>
        <Typography.Title level={4} style={{ margin: 0 }}>整理（Auto-dream）</Typography.Title>
        <Button type="primary" loading={estimating} onClick={onStart}>立即整理</Button>
        <Typography.Text type="secondary">为缺口文档补荐标签，确认后生效（不改用户标签）</Typography.Text>
      </Space>
      <Card title="整理记录" size="small">
        <Table rowKey="id" size="small" loading={runs.isLoading}
               dataSource={runs.data ?? []} columns={columns} pagination={{ pageSize: 10 }} />
      </Card>
      {selRun != null && (
        <Card title={`报告 · run #${selRun}：有新建议的文档`} size="small"
              extra={<Button size="small" onClick={() => setSelRun(null)}>关闭</Button>}>
          {(detail.data?.length ?? 0) === 0 ? (
            <Empty description="该 run 无待确认的新建议" />
          ) : (
            <Space orientation="vertical" style={{ width: "100%" }}>
              {detail.data!.map((d) => (
                <Space key={d.doc_id} wrap>
                  <Button type="link" onClick={() => nav(`/doc/${d.doc_id}`)}>{d.title}</Button>
                  {d.tags.map((t) => <Tag key={t} color="processing">{t}</Tag>)}
                </Space>
              ))}
            </Space>
          )}
        </Card>
      )}
    </Space>
  );
}
