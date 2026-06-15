import { useEffect, useState } from "react";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import {
  Alert,
  App as AntApp,
  Button,
  Card,
  Descriptions,
  Form,
  Input,
  InputNumber,
  Modal,
  Popconfirm,
  Segmented,
  Select,
  Space,
  Switch,
  Table,
  Tag,
  Typography,
} from "antd";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { invoke, isTauri } from "@tauri-apps/api/core";
import { api } from "../api/commands";
import type { McpOverview, ModelBinding, Period, PrivacyRow, ProviderView, TaskModels, UsageView } from "../api/types";
import { moderationHint } from "../api/moderation";

const IN_TAURI = isTauri();
type AppStatus = { version: string; data_dir: string; schema_version: number };

// ── Provider 管理卡（FR-601/603）────────────────────────────────────────────

function ProviderCard() {
  const { message, modal } = AntApp.useApp();
  const qc = useQueryClient();
  const ov = useQuery({
    queryKey: ["settings"],
    queryFn: api.getSettingsOverview,
    enabled: IN_TAURI,
  });
  const [editing, setEditing] = useState<ProviderView | null | "new">(null);
  const [form] = Form.useForm();
  const [testing, setTesting] = useState<string | null>(null);

  const save = useMutation({
    mutationFn: async () => {
      const v = await form.validateFields();
      await api.saveProvider({
        name: v.name as string,
        baseUrl: v.base_url as string,
        model: v.model as string,
        noEmbedding: !!(v.no_embedding as boolean | undefined),
        apiKey: (v.api_key as string | undefined)?.trim() || null,
      });
    },
    onSuccess: () => {
      message.success("已保存（密钥存入系统凭据库，不落配置文件）");
      setEditing(null);
      // 隐私清单展示 provider 端点，随设置一并失效（评审修复）
      void qc.invalidateQueries({ queryKey: ["settings"] });
      void qc.invalidateQueries({ queryKey: ["privacy"] });
    },
    onError: (e) => { void message.error(String(e)); },
  });

  const test = async (name: string) => {
    setTesting(name);
    try {
      const r = await api.testProvider(name);
      modal.info({
        title: `连通性：${name}`,
        content: (
          <div>
            <p>对话：{r.chat_ok ? "✅ 可用" : `❌ ${r.chat_error ?? "未知错误"}`}</p>
            <p>
              向量：
              {r.embed_ok === null
                ? "（未绑定 embed 任务，未测）"
                : r.embed_ok
                  ? `✅ 可用，实测维度 ${r.embed_dim ?? "—"}`
                  : `❌ ${r.embed_error ?? "未知错误"}`}
            </p>
            {(() => {
              const hint = moderationHint(`${r.chat_error ?? ""} ${r.embed_error ?? ""}`);
              return hint ? <Typography.Text type="warning">{hint}</Typography.Text> : null;
            })()}
          </div>
        ),
      });
    } catch (e) {
      void message.error(String(e));
    } finally {
      setTesting(null);
    }
  };

  return (
    <Card
      title="模型 Provider（OpenAI 兼容）"
      extra={
        <Space>
          <Button
            size="small"
            onClick={() =>
              void api
                .applyPreset("dashscope")
                .then(() => {
                  void qc.invalidateQueries({ queryKey: ["settings"] });
                  void qc.invalidateQueries({ queryKey: ["privacy"] });
                })
                .catch((e: unknown) => { void message.error(String(e)); })
            }
          >
            + DashScope 预设
          </Button>
          <Button
            size="small"
            onClick={() =>
              void api
                .applyPreset("deepseek")
                .then(() => {
                  void qc.invalidateQueries({ queryKey: ["settings"] });
                  void qc.invalidateQueries({ queryKey: ["privacy"] });
                })
                .catch((e: unknown) => { void message.error(String(e)); })
            }
          >
            + DeepSeek 预设
          </Button>
          <Button
            size="small"
            type="primary"
            onClick={() => {
              form.resetFields();
              setEditing("new");
            }}
          >
            自定义
          </Button>
        </Space>
      }
    >
      <Table<ProviderView>
        rowKey="name"
        size="small"
        pagination={false}
        dataSource={ov.data?.providers ?? []}
        columns={[
          { title: "名称", dataIndex: "name" },
          { title: "端点", dataIndex: "base_url", ellipsis: true },
          { title: "默认模型", dataIndex: "model" },
          {
            title: "能力",
            render: (_, p) => (
              <Space>
                {p.no_embedding && <Tag color="warning">无 embedding</Tag>}
                {p.has_key ? <Tag color="success">已配密钥</Tag> : <Tag>缺密钥</Tag>}
              </Space>
            ),
          },
          {
            title: "操作",
            render: (_, p) => (
              <Space>
                <Button
                  size="small"
                  loading={testing === p.name}
                  disabled={!p.has_key}
                  onClick={() => void test(p.name)}
                >
                  测试
                </Button>
                <Button
                  size="small"
                  onClick={() => {
                    form.setFieldsValue({ ...p, api_key: "" });
                    setEditing(p);
                  }}
                >
                  编辑
                </Button>
                <Popconfirm
                  title="删除该 provider？（绑定将被清除）"
                  onConfirm={() =>
                    void api
                      .deleteProvider(p.name)
                      .then(() => {
                        void qc.invalidateQueries({ queryKey: ["settings"] });
                        void qc.invalidateQueries({ queryKey: ["privacy"] });
                      })
                      .catch((e: unknown) => { void message.error(String(e)); })
                  }
                >
                  <Button size="small" danger>
                    删除
                  </Button>
                </Popconfirm>
              </Space>
            ),
          },
        ]}
      />
      <Modal
        open={editing !== null}
        title={editing === "new" ? "新增 Provider" : "编辑 Provider"}
        onCancel={() => setEditing(null)}
        onOk={() => save.mutate()}
        confirmLoading={save.isPending}
      >
        <Form form={form} layout="vertical">
          <Form.Item name="name" label="名称" rules={[{ required: true }]}>
            <Input disabled={editing !== "new"} />
          </Form.Item>
          <Form.Item
            name="base_url"
            label="Base URL（OpenAI 兼容端点）"
            rules={[{ required: true }]}
          >
            <Input placeholder="https://.../v1" />
          </Form.Item>
          <Form.Item name="model" label="默认对话模型" rules={[{ required: true }]}>
            <Input />
          </Form.Item>
          <Form.Item name="api_key" label="API Key（留空 = 不修改；仅写入系统凭据库）">
            <Input.Password
              autoComplete="new-password"
              placeholder={
                editing !== "new" && editing?.has_key ? "已配置（留空保留现有密钥）" : undefined
              }
            />
          </Form.Item>
          <Form.Item name="no_embedding" label="该端点无 embedding 能力" valuePropName="checked">
            <Switch />
          </Form.Item>
        </Form>
      </Modal>
    </Card>
  );
}

// ── 任务映射卡（FR-602：embedding 与生成端点分离）──────────────────────────

function TaskModelsCard() {
  const { message } = AntApp.useApp();
  const qc = useQueryClient();
  const ov = useQuery({
    queryKey: ["settings"],
    queryFn: api.getSettingsOverview,
    enabled: IN_TAURI,
  });
  const [form] = Form.useForm();
  // initialValues 仅首次挂载生效（rc-form 语义）——外部变更（删 provider 时
  // Rust 侧清绑定等）刷新后必须显式回写，否则下拉残留已删 provider（评审修复）。
  // react-query 结构共享保证 data 引用仅在内容真变时更新，不会误清在编辑值。
  const tmData = ov.data?.task_models;
  useEffect(() => {
    if (tmData) {
      form.setFieldsValue(tmData as unknown as Record<string, ModelBinding | null>);
    }
  }, [tmData, form]);
  if (!ov.data) return null;
  const providers = ov.data.providers;

  const bindingField = (task: keyof TaskModels, label: string, hint?: string) => (
    <Space.Compact style={{ width: "100%", marginBottom: 8 }}>
      <Form.Item name={[task, "provider"] as [keyof TaskModels, "provider"]} noStyle>
        <Select
          allowClear
          placeholder={`${label}：provider`}
          style={{ width: "45%" }}
          options={providers.map((p) => ({
            value: p.name,
            label:
              p.no_embedding && task === "embed"
                ? `${p.name}（无 embedding！）`
                : p.name,
          }))}
        />
      </Form.Item>
      <Form.Item name={[task, "model"] as [keyof TaskModels, "model"]} noStyle>
        <Input placeholder={hint ?? "模型名"} style={{ width: "55%" }} />
      </Form.Item>
    </Space.Compact>
  );

  const initial = ov.data.task_models as unknown as Record<string, ModelBinding | null>;

  return (
    <Card title="任务 → 模型映射（FR-602：embedding 与生成端点分离）">
      <Form
        form={form}
        initialValues={initial}
        onFinish={async (v: Record<string, { provider?: string; model?: string } | null>) => {
          const norm = (
            b?: { provider?: string; model?: string } | null,
          ): ModelBinding | null =>
            b?.provider && b?.model
              ? { provider: b.provider, model: b.model }
              : null;
          const tm: TaskModels = {
            qa: norm(v.qa),
            summary: norm(v.summary),
            tagging: norm(v.tagging),
            embed: norm(v.embed),
          };
          // 指向已删 provider 的绑定（表单残留/竞态）一律拒绝——防持久化悬挂绑定（评审修复）
          const dangling = Object.values(tm).find(
            (b) => b && !providers.some((p) => p.name === b.provider),
          );
          if (dangling) {
            void message.error(`绑定的 provider「${dangling.provider}」已不存在，请重新选择`);
            return;
          }
          const embedProvider = providers.find((p) => p.name === tm.embed?.provider);
          if (embedProvider?.no_embedding) {
            void message.error(
              "所选 provider 标记为无 embedding 能力（如 DeepSeek 官方 API）",
            );
            return;
          }
          try {
            await api.setTaskModels(tm);
            void message.success("映射已保存");
            // 隐私清单「实时来自任务映射」——绑定变更必须连带失效（评审修复）
            void qc.invalidateQueries({ queryKey: ["settings"] });
            void qc.invalidateQueries({ queryKey: ["privacy"] });
          } catch (e) {
            void message.error(String(e));
          }
        }}
      >
        {bindingField("embed", "向量化", "text-embedding-v4")}
        {bindingField("qa", "问答（M3）")}
        {bindingField("summary", "摘要（M3）")}
        {bindingField("tagging", "建议标签（M3）")}
        <Button type="primary" htmlType="submit">
          保存映射
        </Button>
      </Form>
    </Card>
  );
}

// ── 向量索引卡（A9：维度变更/模型切换后重建）──────────────────────────────

function VectorIndexCard() {
  const { message, modal } = AntApp.useApp();
  const qc = useQueryClient();
  const ov = useQuery({
    queryKey: ["settings"],
    queryFn: api.getSettingsOverview,
    enabled: IN_TAURI,
  });
  const [dim, setDim] = useState<number | null>(null);
  const [estimating, setEstimating] = useState(false);
  if (!ov.data) return null;
  return (
    <Card title="向量索引">
      <Space>
        <Typography.Text>维度（64–4096）：</Typography.Text>
        <InputNumber
          min={64}
          max={4096}
          value={dim ?? ov.data.embedding_dim}
          onChange={(v) => setDim(v)}
        />
        <Button
          loading={estimating}
          onClick={async () => {
            if (estimating) return; // 双击会叠出两个确认弹窗（评审修复）
            setEstimating(true);
            try {
              if (dim !== null && dim !== ov.data!.embedding_dim) {
                await api.setEmbeddingDim(dim);
                // 提交后回归跟随 settings 值，防输入态永久遮蔽外部变更（评审修复）
                setDim(null);
                void qc.invalidateQueries({ queryKey: ["settings"] });
              }
              const est = await api.estimateReembed();
              modal.confirm({
                title: "重建向量索引",
                content: `将重嵌入 ${est.chunks} 个分块（约 ${est.est_tokens} token 外发调用）。维度变更会先清空旧索引。确认？`,
                onOk: async () => {
                  try {
                    const r = await api.startReembed();
                    void message.info(
                      r.job_id !== null
                        ? "重建任务已入队（任务中心可见）"
                        : "已有进行中的重建任务",
                    );
                    void qc.invalidateQueries({ queryKey: ["jobs"] });
                  } catch (e) {
                    void message.error(String(e));
                  }
                },
              });
            } catch (e) {
              void message.error(String(e));
            } finally {
              setEstimating(false);
            }
          }}
        >
          重建索引（维度/模型变更后）
        </Button>
      </Space>
    </Card>
  );
}

// ── 隐私面板 + 离线开关（FR-604）────────────────────────────────────────────

function PrivacyCard() {
  const { message } = AntApp.useApp();
  const qc = useQueryClient();
  const ov = useQuery({ queryKey: ["settings"], queryFn: api.getSettingsOverview, enabled: IN_TAURI });
  const manifest = useQuery({ queryKey: ["privacy"], queryFn: api.privacyManifest, enabled: IN_TAURI });

  const offlineMutation = useMutation({
    mutationFn: (v: boolean) => api.setOffline(v),
    onSuccess: (r, v) => {
      // paused 链路 M2 未启用（设计 §11.3），resumed_jobs 常为 0——仅非零时提及（终审修复）
      void message.info(
        v
          ? "已离线：停用一切外发调用（浏览与关键词检索不受影响）"
          : `已恢复在线：${r.resumed_jobs > 0 ? `续跑 ${r.resumed_jobs} 个任务、` : ""}补全 ${r.reenqueued_docs} 篇文档向量`,
      );
      void qc.invalidateQueries();
    },
    onError: (e) => { void message.error(String(e)); },
  });

  return (
    <Card title="隐私与离线（FR-604）">
      <Space orientation="vertical" size="middle" style={{ width: "100%" }}>
        <Space>
          <Typography.Text strong>全局离线模式</Typography.Text>
          <Switch
            checked={ov.data?.offline ?? false}
            loading={offlineMutation.isPending}
            disabled={!IN_TAURI}
            onChange={(v) => { offlineMutation.mutate(v); }}
          />
          <Typography.Text type="secondary">
            开启后语义/混合检索与摄取向量化暂停，恢复后自动补全
          </Typography.Text>
        </Space>
        <Typography.Text strong>数据外发清单（实时来自任务映射）</Typography.Text>
        <Table<PrivacyRow>
          rowKey="task"
          size="small"
          pagination={false}
          dataSource={manifest.data ?? []}
          locale={{ emptyText: "未配置任何外发任务——完全本地运行" }}
          columns={[
            { title: "任务", dataIndex: "task" },
            {
              title: "Provider",
              dataIndex: "provider",
              render: (v: string | null) => v ?? <Tag>未配置（不外发）</Tag>,
            },
            { title: "端点", dataIndex: "base_url", ellipsis: true, render: (v: string | null) => v ?? "—" },
            { title: "外发内容", dataIndex: "payload_desc" },
          ]}
        />
        <Typography.Text type="secondary">
          除上述 LLM 调用外，应用不与任何网络服务通信；原件、目录结构与未涉及内容绝不上传（NFR-1）。
        </Typography.Text>
      </Space>
    </Card>
  );
}

// ── MCP 接入卡（FR-201/203/207）──────────────────────────────────────────────

function McpCard() {
  const { message, modal } = AntApp.useApp();
  const qc = useQueryClient();
  const ov = useQuery({ queryKey: ["mcp"], queryFn: api.mcpOverview, enabled: IN_TAURI });
  const [showToken, setShowToken] = useState(false);
  const apply = useMutation({
    mutationFn: (v: { enabled: boolean; port: number }) => api.setMcpConfig(v.enabled, v.port),
    onSuccess: () => {
      void message.success("已应用（server 已按新配置重启）");
      void qc.invalidateQueries({ queryKey: ["mcp"] });
    },
    onError: (e) => { void message.error(String(e)); },
  });
  const reset = useMutation({
    mutationFn: api.resetMcpToken,
    onSuccess: () => {
      void message.warning("token 已重置——旧接入立即失效，请按新命令重新接入");
      void qc.invalidateQueries({ queryKey: ["mcp"] });
    },
    onError: (e) => { void message.error(String(e)); },
  });
  const [port, setPort] = useState<number | null>(null);
  if (!ov.data) return null;
  const d: McpOverview = ov.data;
  const copy = (text: string, label: string) => {
    void navigator.clipboard.writeText(text).then(
      () => { void message.success(`${label}已复制`); },
      () => { void message.error("复制失败"); },
    );
  };
  return (
    <Card title="MCP 接入（Claude Code / Desktop）">
      <Space orientation="vertical" size="middle" style={{ width: "100%" }}>
        <Space>
          <Typography.Text strong>启用</Typography.Text>
          <Switch
            checked={d.enabled}
            disabled={!IN_TAURI}
            loading={apply.isPending}
            onChange={(v) => { apply.mutate({ enabled: v, port: port ?? d.configured_port }); }}
          />
          <Typography.Text>端口：</Typography.Text>
          <InputNumber
            min={1024} max={65535}
            value={port ?? d.configured_port}
            onChange={(v) => { setPort(v); }}
          />
          <Button
            loading={apply.isPending}
            onClick={() => { apply.mutate({ enabled: d.enabled, port: port ?? d.configured_port }); setPort(null); }}
          >
            应用端口
          </Button>
          {d.running ? (
            <Tag color="success">运行中 :{d.actual_port}</Tag>
          ) : d.error ? (
            <Tag color="error">启动失败</Tag>
          ) : (
            <Tag>未运行</Tag>
          )}
        </Space>
        {d.error && <Alert type="error" showIcon message={`MCP 启动失败：${d.error}（如端口被占用请改端口后应用）`} />}
        <Space>
          <Typography.Text strong>Token</Typography.Text>
          <Typography.Text code>
            {showToken ? d.token : "•".repeat(12)}
          </Typography.Text>
          <Button size="small" onClick={() => { setShowToken((s) => !s); }}>
            {showToken ? "隐藏" : "显示"}
          </Button>
          <Button size="small" onClick={() => { copy(d.token, "token "); }}>复制</Button>
          <Button
            size="small" danger loading={reset.isPending}
            onClick={() =>
              modal.confirm({
                title: "重置 MCP token？",
                content: "旧 token 立即失效，所有已接入的 Claude Code/Desktop 需要用新命令重新接入。",
                onOk: () => { reset.mutate(); },
              })
            }
          >
            重置
          </Button>
        </Space>
        <Typography.Text strong>一键接入 Claude Code：</Typography.Text>
        <Space.Compact style={{ width: "100%" }}>
          <Input readOnly value={d.claude_code_cmd} />
          <Button onClick={() => { copy(d.claude_code_cmd, "命令"); }}>复制</Button>
        </Space.Compact>
        <Typography.Text strong>Claude Desktop（mcp-remote）配置片段：</Typography.Text>
        <Input.TextArea readOnly autoSize value={d.desktop_json} />
        <Button size="small" onClick={() => { copy(d.desktop_json, "配置"); }}>复制配置</Button>
        <Typography.Text type="secondary">
          预期管理（FR-207）：Desktop/网页版仅支持会话内主动说「归档这段对话」；
          自动化归档仅 Claude Code（JSONL 被动导入 P1 提供）。token 重置后旧接入立即失效。
        </Typography.Text>
      </Space>
    </Card>
  );
}

// ── 用量统计卡（NFR-5）────────────────────────────────────────────────────────

function UsageCard() {
  const [days, setDays] = useState<number | null>(30);
  const q = useQuery({
    queryKey: ["usage", days],
    queryFn: () => api.usageStats(days),
    enabled: IN_TAURI,
  });
  const TASK_LABEL: Record<string, string> = {
    qa: "问答", summary: "摘要", tagging: "建议标签", embed: "向量化",
  };
  return (
    <Card
      title="用量统计（NFR-5）"
      extra={
        <Segmented
          options={[
            { label: "7 天", value: 7 },
            { label: "30 天", value: 30 },
            { label: "全部", value: 0 },
          ]}
          value={days ?? 0}
          onChange={(v) => setDays((v as number) === 0 ? null : (v as number))}
        />
      }
    >
      <Table<UsageView>
        rowKey={(r) => `${r.task}|${r.model}`}
        size="small"
        pagination={false}
        loading={q.isFetching}
        dataSource={q.data?.rows ?? []}
        locale={{ emptyText: "暂无调用记录" }}
        columns={[
          { title: "任务", dataIndex: "task", render: (v: string) => TASK_LABEL[v] ?? v },
          { title: "模型", dataIndex: "model" },
          { title: "调用数", dataIndex: "calls", align: "right" },
          { title: "输入 token", dataIndex: "prompt_tokens", align: "right" },
          { title: "输出 token", dataIndex: "completion_tokens", align: "right" },
          {
            title: "费用估算（元）", align: "right",
            render: (_: unknown, r: UsageView) => (r.cost_estimate === null ? "—" : r.cost_estimate.toFixed(2)),
          },
        ]}
      />
      <Space style={{ marginTop: 8 }} orientation="vertical" size={4}>
        <Typography.Text strong>
          合计 ≈ {(q.data?.total_cost ?? 0).toFixed(2)} 元
          {(q.data?.unpriced_rows ?? 0) > 0 && `（另有 ${q.data?.unpriced_rows} 行模型缺单价未计入）`}
        </Typography.Text>
        <Typography.Text type="secondary">
          口径：含任务重试的重复计费，为上界估算非账单；单价表在 settings.json 的
          price_table 可改（出厂值仅供参考）。
        </Typography.Text>
      </Space>
    </Card>
  );
}

// ── 数据目录与备份引导卡（FR-606）────────────────────────────────────────────

function DataDirCard() {
  const { message, modal } = AntApp.useApp();
  const [status, setStatus] = useState<AppStatus | null>(null);
  useEffect(() => {
    if (!IN_TAURI) return;
    invoke<AppStatus>("app_status").then(setStatus).catch(() => undefined);
  }, []);
  const migrate = useMutation({
    mutationFn: (dir: string) => api.migrateDataDir(dir),
    onSuccess: (n) => {
      modal.success({
        title: "迁移完成",
        content: `已复制 ${n} 个文件。重启后生效——旧目录保留为手动备份，可在确认无误后自行删除。`,
        okText: "立即重启",
        onOk: () => void api.restartApp(),
      });
    },
    onError: (e) => { void message.error(String(e)); },
  });
  return (
    <Card title="数据目录与备份（FR-606）">
      <Space orientation="vertical" size="middle" style={{ width: "100%" }}>
        <Typography.Text>
          当前目录：<Typography.Text code>{status?.data_dir ?? "…"}</Typography.Text>
        </Typography.Text>
        <Typography.Text type="secondary">
          备份 = 直接拷贝整个目录（knowledge.db + attachments 等全部内容）。API 密钥与
          MCP token 存系统凭据库不在目录内：同机恢复无需重填；拷到新机后需在设置页重填。
        </Typography.Text>
        <Space>
          <Button
            loading={migrate.isPending}
            onClick={() => {
              void (async () => {
                const dir = await openDialog({ directory: true, title: "选择新的数据目录（需为空）" });
                if (typeof dir !== "string") return;
                modal.confirm({
                  title: "迁移数据目录？",
                  content: `将把当前目录完整复制到 ${dir}（日志不随迁），随后切换指针并重启。要求任务中心无进行中任务；迁移期间 MCP 接入会临时停止（重启后恢复）。`,
                  onOk: () => migrate.mutate(dir),
                });
              })();
            }}
          >
            迁移到新目录…
          </Button>
        </Space>
      </Space>
    </Card>
  );
}

// ── 运行状态卡（M0 既有卡迁移封装）──────────────────────────────────────────

function RuntimeCard() {
  const { message } = AntApp.useApp();
  const [status, setStatus] = useState<AppStatus | null>(null);
  useEffect(() => {
    if (!IN_TAURI) return;
    invoke<AppStatus>("app_status")
      .then(setStatus)
      .catch((e: unknown) => { void message.error(String(e)); });
  }, [message]);
  return (
    <Card title="运行状态">
      {status ? (
        <Descriptions column={1}>
          <Descriptions.Item label="应用版本">{status.version}</Descriptions.Item>
          <Descriptions.Item label="数据目录">{status.data_dir}</Descriptions.Item>
          <Descriptions.Item label="Schema 版本">{status.schema_version}</Descriptions.Item>
        </Descriptions>
      ) : (
        <Typography.Text type="secondary">
          {IN_TAURI ? "加载中…" : "（浏览器预览模式）"}
        </Typography.Text>
      )}
      <Space style={{ marginTop: 12 }}>
        <Button
          type="primary"
          disabled={!IN_TAURI}
          onClick={() =>
            invoke<void>("open_data_dir").catch((e: unknown) => { void message.error(String(e)); })
          }
        >
          打开数据目录
        </Button>
      </Space>
    </Card>
  );
}

// ── Auto-dream 调度卡（SP-3）─────────────────────────────────────────────────

function AutoDreamCard() {
  const { message } = AntApp.useApp();
  const qc = useQueryClient();
  const ov = useQuery({
    queryKey: ["settings"],
    queryFn: api.getSettingsOverview,
    enabled: IN_TAURI,
  });

  if (!ov.data) return null;
  const overview = ov.data;

  const handleTagChange = async (checked: boolean) => {
    try {
      await api.setDreamSchedule(checked, overview.dream_auto_summary ?? null);
      void qc.invalidateQueries({ queryKey: ["settings"] });
      void message.success("调度设置已保存");
    } catch (e) {
      void message.error(String(e));
    }
  };

  const handleSummaryChange = async (v: "off" | Period) => {
    try {
      await api.setDreamSchedule(overview.dream_auto_tag, v === "off" ? null : v);
      void qc.invalidateQueries({ queryKey: ["settings"] });
      void message.success("调度设置已保存");
    } catch (e) {
      void message.error(String(e));
    }
  };

  return (
    <Card title="Auto-dream 调度（SP-3）">
      <Space orientation="vertical" size="middle" style={{ width: "100%" }}>
        <Space>
          <Switch
            checked={overview.dream_auto_tag}
            disabled={!IN_TAURI}
            onChange={(checked) => { void handleTagChange(checked); }}
          />
          <Typography.Text>自动打标（每日）</Typography.Text>
        </Space>
        <Space>
          <Typography.Text>自动回顾：</Typography.Text>
          <Select<"off" | Period>
            value={overview.dream_auto_summary ?? "off"}
            disabled={!IN_TAURI}
            style={{ width: 120 }}
            onChange={(v) => { void handleSummaryChange(v); }}
            options={[
              { value: "off", label: "关" },
              { value: "week", label: "每周" },
              { value: "month", label: "每月" },
            ]}
          />
        </Space>
        <Typography.Text type="secondary">关闭后无任何后台 LLM 调用</Typography.Text>
      </Space>
    </Card>
  );
}

// ── 页面骨架 ──────────────────────────────────────────────────────────────────

export default function SettingsPage() {
  return (
    <Space orientation="vertical" size="large" style={{ width: "100%", maxWidth: 980 }}>
      <Typography.Title level={4}>设置</Typography.Title>
      <ProviderCard />
      <TaskModelsCard />
      <VectorIndexCard />
      <PrivacyCard />
      <AutoDreamCard />
      <McpCard />
      <UsageCard />
      <DataDirCard />
      <RuntimeCard />
    </Space>
  );
}
