import { useEffect, useMemo, useRef } from "react";
import {
  App as AntApp, Badge, Button, Card, Col, DatePicker, Descriptions, Form, Input, Row, Select,
  Space, Tabs, Tag, Typography,
} from "antd";
import dayjs from "dayjs";
import Markdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate, useParams, useSearchParams } from "react-router-dom";
import { api } from "../api/commands";
import { STATUS_LABEL } from "../api/types";
import { moderationHint } from "../api/moderation";

/** 原文模式高亮：按 Unicode 码点切分（全局约定：偏移为标量值计数）。 */
function RawView({ text, hl }: { text: string; hl: [number, number] | null }) {
  const ref = useRef<HTMLElement | null>(null);
  const parts = useMemo(() => {
    if (!hl) return null;
    const cs = Array.from(text);
    // 截断到文本长度：重摄取后偏移可能漂移（陈旧搜索链接）——
    // 区间整体越界时放弃高亮而非滚动到错误位置
    const a = Math.min(hl[0], cs.length);
    const b = Math.min(hl[1], cs.length);
    if (b <= a) return null;
    return {
      before: cs.slice(0, a).join(""),
      mid: cs.slice(a, b).join(""),
      after: cs.slice(b).join(""),
    };
  }, [text, hl]);
  useEffect(() => {
    ref.current?.scrollIntoView({ block: "center" });
  }, [parts]);
  return (
    <pre style={{ whiteSpace: "pre-wrap", wordBreak: "break-word", fontFamily: "inherit" }}>
      {parts ? (
        <>
          {parts.before}
          <mark ref={ref as never} style={{ padding: 0 }}>{parts.mid}</mark>
          {parts.after}
        </>
      ) : (
        text
      )}
    </pre>
  );
}

export default function DocDetailPage() {
  const { id: idStr } = useParams();
  const id = Number(idStr);
  const [sp] = useSearchParams();
  const hl = useMemo<[number, number] | null>(() => {
    const v = sp.get("hl");
    if (!v) return null;
    const [a, b] = v.split(",").map(Number);
    return Number.isFinite(a) && Number.isFinite(b) && b > a ? [a, b] : null;
  }, [sp]);

  const { message, modal } = AntApp.useApp();
  const qc = useQueryClient();
  const nav = useNavigate();
  const q = useQuery({
    queryKey: ["document", id],
    queryFn: () => api.getDocument(id),
    enabled: Number.isFinite(id),
    refetchInterval: (qq) =>
      qq.state.data && ["queued", "processing"].includes(qq.state.data.status) ? 2000 : false,
  });
  const [form] = Form.useForm();

  const resolveSuggestion = useMutation({
    mutationFn: ({ tagId, accept }: { tagId: number; accept: boolean }) =>
      api.resolveTagSuggestion(id, tagId, accept),
    onSuccess: (hit, v) => {
      if (!hit) {
        message.warning("该建议已失效（可能已被处理）");
      } else {
        message.success(v.accept ? "已确认建议标签" : "已拒绝建议");
      }
      qc.invalidateQueries({ queryKey: ["document", id] });
      qc.invalidateQueries({ queryKey: ["tags"] });
    },
    onError: (e) => message.error(String(e)),
  });

  const saveMeta = useMutation({
    mutationFn: async () => {
      const v = await form.validateFields();
      await api.setDocumentMeta(
        id,
        v.title as string,
        v.content_date ? (v.content_date as dayjs.Dayjs).format("YYYY-MM-DD") : null,
        (v.note as string | undefined)?.trim() ? (v.note as string).trim() : null,
      );
      // 两步非原子：meta 成功而 tags 失败时区分提示（原子化合并命令列 M2 备选）
      try {
        await api.setUserTags(id, (v.tags as string[] | undefined) ?? []);
      } catch (e) {
        throw new Error(`标签保存失败（元数据已保存）: ${String(e)}`, { cause: e });
      }
    },
    onSuccess: () => {
      message.success("已保存（不会触发重新摄取）");
      qc.invalidateQueries({ queryKey: ["document", id] });
      qc.invalidateQueries({ queryKey: ["documents"] });
      qc.invalidateQueries({ queryKey: ["tags"] });
    },
    onError: (e) => message.error(String(e)),
  });

  const onDelete = () => {
    modal.confirm({
      title: "确认删除该文档？此操作不可撤销。",
      content: "同时删除其分块 / 向量 / 标签关联；会话还会删除全部消息。",
      okText: "删除",
      okButtonProps: { danger: true },
      cancelText: "取消",
      onOk: async () => {
        try {
          await api.deleteDocuments([id]);
          message.success("已删除");
          qc.invalidateQueries({ queryKey: ["documents"] });
          nav("/library");
        } catch (e) {
          message.error(`删除失败：${String(e)}`);
        }
      },
    });
  };

  if (q.isError) {
    return (
      <Space orientation="vertical" size="middle">
        <Typography.Text type="secondary">文档不存在或已被删除。</Typography.Text>
        <Button onClick={() => nav("/library")}>返回资料库</Button>
      </Space>
    );
  }
  if (!q.data) return <Typography.Text type="secondary">加载中…</Typography.Text>;
  const d = q.data;
  // 防御解析：stages 理论上恒为合法 JSON，但渲染期 throw 会炸掉整页
  let stages: Record<string, string> = {};
  try {
    stages = JSON.parse(d.stages || "{}") as Record<string, string>;
  } catch {
    // 保持空对象，阶段行显示 "—"
  }
  const st = STATUS_LABEL[d.status] ?? { text: d.status, color: "default" };
  const userTags = d.tags.filter((t) => t.origin === "user").map((t) => t.name);
  const suggested = d.tags.filter((t) => t.origin === "ai" && t.status === "suggested");
  const aiConfirmed = d.tags.filter((t) => t.origin === "ai" && t.status === "confirmed");
  const canRender = d.file_ext === "md";

  return (
    <Row gutter={16}>
      <Col span={16}>
        <Card
          title={<Space>{d.title}<Badge status={st.color as never} text={st.text} /></Space>}
          extra={
            <Space>
              {d.status === "failed" && (
                <Button
                  onClick={() =>
                    api
                      .retryIngest(id)
                      .then(() => {
                        message.info("已重新入队");
                        qc.invalidateQueries({ queryKey: ["document", id] });
                        qc.invalidateQueries({ queryKey: ["jobs"] });
                      })
                      .catch((e) => message.error(`重试失败：${String(e)}`))
                  }
                >
                  重试摄取
                </Button>
              )}
              <Button danger onClick={onDelete}>删除</Button>
            </Space>
          }
        >
          {d.text ? (
            <Tabs
              defaultActiveKey={hl || !canRender ? "raw" : "rendered"}
              items={[
                ...(canRender
                  ? [{
                      key: "rendered",
                      label: "渲染",
                      children: <Markdown remarkPlugins={[remarkGfm]}>{d.text}</Markdown>,
                    }]
                  : []),
                { key: "raw", label: "原文", children: <RawView text={d.text} hl={hl} /> },
              ]}
            />
          ) : (
            <Typography.Text type="secondary">
              正文尚未解析（{st.text}）。
              {Object.entries(stages)
                .filter(([, v]) => v.startsWith("failed"))
                .map(([k, v]) => ` ${k}: ${v}`)
                .join("")}
            </Typography.Text>
          )}
        </Card>
      </Col>
      <Col span={8}>
        <Space orientation="vertical" size="middle" style={{ width: "100%" }}>
          <Card title="元数据（FR-107：保存不重摄取）">
            <Form
              form={form}
              layout="vertical"
              initialValues={{
                title: d.title,
                content_date: d.content_date ? dayjs(d.content_date) : null,
                note: d.note ?? "",
                tags: userTags,
              }}
            >
              <Form.Item name="title" label="标题" rules={[{ required: true, message: "标题必填" }]}>
                <Input />
              </Form.Item>
              <Form.Item name="content_date" label="内容所指日期">
                <DatePicker style={{ width: "100%" }} />
              </Form.Item>
              <Form.Item name="tags" label="用户标签">
                <Select
                  mode="tags"
                  placeholder="输入后回车，逗号可分隔多个"
                  open={false}
                  tokenSeparators={[",", "，"]}
                />
              </Form.Item>
              <Form.Item name="note" label="备注">
                <Input.TextArea rows={3} />
              </Form.Item>
              <Button type="primary" loading={saveMeta.isPending} onClick={() => saveMeta.mutate()}>
                保存
              </Button>
            </Form>
          </Card>
          {d.summary && (
            <Card title="AI 摘要" size="small">
              <Typography.Paragraph style={{ margin: 0 }}>{d.summary}</Typography.Paragraph>
            </Card>
          )}
          {(suggested.length > 0 || aiConfirmed.length > 0) && (
            <Card title="AI 标签（FR-104 双轨）" size="small">
              {suggested.map((t) => (
                <Space key={t.tag_id} style={{ marginInlineEnd: 12, marginBottom: 8 }}>
                  <Tag color="processing">{t.name}</Tag>
                  <Button
                    size="small"
                    loading={resolveSuggestion.isPending}
                    onClick={() => resolveSuggestion.mutate({ tagId: t.tag_id, accept: true })}
                  >
                    确认
                  </Button>
                  <Button
                    size="small" danger
                    loading={resolveSuggestion.isPending}
                    onClick={() => resolveSuggestion.mutate({ tagId: t.tag_id, accept: false })}
                  >
                    拒绝
                  </Button>
                </Space>
              ))}
              {aiConfirmed.length > 0 && (
                <div style={{ marginTop: suggested.length > 0 ? 8 : 0 }}>
                  <Typography.Text type="secondary" style={{ marginInlineEnd: 8 }}>
                    已确认：
                  </Typography.Text>
                  {aiConfirmed.map((t) => <Tag key={t.tag_id} color="blue">{t.name}</Tag>)}
                </div>
              )}
            </Card>
          )}
          <Card title="摄取阶段">
            <Descriptions column={1} size="small">
              {["parse", "chunk", "fts", "embed", "tag", "summary"].map((s) => {
                const v = stages[s] ?? "—";
                const soft = ["embed", "tag", "summary"].includes(s);
                const retryable =
                  soft && (v === "offline" || v === "unconfigured" || v.startsWith("failed:"));
                return (
                  <Descriptions.Item key={s} label={s}>
                    <Space wrap>
                      {/* failed: 摘要可达 300 字符——必须可换行，否则撑爆 span=8 列 */}
                      <Typography.Text
                        type={v.startsWith("failed:") ? "danger" : undefined}
                        style={{ wordBreak: "break-word" }}
                      >
                        {v}
                      </Typography.Text>
                      {(() => {
                        const hint = v.startsWith("failed:") ? moderationHint(v) : null;
                        return hint ? (
                          <Typography.Text type="warning">{hint}</Typography.Text>
                        ) : null;
                      })()}
                      {retryable && (
                        <Button
                          size="small"
                          onClick={() =>
                            api
                              .retryIngest(id, s as "embed" | "tag" | "summary")
                              .then(() => {
                                message.info(`已从 ${s} 阶段重新入队`);
                                qc.invalidateQueries({ queryKey: ["document", id] });
                                qc.invalidateQueries({ queryKey: ["jobs"] });
                              })
                              .catch((e) => message.error(String(e)))
                          }
                        >
                          从此阶段重试
                        </Button>
                      )}
                    </Space>
                  </Descriptions.Item>
                );
              })}
            </Descriptions>
          </Card>
        </Space>
      </Col>
    </Row>
  );
}
