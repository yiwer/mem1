import { Channel, invoke } from "@tauri-apps/api/core";
import type {
  ConnectivityReport, ContradictionEstimate, ContradictionPair, DateDim, DeleteOutcome, DedupPair, DocDetail, DocFilters, DocPage, DocSuggestion,
  DocEntitySuggestion, DreamEstimate, DreamRunRow, EntityEstimate, GraphData,
  IngestJobRow, McpOverview, ModelBinding, OfflineToggleResult, Period, PrivacyRow, QaEvent,
  ReembedEstimate, RelationSuggestion, RollbackOutcome, SearchFilters, SearchMode, SearchOutput, SettingsOverview,
  SummaryEstimate, SummaryRow, TagCount, TaskModels, UploadOutcome, UsageSummary,
} from "./types";

export const api = {
  uploadFiles: (paths: string[]) => invoke<UploadOutcome[]>("upload_files", { paths }),
  listDocuments: (dim: DateDim, filters: DocFilters, page: number, pageSize: number) =>
    invoke<DocPage>("list_documents", { dim, filters, page, pageSize }),
  getDocument: (id: number) => invoke<DocDetail>("get_document", { id }),
  setDocumentMeta: (id: number, title: string, contentDate: string | null, note: string | null) =>
    invoke<void>("set_document_meta", { id, title, contentDate, note }),
  deleteDocuments: (ids: number[]) =>
    invoke<DeleteOutcome>("delete_documents", { ids }),
  deleteDocumentsByFilter: (dim: DateDim, filters: DocFilters) =>
    invoke<DeleteOutcome>("delete_documents_by_filter", { dim, filters }),
  setUserTags: (id: number, tagNames: string[]) => invoke<void>("set_user_tags", { id, tagNames }),
  listAllTags: () => invoke<TagCount[]>("list_all_tags"),
  listIngestJobs: (limit: number) => invoke<IngestJobRow[]>("list_ingest_jobs", { limit }),
  retryIngest: (docId: number, fromStage?: "embed" | "tag" | "summary") =>
    invoke<void>("retry_ingest", { docId, fromStage: fromStage ?? null }),
  resolveTagSuggestion: (docId: number, tagId: number, accept: boolean) =>
    invoke<boolean>("resolve_tag_suggestion", { docId, tagId, accept }),
  qaAsk: (question: string, onEvent: Channel<QaEvent>) =>
    invoke<void>("qa_ask", { question, filters: {}, onEvent }),

  // ── M2 commands ─────────────────────────────────────────────────────────────
  getSettingsOverview: () => invoke<SettingsOverview>("get_settings_overview"),
  saveProvider: (p: { name: string; baseUrl: string; model: string; noEmbedding: boolean; apiKey: string | null }) =>
    invoke<void>("save_provider", p),
  deleteProvider: (name: string) => invoke<void>("delete_provider", { name }),
  applyPreset: (preset: "dashscope" | "deepseek") => invoke<void>("apply_preset", { preset }),
  testProvider: (name: string) => invoke<ConnectivityReport>("test_provider_connectivity", { name }),
  setTaskModels: (taskModels: TaskModels) => invoke<void>("set_task_models", { taskModels }),
  setEmbeddingDim: (dim: number) => invoke<void>("set_embedding_dim", { dim }),
  setOffline: (offline: boolean) => invoke<OfflineToggleResult>("set_offline", { offline }),
  estimateReembed: () => invoke<ReembedEstimate>("estimate_reembed"),
  startReembed: () => invoke<{ job_id: number | null }>("start_reembed"),
  privacyManifest: () => invoke<PrivacyRow[]>("privacy_manifest"),
  searchDocs: (query: string, mode: SearchMode, filters: SearchFilters) =>
    invoke<SearchOutput>("search_docs", { query, mode, filters }),

  // ── M5 commands ─────────────────────────────────────────────────────────────
  usageStats: (days: number | null) => invoke<UsageSummary>("usage_stats", { days }),
  qaAbort: () => invoke<void>("qa_abort"),
  migrateDataDir: (newRoot: string) => invoke<number>("migrate_data_dir", { newRoot }),
  restartApp: () => invoke<void>("restart_app"),

  // ── M4 commands ─────────────────────────────────────────────────────────────
  mcpOverview: () => invoke<McpOverview>("mcp_overview"),
  resetMcpToken: () => invoke<string>("reset_mcp_token"),
  setMcpConfig: (enabled: boolean, port: number) =>
    invoke<void>("set_mcp_config", { enabled, port }),

  // ── 知识图谱 commands ────────────────────────────────────────────────────
  graphBuild: () => invoke<number | null>("graph_build"),
  graphData: (dim: DateDim, filters: DocFilters) =>
    invoke<GraphData>("graph_data", { dim, filters }),

  // ── Auto-dream commands ──────────────────────────────────────────────────
  dreamEstimate: () => invoke<DreamEstimate>("dream_estimate"),
  dreamRun: () => invoke<number | null>("dream_run"),
  dreamRunsList: (limit: number) => invoke<DreamRunRow[]>("dream_runs_list", { limit }),
  dreamRunDetail: (runId: number) => invoke<DocSuggestion[]>("dream_run_detail", { runId }),
  summaryEstimate: (period: Period) => invoke<SummaryEstimate>("summary_estimate", { period }),
  summaryRun: (period: Period, label: string) => invoke<number | null>("summary_run", { period, label }),
  summaryList: (limit: number) => invoke<SummaryRow[]>("summary_list", { limit }),

  // ── Auto-dream SP-3 commands ─────────────────────────────────────────────
  setDreamSchedule: (autoTag: boolean, autoSummary: Period | null) =>
    invoke<void>("set_dream_schedule", { autoTag, autoSummary }),
  dreamCancel: () => invoke<void>("dream_cancel"),
  dreamRollback: (runId: number) => invoke<RollbackOutcome>("dream_rollback", { runId }),

  // ── Auto-dream SP-4a dedup commands ─────────────────────────────────────
  dedupRun: () => invoke<number | null>("dedup_run"),
  dedupList: (limit: number) => invoke<DedupPair[]>("dedup_list", { limit }),
  dedupDismiss: (id: number) => invoke<boolean>("dedup_dismiss", { id }),

  // ── Auto-dream SP-4c contradiction commands ──────────────────────────────
  contradictionEstimate: () => invoke<ContradictionEstimate>("contradiction_estimate"),
  contradictionRun: () => invoke<number | null>("contradiction_run"),
  contradictionList: (limit: number) => invoke<ContradictionPair[]>("contradiction_list", { limit }),
  contradictionDismiss: (id: number) => invoke<boolean>("contradiction_dismiss", { id }),

  // ── Auto-dream SP-4b entity commands ─────────────────────────────────────
  entityEstimate: () => invoke<EntityEstimate>("entity_estimate"),
  entityRun: () => invoke<number | null>("entity_run"),
  entityList: (limit: number) => invoke<DocEntitySuggestion[]>("entity_list", { limit }),
  relationList: (limit: number) => invoke<RelationSuggestion[]>("relation_list", { limit }),
  entityResolve: (docId: number, entityId: number, accept: boolean) =>
    invoke<boolean>("entity_resolve", { docId, entityId, accept }),
  relationResolve: (relId: number, accept: boolean) =>
    invoke<boolean>("relation_resolve", { relId, accept }),
};

// Re-export types used in pages to avoid direct imports from "./types" in some files
export type { ModelBinding, TaskModels };
