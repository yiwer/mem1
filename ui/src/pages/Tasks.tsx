import { App as AntApp, Badge, Button, Space, Table, Tooltip, Typography } from "antd";
import type { ColumnsType } from "antd/es/table";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "react-router-dom";
import { isTauri } from "@tauri-apps/api/core";
import { api } from "../api/commands";
import type { IngestJobRow } from "../api/types";

const IN_TAURI = isTauri();
const JOB_STATUS: Record<string, { text: string; color: string }> = {
  queued: { text: "排队", color: "default" },
  running: { text: "执行中", color: "processing" },
  succeeded: { text: "成功", color: "success" },
  failed: { text: "失败", color: "error" },
  cancelled: { text: "已取消", color: "default" },
  paused: { text: "已暂停", color: "warning" },
};

export default function TasksPage() {
  const { message } = AntApp.useApp();
  const qc = useQueryClient();
  const nav = useNavigate();
  const q = useQuery({
    queryKey: ["jobs"],
    queryFn: () => api.listIngestJobs(100),
    enabled: IN_TAURI,
    refetchInterval: (qq) =>
      qq.state.data?.some((j) => j.status === "queued" || j.status === "running") ? 1500 : 10000,
  });

  const columns: ColumnsType<IngestJobRow> = [
    { title: "任务", dataIndex: "job_id", width: 80, render: (v) => `#${v}` },
    {
      title: "文档",
      dataIndex: "doc_title",
      ellipsis: true,
      render: (t, r) =>
        r.doc_id ? <a onClick={() => nav(`/doc/${r.doc_id}`)}>{t ?? r.doc_id}</a> : "—",
    },
    {
      title: "状态",
      dataIndex: "status",
      width: 110,
      render: (s: string) => {
        const m = JOB_STATUS[s] ?? { text: s, color: "default" };
        return <Badge status={m.color as never} text={m.text} />;
      },
    },
    { title: "尝试", dataIndex: "attempts", width: 70 },
    {
      title: "错误",
      dataIndex: "error",
      ellipsis: true,
      render: (e: string | null) => (e ? <Tooltip title={e}>{e}</Tooltip> : "—"),
    },
    {
      title: "操作",
      width: 110,
      render: (_, r) =>
        r.status === "failed" && r.doc_id ? (
          <Button
            size="small"
            onClick={() =>
              api
                .retryIngest(r.doc_id!)
                .then(() => {
                  // 双击无害：pipeline::retry 有活跃 job 守卫（幂等 no-op）
                  message.info("已重新入队");
                  qc.invalidateQueries({ queryKey: ["jobs"] });
                  qc.invalidateQueries({ queryKey: ["documents"] });
                })
                .catch((e) => message.error(`重试失败：${String(e)}`))
            }
          >
            重试
          </Button>
        ) : null,
    },
  ];

  return (
    <Space orientation="vertical" size="middle" style={{ width: "100%" }}>
      <Typography.Title level={4} style={{ margin: 0 }}>
        任务中心
      </Typography.Title>
      {q.isError && (
        <Typography.Text type="danger">加载失败：{String(q.error)}</Typography.Text>
      )}
      <Table
        rowKey="job_id"
        size="middle"
        loading={q.isLoading}
        dataSource={q.data ?? []}
        columns={columns}
        pagination={{ pageSize: 20 }}
      />
    </Space>
  );
}
