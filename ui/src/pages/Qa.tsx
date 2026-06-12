import { useRef, useState, useEffect } from "react";
import type { ReactNode } from "react";
import { Alert, Button, Card, Empty, Input, Space, Tag, Typography } from "antd";
import { SendOutlined } from "@ant-design/icons";
import Markdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { useNavigate } from "react-router-dom";
import { useQaStore } from "../stores/qa";
import type { QaMsg } from "../stores/qa";
import type { QaSource } from "../api/types";
import { SOURCE_LABEL } from "../api/types";
import { moderationHint } from "../api/moderation";

/** 段落内 [S#] 引用渲染：拆出可点击编号 Tag；同时报告该段是否含引用。 */
function renderCitations(
  children: ReactNode,
  sources: QaSource[],
  onJump: (s: QaSource) => void,
): { nodes: ReactNode[]; hasCitation: boolean } {
  let hasCitation = false;
  const walk = (node: ReactNode, key: string): ReactNode => {
    if (typeof node === "string") {
      const parts: ReactNode[] = [];
      let last = 0;
      const re = /\[S(\d+)\]/g;
      let m: RegExpExecArray | null;
      while ((m = re.exec(node)) !== null) {
        hasCitation = true;
        if (m.index > last) parts.push(node.slice(last, m.index));
        const sNo = Number(m[1]);
        const src = sources.find((s) => s.s_no === sNo);
        parts.push(
          src ? (
            <Tag
              key={`${key}-${m.index}`}
              color="blue"
              style={{ cursor: "pointer", marginInlineEnd: 2 }}
              onClick={() => onJump(src)}
            >
              S{sNo}
            </Tag>
          ) : (
            m[0] // 模型幻觉编号：原样保留文本（P1 校验器处理）
          ),
        );
        last = m.index + m[0].length;
      }
      if (last < node.length) parts.push(node.slice(last));
      return parts.length > 0 ? parts : node;
    }
    if (Array.isArray(node)) return node.map((c, i) => walk(c, `${key}-${i}`));
    return node;
  };
  const nodes = (Array.isArray(children) ? children : [children]).map((c, i) =>
    walk(c, `c${i}`),
  );
  return { nodes, hasCitation };
}

function extractText(node: ReactNode): string {
  if (typeof node === "string") return node;
  if (Array.isArray(node)) return node.map(extractText).join("");
  if (node && typeof node === "object" && "props" in node) {
    return extractText((node as { props: { children?: ReactNode } }).props.children ?? "");
  }
  return "";
}

/** 回答正文：markdown 渲染 + [S#] chips + 「模型推断」段落兜底（A3：宁可误标不可漏标）。 */
function AnswerBody({ m, onJump }: { m: QaMsg; onJump: (s: QaSource) => void }) {
  return (
    <Markdown
      remarkPlugins={[remarkGfm]}
      components={{
        p: ({ children }) => {
          const { nodes } = renderCitations(children, m.sources, onJump);
          // 成段且无任何 [S#]、又不是「（推断）」自标的——加灰色推断标识。
          // 判定基于递归全文（extractText）而非 walk 的 hasCitation：粗体/斜体
          // 包裹的 [S1] 不会变 chip（取舍②），但绝不能因此误标「模型推断」
          //（评审 I-1：误标会反转 FR-304 信任信号）
          const plain = extractText(children);
          const inferred =
            !/\[S\d+\]/.test(plain) &&
            plain.trim().length > 0 &&
            !plain.trimStart().startsWith("（推断）");
          return (
            <Typography.Paragraph>
              {nodes}
              {inferred && !m.pending && (
                <Tag style={{ marginInlineStart: 8 }} color="default">
                  模型推断
                </Tag>
              )}
            </Typography.Paragraph>
          );
        },
      }}
    >
      {m.text}
    </Markdown>
  );
}

function SourceCards({ sources, onJump }: { sources: QaSource[]; onJump: (s: QaSource) => void }) {
  if (sources.length === 0) return null;
  return (
    <Space wrap size={[8, 8]} style={{ marginTop: 8 }}>
      {sources.map((s) => (
        <Card
          key={s.s_no}
          size="small"
          hoverable
          style={{ width: 260 }}
          onClick={() => onJump(s)}
          title={
            <Space size={4}>
              <Tag color="blue">S{s.s_no}</Tag>
              <Typography.Text ellipsis style={{ maxWidth: 150 }}>{s.title}</Typography.Text>
            </Space>
          }
        >
          <Typography.Paragraph type="secondary" ellipsis={{ rows: 2 }} style={{ margin: 0, fontSize: 12 }}>
            {s.excerpt}
          </Typography.Paragraph>
          <Typography.Text type="secondary" style={{ fontSize: 12 }}>
            {SOURCE_LABEL[s.source] ?? s.source} · {new Date(s.uploaded_at).toISOString().slice(0, 10)}
          </Typography.Text>
        </Card>
      ))}
    </Space>
  );
}

export default function QaPage() {
  const nav = useNavigate();
  const { messages, asking, ask, stop } = useQaStore();
  const [draft, setDraft] = useState("");
  const bottomRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    bottomRef.current?.scrollIntoView({ behavior: "smooth" });
  }, [messages]);
  const jump = (s: QaSource) => nav(`/doc/${s.doc_id}?hl=${s.char_start},${s.char_end}`);

  return (
    <Space orientation="vertical" size="middle" style={{ width: "100%", maxWidth: 860 }}>
      <Typography.Title level={4} style={{ margin: 0 }}>问答</Typography.Title>
      {messages.length === 0 && (
        <Empty description="基于你的知识库提问——回答的每个论断都会标注可点击的出处。" />
      )}
      {messages.map((m, i) =>
        m.role === "user" ? (
          <Card key={i} size="small" style={{ background: "#f0f5ff", marginInlineStart: 80 }}>
            <Typography.Text>{m.text}</Typography.Text>
          </Card>
        ) : (
          <Card key={i} size="small" style={{ marginInlineEnd: 40 }}>
            {m.degraded && (
              <Alert
                type="warning" showIcon style={{ marginBottom: 8 }}
                message="语义检索暂不可用（离线/未配置），本次出处来自关键词检索。"
              />
            )}
            {m.text ? (
              <AnswerBody m={m} onJump={jump} />
            ) : m.pending ? (
              <Typography.Text type="secondary">检索资料中…</Typography.Text>
            ) : null}
            {m.error && (
              <Alert type="error" showIcon style={{ marginTop: 8 }}
                message={`回答中断：${m.error}`}
                description={moderationHint(m.error)} />
            )}
            <SourceCards sources={m.sources} onJump={jump} />
          </Card>
        ),
      )}
      <div ref={bottomRef} />
      <Space.Compact style={{ width: "100%" }}>
        <Input.TextArea
          autoSize={{ minRows: 1, maxRows: 4 }}
          placeholder="向你的知识库提问（Enter 发送，Shift+Enter 换行）"
          value={draft}
          disabled={asking}
          onChange={(e) => setDraft(e.target.value)}
          onPressEnter={(e) => {
            if (e.shiftKey) return;
            e.preventDefault();
            const q = draft.trim();
            if (q) {
              setDraft("");
              void ask(q);
            }
          }}
        />
        <Button
          type="primary" icon={<SendOutlined />} loading={asking}
          onClick={() => {
            const q = draft.trim();
            if (q) {
              setDraft("");
              void ask(q);
            }
          }}
        >
          提问
        </Button>
        {asking && (
          <Button danger onClick={() => void stop()}>
            停止
          </Button>
        )}
      </Space.Compact>
    </Space>
  );
}
