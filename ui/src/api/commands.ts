import { invoke } from "@tauri-apps/api/core";
import type {
  ConnectivityReport, DateDim, DocDetail, DocFilters, DocGroup, DocPage, IngestJobRow,
  ModelBinding, OfflineToggleResult, PrivacyRow, ReembedEstimate, SearchFilters,
  SearchMode, SearchOutput, SettingsOverview, TagCount, TaskModels, UploadOutcome,
} from "./types";

export const api = {
  uploadFiles: (paths: string[]) => invoke<UploadOutcome[]>("upload_files", { paths }),
  listDocuments: (dim: DateDim, filters: DocFilters, page: number, pageSize: number) =>
    invoke<DocPage>("list_documents", { dim, filters, page, pageSize }),
  getDocument: (id: number) => invoke<DocDetail>("get_document", { id }),
  setDocumentMeta: (id: number, title: string, contentDate: string | null, note: string | null) =>
    invoke<void>("set_document_meta", { id, title, contentDate, note }),
  setUserTags: (id: number, tagNames: string[]) => invoke<void>("set_user_tags", { id, tagNames }),
  listAllTags: () => invoke<TagCount[]>("list_all_tags"),
  // NOTE: searchFts wraps the M1 search_fts command. That Rust command was removed in M2-9.
  // Calling this at runtime will error, but it keeps the M1 Search.tsx compiling until M2-11
  // replaces it with searchDocs. Do NOT delete this wrapper before M2-11.
  searchFts: (query: string, filters: SearchFilters) =>
    invoke<DocGroup[]>("search_fts", { query, filters }),
  listIngestJobs: (limit: number) => invoke<IngestJobRow[]>("list_ingest_jobs", { limit }),
  retryIngest: (docId: number) => invoke<void>("retry_ingest", { docId }),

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
};

// Re-export types used in pages to avoid direct imports from "./types" in some files
export type { ModelBinding, TaskModels };
