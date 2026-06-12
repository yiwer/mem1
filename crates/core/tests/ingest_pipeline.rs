use mem1_core::app::{AppCore, InitOptions};
use mem1_core::db::{documents, Db};
use mem1_core::ingest::pipeline::{self, UploadResult};
use mem1_core::secrets::MemorySecretStore;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 有 worker 的完整 AppCore（在线 + 无 embed 绑定）
struct Env {
    _dir: tempfile::TempDir,
    core: Arc<AppCore>,
}

/// 无 worker 的裸环境（job 上传后必然停在 queued，便于竞态断言不 flake）
struct BareEnv {
    _dir: tempfile::TempDir,
    core: Arc<AppCore>,
}

fn start_env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let (core, _none) = AppCore::init(
        dir.path().join("data"),
        InitOptions { enable_logging: false, secrets: Some(secrets) },
    )
    .unwrap();
    {
        let mut jobs = core.jobs.lock().unwrap();
        jobs.backoff = |_| 0;
        // 在线 + 无 embed 绑定（unconfigured→ready 口径，M1 断言不变）
        jobs.register("ingest", pipeline::ingest_handler(core.clone()));
    }
    core.start_workers(2);
    Env { _dir: dir, core }
}

fn bare_env() -> BareEnv {
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let (core, _none) = AppCore::init(
        dir.path().join("data"),
        InitOptions { enable_logging: false, secrets: Some(secrets) },
    )
    .unwrap();
    // 注册 handler 但不启动 worker——job 停在 queued
    {
        let mut jobs = core.jobs.lock().unwrap();
        jobs.register("ingest", pipeline::ingest_handler(core.clone()));
    }
    BareEnv { _dir: dir, core }
}

fn wait_status(db: &Db, id: i64, expect: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let s = documents::get(db, id).unwrap().status;
        if s == expect {
            return;
        }
        assert!(Instant::now() < deadline, "等待 {expect} 超时，当前 {s}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// 等待 jobs 表中与该 doc 相关的 job 进入终态（succeeded 或 failed）。
/// 防止 corrupt_pdf 测试在第一次失败窗口就返回，随后重试把状态拉回 processing。
fn wait_job_terminal(db: &Db, doc_id: i64) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let status: Option<String> = db
            .read(|c| {
                use rusqlite::OptionalExtension;
                Ok(c.query_row(
                    "SELECT status FROM jobs WHERE kind='ingest'
                     AND json_extract(payload,'$.doc_id')=?1
                     ORDER BY id DESC LIMIT 1",
                    [doc_id],
                    |r| r.get(0),
                )
                .optional()?)
            })
            .unwrap();
        if matches!(status.as_deref(), Some("succeeded") | Some("failed")) {
            return;
        }
        assert!(Instant::now() < deadline, "等待 job 终态超时，当前 {:?}", status);
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn write_md(dir: &std::path::Path, name: &str, content: &str) -> std::path::PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, content).unwrap();
    p
}

#[test]
fn upload_md_goes_through_pipeline_to_ready_and_searchable() {
    let env = start_env();
    let src = write_md(
        env._dir.path(),
        "笔记.md",
        "# 向量检索笔记\n\n混合检索结合关键词与语义相似度。\n\n第二段说明分块策略。",
    );
    let outcomes = pipeline::upload_files(&env.core.db, &env.core.data, &[src]);
    assert_eq!(outcomes.len(), 1);
    let UploadResult::Queued { doc_id } = outcomes[0].result else {
        panic!("应入队: {:?}", outcomes[0].result)
    };

    wait_status(&env.core.db, doc_id, "ready");
    let doc = documents::get(&env.core.db, doc_id).unwrap();
    assert_eq!(doc.title, "向量检索笔记", "md 标题应回填");
    assert!(doc.text.unwrap().contains("混合检索"));
    let stages: serde_json::Value = serde_json::from_str(&doc.stages).unwrap();
    assert_eq!(stages["parse"], "ok");
    assert_eq!(stages["chunk"], "ok");
    assert_eq!(stages["fts"], "ok");
    // 未配置 embed 绑定 → unconfigured 标记，但 status 仍 ready（口径：全局约定）
    assert_eq!(stages["embed"], "unconfigured");
    assert_eq!(stages["tag"], "unconfigured");
    assert_eq!(stages["summary"], "unconfigured");

    // chunks 落库且 FTS 可命中（jieba 词级）
    let hit: i64 = env
        .core
        .db
        .read(|c| {
            Ok(c.query_row(
                "SELECT count(*) FROM chunks_fts WHERE chunks_fts MATCH '检索'",
                [],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert!(hit >= 1, "中文词应可命中");
    drop(env);
}

#[test]
fn duplicate_upload_is_skipped_with_existing_id() {
    let env = start_env();
    let src = write_md(env._dir.path(), "a.md", "内容相同");
    let first = pipeline::upload_files(&env.core.db, &env.core.data, std::slice::from_ref(&src));
    let UploadResult::Queued { doc_id } = first[0].result else { panic!() };

    let src2 = write_md(env._dir.path(), "改名同内容.md", "内容相同");
    let second = pipeline::upload_files(&env.core.db, &env.core.data, &[src2]);
    match second[0].result {
        UploadResult::Duplicate { existing_doc_id } => assert_eq!(existing_doc_id, doc_id),
        ref other => panic!("应判重: {other:?}"),
    }
    drop(env);
}

#[test]
fn unsupported_extension_is_rejected_upfront() {
    let env = start_env();
    let p = env._dir.path().join("x.exe");
    std::fs::write(&p, "bin").unwrap();
    let out = pipeline::upload_files(&env.core.db, &env.core.data, &[p]);
    assert!(matches!(out[0].result, UploadResult::Error { .. }));
    drop(env);
}

#[test]
fn corrupt_pdf_ends_failed_with_stage_error() {
    let env = start_env();
    let p = env._dir.path().join("bad.pdf");
    std::fs::write(&p, "%PDF-1.4 garbage").unwrap();
    let out = pipeline::upload_files(&env.core.db, &env.core.data, &[p]);
    let UploadResult::Queued { doc_id } = out[0].result else { panic!() };

    // 先等 doc status=failed（可能是任何一次重试失败后）
    wait_status(&env.core.db, doc_id, "failed");
    // 再等 job 进入终态（succeeded/failed），确保所有重试已耗尽，
    // 避免在中间窗口看到 failed 就读 stages 而下一次重试把状态拉回 processing
    wait_job_terminal(&env.core.db, doc_id);
    // 最终 doc 状态必须是 failed（job 耗尽后文档停在 failed）
    wait_status(&env.core.db, doc_id, "failed");

    let doc = documents::get(&env.core.db, doc_id).unwrap();
    let stages: serde_json::Value = serde_json::from_str(&doc.stages).unwrap();
    let parse_err = stages["parse"].as_str().unwrap();
    assert!(parse_err.starts_with("failed:"), "{parse_err}");
    drop(env);
}

#[test]
fn reingest_replaces_chunks_idempotently() {
    let env = start_env();
    let src = write_md(env._dir.path(), "r.md", "第一版内容。");
    let out = pipeline::upload_files(&env.core.db, &env.core.data, &[src]);
    let UploadResult::Queued { doc_id } = out[0].result else { panic!() };
    wait_status(&env.core.db, doc_id, "ready");
    // 等原 job 终态：doc=ready 与 job=succeeded 之间存在微窗口，
    // 若此刻 retry 会被活跃 job 守卫 no-op，测试将退化为假通过
    wait_job_terminal(&env.core.db, doc_id);

    // 重试（全量重跑）不产生重复 chunks
    pipeline::retry(&env.core.db, doc_id).unwrap();
    wait_status(&env.core.db, doc_id, "ready");
    let n: i64 = env
        .core
        .db
        .read(|c| {
            Ok(c.query_row("SELECT count(*) FROM chunks WHERE doc_id=?1", [doc_id], |r| {
                r.get(0)
            })?)
        })
        .unwrap();
    assert_eq!(n, 1, "重跑后 chunks 应被整体替换而非累加");
    drop(env);
}

#[test]
fn retry_while_job_active_is_noop() {
    // 不启动 worker，job 必然停在 queued——消除竞态 flake
    let env = bare_env();
    let src = write_md(env._dir.path(), "n.md", "防抖内容。");
    let out = pipeline::upload_files(&env.core.db, &env.core.data, &[src]);
    let UploadResult::Queued { doc_id } = out[0].result else { panic!() };
    // 立即 retry（首个 job 必然仍 queued）——不应产生第二个 job
    pipeline::retry(&env.core.db, doc_id).unwrap();
    let n: i64 = env
        .core
        .db
        .read(move |c| {
            Ok(c.query_row(
                "SELECT count(*) FROM jobs WHERE kind='ingest'
                 AND json_extract(payload,'$.doc_id') = ?1",
                [doc_id],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(n, 1, "活跃期 retry 不得追加 job");
    drop(env);
}
