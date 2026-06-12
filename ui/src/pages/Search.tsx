import { useState } from "react";
import type { ReactNode } from "react";
import { Alert, Card, Empty, Input, Segmented, Select, Space, Tag, Typography } from "antd";
import { useQuery } from "@tanstack/react-query";
import { useNavigate } from "react-router-dom";
import { isTauri } from "@tauri-apps/api/core";
import { api } from "../api/commands";
import type { SearchMode, Snippet } from "../api/types";
import { SOURCE_LABEL } from "../api/types";

const IN_TAURI = isTauri();

/** snippet 高亮渲染：区间为码点计数（全局约定）。 */
function Highlighted({ s }: { s: Snippet }) {
  const cs = Array.from(s.text);
  const out: ReactNode[] = [];
  let cur = 0;
  s.highlights.forEach(([a, b], i) => {
    // 后端区间排序去重但可能重叠（子词 token 命中同段）——钳到 cur 防字符重复渲染
    const start = Math.max(a, cur);
    if (start >= b) return; // 区间被完全覆盖，跳过
    if (start > cur) out.push(cs.slice(cur, start).join(""));
    out.push(
      <mark key={i} style={{ padding: 0 }}>
        {cs.slice(start, b).join("")}
      </mark>,
    );
    cur = b;
  });
  if (cur < cs.length) out.push(cs.slice(cur).join(""));
  return <Typography.Paragraph style={{ margin: 0 }}>{out}</Typography.Paragraph>;
}

export default function SearchPage() {
  const nav = useNavigate();
  const [query, setQuery] = useState("");
  const [submitted, setSubmitted] = useState("");
  const [sources, setSources] = useState<string[]>([]);
  const [mode, setMode] = useState<SearchMode>("hybrid");

  const q = useQuery({
    queryKey: ["search", mode, submitted, sources],
    queryFn: () => api.searchDocs(submitted, mode, { sources, date_dim: "uploaded" }),
    enabled: IN_TAURI && submitted.trim().length > 0,
  });

  return (
    <Space orientation="vertical" size="middle" style={{ width: "100%", maxWidth: 860 }}>
      <Typography.Title level={4} style={{ margin: 0 }}>
        搜索
      </Typography.Title>
      <Segmented
        options={[
          { label: "混合", value: "hybrid" },
          { label: "关键词", value: "keyword" },
          { label: "语义", value: "semantic" },
        ]}
        value={mode}
        onChange={(v) => setMode(v as SearchMode)}
      />
      <Space.Compact style={{ width: "100%" }}>
        <Select
          mode="multiple"
          allowClear
          placeholder="全部来源"
          style={{ minWidth: 150 }}
          options={Object.entries(SOURCE_LABEL).map(([v, l]) => ({ value: v, label: l }))}
          value={sources}
          onChange={setSources}
        />
        <Input.Search
          placeholder="关键词/语义检索（中文按词匹配，混合模式兼顾语义近义）"
          enterButton="搜索"
          size="large"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          onSearch={(v) => setSubmitted(v)}
          loading={q.isFetching}
        />
      </Space.Compact>
      {q.isError && (
        <Alert type="error" message={`搜索出错：${String(q.error)}`} showIcon />
      )}
      {q.data?.degraded_to_keyword && (
        <Alert
          type="warning"
          showIcon
          message="语义检索暂不可用（离线/未配置），已降级为关键词检索。"
        />
      )}
      {q.data?.groups?.[0]?.fallback_or && (
        <Typography.Text type="warning">精确匹配无结果，已放宽为任一词命中。</Typography.Text>
      )}
      {q.data?.groups?.length === 0 && <Empty description="无命中" />}
      {(q.data?.groups ?? []).map((g) => (
        <Card
          key={g.doc_id}
          size="small"
          hoverable
          onClick={() => nav(`/doc/${g.doc_id}?hl=${g.best.char_start},${g.best.char_end}`)}
          title={
            <Space>
              {g.title}
              <Tag>{SOURCE_LABEL[g.source] ?? g.source}</Tag>
              {g.total_hits > 1 && (
                <Typography.Text type="secondary">{g.total_hits} 处命中</Typography.Text>
              )}
            </Space>
          }
        >
          {/* score 语义注释：keyword=bm25（越小越相关），semantic/hybrid=RRF（越大越相关），不展示原始分 */}
          <Highlighted s={g.best.snippet} />
        </Card>
      ))}
    </Space>
  );
}
