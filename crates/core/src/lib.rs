//! mem1 核心业务逻辑：存储、摄取、检索、任务队列。
//! 本 crate 禁止依赖 tauri / rmcp / axum（技术设计 §4.2 依赖方向红线）。

pub mod app;
pub mod archive;
pub mod db;
pub mod delete;
pub mod dream;
pub mod graph;
pub mod ingest;
pub mod jobs;
pub mod llm;
pub mod logging;
pub mod paths;
pub mod search;
pub mod secrets;
pub mod settings;
