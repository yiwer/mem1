import { invoke } from "@tauri-apps/api/core";
import type {
  DateDim, DocDetail, DocFilters, DocGroup, DocPage, IngestJobRow,
  SearchFilters, TagCount, UploadOutcome,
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
  searchFts: (query: string, filters: SearchFilters) =>
    invoke<DocGroup[]>("search_fts", { query, filters }),
  listIngestJobs: (limit: number) => invoke<IngestJobRow[]>("list_ingest_jobs", { limit }),
  retryIngest: (docId: number) => invoke<void>("retry_ingest", { docId }),
};
