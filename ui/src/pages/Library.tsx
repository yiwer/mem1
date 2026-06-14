import { useEffect, useMemo, useState, type Key } from "react";
import {
  App as AntApp, Badge, Button, DatePicker, Empty, Input, Modal, Segmented, Select, Space,
  Table, Tag, Typography,
} from "antd";
import type { ColumnsType } from "antd/es/table";
import { InboxOutlined, UploadOutlined } from "@ant-design/icons";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "react-router-dom";
import { isTauri } from "@tauri-apps/api/core";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { api } from "../api/commands";
import type { DateDim, DeleteOutcome, DocListItem, UploadOutcome } from "../api/types";
import { SOURCE_LABEL, STATUS_LABEL } from "../api/types";

const IN_TAURI = isTauri();
const DIM_OPTIONS = [
  { label: "按上传时间", value: "uploaded" },
  { label: "按文件创建时间", value: "file_created" },
  { label: "按内容日期", value: "content_date" },
];

function fmt(ms: number | null): string {
  // 显式判 null：epoch=0 虽不可达但不应显示为 "—"
  return ms != null ? new Date(ms).toLocaleString("zh-CN", { hour12: false }) : "—";
}

export default function Library() {
  const { message, modal } = AntApp.useApp();
  const qc = useQueryClient();
  const nav = useNavigate();
  const [dim, setDim] = useState<DateDim>("uploaded");
  const [sources, setSources] = useState<string[]>([]);
  const [tagId, setTagId] = useState<number | null>(null);
  const [range, setRange] = useState<[number | null, number | null]>([null, null]);
  const [rangeIso, setRangeIso] = useState<[string | null, string | null]>([null, null]);
  const [page, setPage] = useState(1);
  const [selectedRowKeys, setSelectedRowKeys] = useState<Key[]>([]);
  const [matchAllOpen, setMatchAllOpen] = useState(false);
  const [confirmText, setConfirmText] = useState("");
  const [deleting, setDeleting] = useState(false);

  const filters = useMemo(
    () => ({
      sources,
      tag_id: tagId,
      date_from_ms: range[0],
      date_to_ms: range[1],
      date_from_iso: rangeIso[0],
      date_to_iso: rangeIso[1],
    }),
    [sources, tagId, range, rangeIso],
  );

  const docs = useQuery({
    queryKey: ["documents", dim, filters, page],
    queryFn: () => api.listDocuments(dim, filters, page, 20),
    enabled: IN_TAURI,
    refetchInterval: (q) =>
      q.state.data?.items.some((d) => d.status === "queued" || d.status === "processing")
        ? 2000
        : false, // 摄取进行中轮询兜底（事件桥为主）；谓词只看本页——
    //            其他页进行中的刷新由 jobs:changed 事件桥负责
  });
  const tags = useQuery({ queryKey: ["tags"], queryFn: api.listAllTags, enabled: IN_TAURI });

  const handleOutcomes = (outs: UploadOutcome[]) => {
    const queued = outs.filter((o) => o.result.kind === "queued").length;
    const dup = outs.filter((o) => o.result.kind === "duplicate").length;
    const errs = outs.filter((o) => o.result.kind === "error");
    if (queued) message.success(`${queued} 个文件已入队摄取`);
    if (dup) message.info(`${dup} 个重复文件已跳过（FR-106）`);
    errs.forEach((o) =>
      message.error(`${o.file}: ${o.result.kind === "error" ? o.result.message : ""}`),
    );
    qc.invalidateQueries({ queryKey: ["documents"] });
    qc.invalidateQueries({ queryKey: ["jobs"] });
  };

  const pickAndUpload = async () => {
    const picked = await openDialog({
      multiple: true,
      filters: [{ name: "文档", extensions: ["md", "txt", "pdf", "docx"] }],
    });
    if (!picked) return;
    const paths = Array.isArray(picked) ? picked : [picked];
    handleOutcomes(await api.uploadFiles(paths));
  };

  const total = docs.data?.total ?? 0;
  const hasFilter =
    sources.length > 0 || tagId != null ||
    range[0] != null || range[1] != null || rangeIso[0] != null || rangeIso[1] != null;

  const afterDelete = (r: DeleteOutcome) => {
    if (r.failed.length) {
      message.warning(`已删除 ${r.deleted} 项，${r.failed.length} 项失败`);
    } else {
      message.success(`已删除 ${r.deleted} 项`);
    }
    setSelectedRowKeys([]);
    qc.invalidateQueries({ queryKey: ["documents"] });
    qc.invalidateQueries({ queryKey: ["tags"] });
    qc.invalidateQueries({ queryKey: ["jobs"] });
  };

  const confirmDelete = (ids: number[]) => {
    modal.confirm({
      title: `确认删除 ${ids.length} 项？此操作不可撤销。`,
      content:
        "同时删除其分块 / 向量 / 标签关联；会话还会删除全部消息。上传文件可重新导入，归档会话需重新归档。",
      okText: "删除",
      okButtonProps: { danger: true },
      cancelText: "取消",
      onOk: async () => {
        try {
          afterDelete(await api.deleteDocuments(ids));
        } catch (e) {
          message.error(`删除失败：${String(e)}`);
        }
      },
    });
  };

  const doDeleteByFilter = async () => {
    setDeleting(true);
    try {
      const r = await api.deleteDocumentsByFilter(dim, filters);
      setMatchAllOpen(false);
      afterDelete(r);
    } catch (e) {
      message.error(`删除失败：${String(e)}`);
    } finally {
      setDeleting(false);
    }
  };

  // 拖拽导入（FR-101）：Tauri webview 原生 drag-drop 事件携带文件系统路径
  useEffect(() => {
    if (!IN_TAURI) return;
    let un: (() => void) | undefined;
    void getCurrentWebview()
      .onDragDropEvent((e) => {
        if (e.payload.type === "drop" && e.payload.paths.length) {
          void api.uploadFiles(e.payload.paths).then(handleOutcomes);
        }
      })
      .then((f) => (un = f));
    return () => un?.();
    // handleOutcomes 内只捕获 message/qc（两者为 Provider 生命周期内稳定引用），
    // 不依赖任何组件 state，故 [] 依赖安全。警告：若未来 handleOutcomes 引用
    // state（dim/filters/page 等），必须改 useRef 模式否则拖拽回调将读到陈旧值。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const columns: ColumnsType<DocListItem> = [
    {
      title: "标题",
      dataIndex: "title",
      ellipsis: true,
      render: (t: string, r) => (
        <a onClick={() => nav(`/doc/${r.id}`)}>
          {t}
          {r.file_ext ? <Typography.Text type="secondary"> .{r.file_ext}</Typography.Text> : null}
        </a>
      ),
    },
    {
      title: "来源",
      dataIndex: "source",
      width: 110,
      render: (s: string) => SOURCE_LABEL[s] ?? s,
    },
    {
      title: "状态",
      dataIndex: "status",
      width: 100,
      render: (s: string) => {
        const m = STATUS_LABEL[s] ?? { text: s, color: "default" };
        return <Badge status={m.color as never} text={m.text} />;
      },
    },
    {
      title: "标签",
      dataIndex: "tags",
      width: 200,
      render: (ts: string[]) => (
        <>{ts.map((t) => <Tag key={t}>{t}</Tag>)}</>
      ),
    },
    { title: "上传时间", dataIndex: "uploaded_at", width: 165, render: fmt },
    { title: "文件创建", dataIndex: "file_created_at", width: 165, render: fmt },
    { title: "内容日期", dataIndex: "content_date", width: 110, render: (d) => d ?? "—" },
    {
      title: "操作",
      width: 80,
      render: (_: unknown, r: DocListItem) => (
        <Button type="link" danger size="small" onClick={() => confirmDelete([r.id])}>
          删除
        </Button>
      ),
    },
  ];

  return (
    <Space orientation="vertical" size="middle" style={{ width: "100%" }}>
      <Space wrap>
        <Typography.Title level={4} style={{ margin: 0 }}>资料库</Typography.Title>
        <Button type="primary" icon={<UploadOutlined />} disabled={!IN_TAURI} onClick={pickAndUpload}>
          上传文件
        </Button>
        <Button
          danger
          disabled={selectedRowKeys.length === 0}
          onClick={() => confirmDelete(selectedRowKeys.map(Number))}
        >
          删除所选 ({selectedRowKeys.length})
        </Button>
        <Button
          danger
          disabled={!hasFilter || total === 0}
          title={hasFilter ? undefined : "请先筛选后再批量删除"}
          onClick={() => { setConfirmText(""); setMatchAllOpen(true); }}
        >
          删除全部匹配 ({total})
        </Button>
        <Typography.Text type="secondary">
          <InboxOutlined /> 或直接把 md / txt / pdf / docx 拖进窗口
        </Typography.Text>
      </Space>
      <Space wrap>
        <Segmented options={DIM_OPTIONS} value={dim} onChange={(v) => { setDim(v as DateDim); setPage(1); }} />
        <Select
          mode="multiple"
          allowClear
          placeholder="来源"
          style={{ minWidth: 160 }}
          options={Object.entries(SOURCE_LABEL).map(([v, l]) => ({ value: v, label: l }))}
          value={sources}
          onChange={(v) => { setSources(v); setPage(1); }}
        />
        <Select
          allowClear
          showSearch
          placeholder="标签"
          style={{ minWidth: 140 }}
          optionFilterProp="label"
          options={(tags.data ?? []).map((t) => ({ value: t.id, label: `${t.name} (${t.count})` }))}
          value={tagId ?? undefined}
          onChange={(v) => { setTagId(v ?? null); setPage(1); }}
        />
        <DatePicker.RangePicker
          onChange={(r) => {
            setRange([
              r?.[0]?.startOf("day").valueOf() ?? null,
              r?.[1]?.endOf("day").valueOf() ?? null,
            ]);
            setRangeIso([
              r?.[0]?.format("YYYY-MM-DD") ?? null,
              r?.[1]?.format("YYYY-MM-DD") ?? null,
            ]);
            setPage(1);
          }}
        />
      </Space>
      {!IN_TAURI ? (
        <Empty description="浏览器预览模式无后端数据" />
      ) : (
        <Table
          rowKey="id"
          rowSelection={{
            selectedRowKeys,
            onChange: setSelectedRowKeys,
            preserveSelectedRowKeys: true,
          }}
          size="middle"
          loading={docs.isLoading}
          dataSource={docs.data?.items ?? []}
          columns={columns}
          pagination={{
            current: page,
            pageSize: 20,
            total: docs.data?.total ?? 0,
            onChange: setPage,
            showTotal: (t) => `共 ${t} 篇`,
          }}
        />
      )}
      <Modal
        open={matchAllOpen}
        title="删除全部匹配筛选的文档"
        okText="删除"
        okButtonProps={{ danger: true, disabled: confirmText !== String(total) }}
        cancelText="取消"
        confirmLoading={deleting}
        onOk={doDeleteByFilter}
        onCancel={() => setMatchAllOpen(false)}
      >
        <Typography.Paragraph>
          将删除符合当前筛选的全部 <b>{total}</b> 项（跨所有页）。此操作不可撤销，
          含其分块 / 向量 / 标签关联；会话还会删除全部消息。
        </Typography.Paragraph>
        <Typography.Paragraph>请输入 <b>{total}</b> 以确认：</Typography.Paragraph>
        <Input
          value={confirmText}
          onChange={(e) => setConfirmText(e.target.value)}
          placeholder="输入条数"
        />
      </Modal>
    </Space>
  );
}
