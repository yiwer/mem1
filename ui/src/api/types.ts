export type DateDim = "uploaded" | "file_created" | "content_date";

export interface DocFilters {
  sources?: string[];
  tag_id?: number | null;
  date_from_ms?: number | null;
  date_to_ms?: number | null;
  date_from_iso?: string | null;
  date_to_iso?: string | null;
}

export interface DocListItem {
  id: number;
  title: string;
  source: string;
  status: string;
  file_ext: string | null;
  uploaded_at: number;
  file_created_at: number | null;
  content_date: string | null;
  tags: string[];
}

export interface DocPage { items: DocListItem[]; total: number }

export interface DeleteFailure { doc_id: number; error: string }
export interface DeleteOutcome { deleted: number; failed: DeleteFailure[] }

export interface DocTag { tag_id: number; name: string; origin: "user" | "ai"; status: string }

export interface DocDetail {
  id: number;
  source: string;
  title: string;
  file_name: string | null;
  file_ext: string | null;
  text: string | null;
  summary: string | null;
  note: string | null;
  uploaded_at: number;
  file_created_at: number | null;
  content_date: string | null;
  status: string;
  stages: string;
  // Rust 侧 serde(flatten) 同样带出以下内部字段——补全类型防 any 化；
  // 属内部实现细节，UI 不要展示（评审备注）
  content_hash: string | null;
  attachment_path: string | null;
  tags: DocTag[];
}

export type UploadResult =
  | { kind: "queued"; doc_id: number }
  | { kind: "duplicate"; existing_doc_id: number }
  | { kind: "error"; message: string };

export interface UploadOutcome { file: string; result: UploadResult }

export interface TagCount { id: number; name: string; count: number }

export interface Snippet { text: string; highlights: [number, number][] }

export interface DocGroup {
  doc_id: number;
  title: string;
  source: string;
  uploaded_at: number;
  best: { chunk_id: number; score: number; char_start: number; char_end: number; snippet: Snippet };
  total_hits: number;
  fallback_or: boolean;
}

export interface SearchFilters extends DocFilters { date_dim?: DateDim }

export interface IngestJobRow {
  job_id: number;
  doc_id: number | null;
  doc_title: string | null;
  status: string;
  attempts: number;
  error: string | null;
  updated_at: number;
}

export const SOURCE_LABEL: Record<string, string> = {
  upload: "上传",
  claude_desktop: "Claude Desktop",
  claude_code: "Claude Code",
  note: "笔记",
  agent_chat: "Agent 对话",
};

export const STATUS_LABEL: Record<string, { text: string; color: string }> = {
  queued: { text: "排队中", color: "default" },
  processing: { text: "处理中", color: "processing" },
  ready: { text: "就绪", color: "success" },
  partial: { text: "部分成功", color: "warning" },
  failed: { text: "失败", color: "error" },
};

// ── M2 types ─────────────────────────────────────────────────────────────────

export interface ProviderView {
  name: string; base_url: string; model: string; no_embedding: boolean; has_key: boolean;
}
export interface ModelBinding { provider: string; model: string }
export interface TaskModels {
  qa: ModelBinding | null; summary: ModelBinding | null;
  tagging: ModelBinding | null; embed: ModelBinding | null;
}
export interface SettingsOverview {
  offline: boolean; embedding_dim: number; task_models: TaskModels; providers: ProviderView[];
  dream_auto_tag: boolean; dream_auto_summary: Period | null;
}
export interface ConnectivityReport {
  chat_ok: boolean; chat_error: string | null;
  embed_ok: boolean | null; embed_dim: number | null; embed_error: string | null;
}
export interface OfflineToggleResult { offline: boolean; resumed_jobs: number; reenqueued_docs: number }
export interface ReembedEstimate { chunks: number; est_tokens: number }
export interface PrivacyRow {
  task: string; provider: string | null; base_url: string | null; payload_desc: string;
}
export type SearchMode = "keyword" | "semantic" | "hybrid";
export interface SearchOutput { groups: DocGroup[]; degraded_to_keyword: boolean }

// ── M5 types ─────────────────────────────────────────────────────────────────

export interface UsageView {
  task: string; model: string; calls: number;
  prompt_tokens: number; completion_tokens: number; cost_estimate: number | null;
}
export interface UsageSummary { rows: UsageView[]; total_cost: number; unpriced_rows: number }

// ── M4 types ─────────────────────────────────────────────────────────────────

export interface McpOverview {
  enabled: boolean; configured_port: number; running: boolean;
  actual_port: number | null; error: string | null; token: string;
  claude_code_cmd: string; desktop_json: string;
}

// ── M3 types ─────────────────────────────────────────────────────────────────

export interface QaSource {
  s_no: number; doc_id: number; chunk_id: number;
  title: string; source: string; uploaded_at: number;
  char_start: number; char_end: number; excerpt: string;
}
export type QaEvent =
  | { kind: "sources"; sources: QaSource[] }
  | { kind: "delta"; text: string }
  | { kind: "done"; degraded_to_keyword: boolean; model: string }
  | { kind: "error"; message: string };

// ── 知识图谱 ───────────────────────────────────────────────────────────────
export interface GraphNode {
  id: number; title: string; source: string; tags: string[];
  uploaded_at: number; content_date: string | null; degree: number;
}
export interface GraphEdge { src: number; dst: number; relation: "similar" | "same_topic"; weight: number }
export interface GraphData {
  nodes: GraphNode[]; edges: GraphEdge[];
  built_at: number | null;
  stats: { documents: number; similar: number; same_topic: number } | null;
}

// ── Auto-dream ────────────────────────────────────────────────────────────
export interface DreamEstimate { docs: number; est_tokens: number; est_cost: number | null }
export interface DreamRunRow {
  id: number; started_at: number; finished_at: number | null;
  status: string; stats: string | null; cost: number | null;
}
export interface DocSuggestion { doc_id: number; title: string; tags: string[] }

// ── Auto-dream SP-2 周期摘要 ────────────────────────────────────────────────
export type Period = "week" | "month";
export interface SummaryEstimate { period: Period; docs: number; est_tokens: number; est_cost: number | null }
export interface SummaryRow {
  run_id: number; doc_id: number; title: string; created_at: number; status: string; cost: number | null;
}

export interface RollbackOutcome { removed_tags: number; removed_doc: boolean; removed_dedup: number; removed_entities: number; removed_relations: number; removed_contradictions: number }

export interface DedupPair { id: number; doc_a: number; title_a: string; doc_b: number; title_b: string; similarity: number }

export interface EntityEstimate { docs: number; est_tokens: number; est_cost: number | null }
export interface EntitySug { entity_id: number; name: string; entity_type: string | null }
export interface DocEntitySuggestion { doc_id: number; title: string; entities: EntitySug[] }
export interface RelationSuggestion { id: number; src_name: string; dst_name: string; relation: string }

export interface ContradictionEstimate { pairs: number; est_tokens: number; est_cost: number | null }
export interface ContradictionPair { id: number; doc_a: number; title_a: string; doc_b: number; title_b: string; confidence: number | null; summary: string | null }
