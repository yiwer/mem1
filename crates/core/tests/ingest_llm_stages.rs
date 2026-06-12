use mem1_core::app::{AppCore, InitOptions};
use mem1_core::db::{documents, tags};
use mem1_core::secrets::MemorySecretStore;
use mem1_core::settings::{ModelBinding, ProviderConfig};
use std::sync::Arc;

/// chat 端点返回固定 body 的环境；tagging/summary 绑定指向 mock，embed 不绑定。
async fn env(tag_resp: &str, sum_resp: &str) -> (tempfile::TempDir, Arc<AppCore>, wiremock::MockServer) {
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let (core, _none) = AppCore::init(
        dir.path().join("data"),
        InitOptions { enable_logging: false, secrets: Some(secrets) },
    )
    .unwrap();
    let server = wiremock::MockServer::start().await;
    // chat_once 非流式：按请求体里的提示词区分 tag/summary 响应
    let mk = |content: &str| serde_json::json!({
        "choices": [{ "message": { "content": content } }],
        "usage": { "prompt_tokens": 1, "completion_tokens": 1 }
    });
    wiremock::Mock::given(wiremock::matchers::path("/chat/completions"))
        .and(wiremock::matchers::body_string_contains("主题标签"))
        .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(mk(tag_resp)))
        .mount(&server)
        .await;
    wiremock::Mock::given(wiremock::matchers::path("/chat/completions"))
        .and(wiremock::matchers::body_string_contains("摘要"))
        .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(mk(sum_resp)))
        .mount(&server)
        .await;
    {
        let mut s = core.settings.lock().unwrap();
        s.providers.push(ProviderConfig {
            name: "mock".into(), base_url: server.uri(), model: "m".into(),
            api_key_ref: "provider/mock".into(), no_embedding: true,
        });
        s.task_models.tagging = Some(ModelBinding { provider: "mock".into(), model: "m".into() });
        s.task_models.summary = Some(ModelBinding { provider: "mock".into(), model: "m".into() });
    }
    core.secrets.set("provider/mock", "k").unwrap();
    {
        let mut jobs = core.jobs.lock().unwrap();
        jobs.backoff = |_| 0;
        jobs.register("ingest", mem1_core::ingest::pipeline::ingest_handler(core.clone()));
    }
    core.start_workers(2);
    (dir, core, server)
}

fn upload_and_wait(core: &AppCore, dir: &std::path::Path, name: &str, content: &str) -> i64 {
    use mem1_core::ingest::pipeline::{self, UploadResult};
    let p = dir.join(name);
    std::fs::write(&p, content).unwrap();
    let out = pipeline::upload_files(&core.db, &core.data, &[p]);
    let UploadResult::Queued { doc_id } = out[0].result else { panic!("{:?}", out[0].result) };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let d = documents::get(&core.db, doc_id).unwrap();
        if d.status != "queued" && d.status != "processing" {
            return doc_id;
        }
        assert!(std::time::Instant::now() < deadline, "等待终态超时: {}", d.status);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn tag_and_summary_stages_complete_to_ready() {
    let (dir, core, _s) = env(r#"["知识管理","检索"]"#, "这是一段摘要。").await;
    let doc_id = upload_and_wait(&core, dir.path(), "a.md", "# 知识管理\n\n检索与标签实践。");
    let d = documents::get(&core.db, doc_id).unwrap();
    assert_eq!(d.status, "ready");
    let stages: serde_json::Value = serde_json::from_str(&d.stages).unwrap();
    assert_eq!(stages["embed"], "unconfigured"); // 未绑定 embed：用户选择，不降级
    assert_eq!(stages["tag"], "ok");
    assert_eq!(stages["summary"], "ok");
    assert_eq!(d.summary.as_deref(), Some("这是一段摘要。"));
    let dt = tags::tags_of_doc(&core.db, doc_id).unwrap();
    let suggested: Vec<&str> = dt.iter()
        .filter(|t| t.origin == "ai" && t.status == "suggested")
        .map(|t| t.name.as_str()).collect();
    assert_eq!(suggested, vec!["检索", "知识管理"], "AI 建议应以 suggested 状态入库（按名排序）");
}

/// 等待该 doc 的第 n 个 ingest job 进入 succeeded（防「上一轮 stages 残影」竞态：
/// retry 入队后旧 stages 仍可见，轮询 stages 会提前满足——必须等新 job 真正跑完）。
fn wait_nth_job_succeeded(core: &AppCore, doc_id: i64, n: i64) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let done: i64 = core
            .db
            .read(move |c| {
                Ok(c.query_row(
                    "SELECT count(*) FROM jobs WHERE kind='ingest' AND status='succeeded'
                     AND json_extract(payload,'$.doc_id')=?1",
                    [doc_id],
                    |r| r.get(0),
                )?)
            })
            .unwrap();
        if done >= n {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "等待第 {n} 个 job 成功超时（当前 {done}）");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// FR-104 不变量回归：摄取打标不得动用户标签。
#[tokio::test(flavor = "multi_thread")]
async fn tag_stage_never_touches_user_tags() {
    let (dir, core, _s) = env(r#"["用户已有","新建议"]"#, "摘。").await;
    // 先建文档（首轮 ingest 也会跑 tag）→ 设用户标签 → 重试再触发一轮 tag 阶段
    let doc_id = upload_and_wait(&core, dir.path(), "b.md", "正文内容若干。");
    wait_nth_job_succeeded(&core, doc_id, 1);
    tags::user_set_tags(&core.db, doc_id, &["用户已有".into()]).unwrap();
    mem1_core::ingest::pipeline::retry(&core.db, doc_id).unwrap();
    wait_nth_job_succeeded(&core, doc_id, 2);
    {
        let d = documents::get(&core.db, doc_id).unwrap();
        let st: serde_json::Value = serde_json::from_str(&d.stages).unwrap();
        assert_eq!(st["tag"], "ok", "第二轮 tag 阶段应成功: {}", d.stages);
    }
    let dt = tags::tags_of_doc(&core.db, doc_id).unwrap();
    let user: Vec<&str> = dt.iter().filter(|t| t.origin == "user").map(|t| t.name.as_str()).collect();
    assert_eq!(user, vec!["用户已有"], "用户标签集合必须零变化（FR-104）");
    assert!(dt.iter().any(|t| t.origin == "ai" && t.name == "新建议" && t.status == "suggested"));
    // §5.4 语义：与用户标签同名 → ai_suggest_tags 跳过 INSERT；
    // 首轮遗留的 ai 行已被 user_set_tags 升为 confirmed（用户裁决产物），必须原样保留，
    // 但绝不允许出现新的 suggested 复活
    assert!(
        !dt.iter().any(|t| t.origin == "ai" && t.name == "用户已有" && t.status == "suggested"),
        "用户已持有的名字不得出现待确认建议"
    );
    assert!(
        dt.iter().any(|t| t.origin == "ai" && t.name == "用户已有" && t.status == "confirmed"),
        "用户裁决产物（ai/confirmed）不得被摄取清除（FR-104）"
    );
}

/// tag 失败（LLM 回了不可解析内容）→ partial + failed 标记；summary 不受连坐继续跑。
#[tokio::test(flavor = "multi_thread")]
async fn tag_parse_failure_is_partial_and_summary_still_runs() {
    let (dir, core, _s) = env("这不是 JSON", "摘要仍然成功。").await;
    let doc_id = upload_and_wait(&core, dir.path(), "c.md", "正文。");
    let d = documents::get(&core.db, doc_id).unwrap();
    assert_eq!(d.status, "partial");
    let stages: serde_json::Value = serde_json::from_str(&d.stages).unwrap();
    assert!(stages["tag"].as_str().unwrap().starts_with("failed:"), "{}", d.stages);
    assert_eq!(stages["summary"], "ok", "tag 失败不应阻断 summary");
    assert_eq!(d.summary.as_deref(), Some("摘要仍然成功。"));
}

/// from_stage="tag"：embed 标记原样保留（证明被跳过），tag/summary 重跑。
#[tokio::test(flavor = "multi_thread")]
async fn retry_from_tag_skips_embed() {
    let (dir, core, _s) = env(r#"["新标签"]"#, "新摘要").await;
    let doc_id = upload_and_wait(&core, dir.path(), "e.md", "内容若干。");
    wait_nth_job_succeeded(&core, doc_id, 1);
    // 人工把 embed 标记改成哨兵值——若全量重跑会被改回 unconfigured
    core.db
        .write(move |c| {
            c.execute(
                "UPDATE documents SET stages = json_set(stages, '$.embed', 'ok') WHERE id=?1",
                [doc_id],
            )?;
            Ok(())
        })
        .unwrap();
    mem1_core::ingest::pipeline::retry_from(&core.db, doc_id, Some("tag")).unwrap();
    wait_nth_job_succeeded(&core, doc_id, 2);
    let d = documents::get(&core.db, doc_id).unwrap();
    assert_eq!(d.status, "ready");
    let st: serde_json::Value = serde_json::from_str(&d.stages).unwrap();
    assert_eq!(st["embed"], "ok", "embed 阶段必须被跳过（哨兵保留）");
    assert_eq!(st["tag"], "ok");
    assert_eq!(st["summary"], "ok");
    assert_eq!(d.summary.as_deref(), Some("新摘要"));
}

/// from_stage 时 parse/chunk/fts 不重跑：chunks 行 id 不变。
#[tokio::test(flavor = "multi_thread")]
async fn retry_from_keeps_chunks_intact() {
    let (dir, core, _s) = env(r#"["t"]"#, "s").await;
    let doc_id = upload_and_wait(&core, dir.path(), "f.md", "稳定内容。");
    wait_nth_job_succeeded(&core, doc_id, 1);
    let ids_before: Vec<i64> = core.db.read(move |c| {
        let mut st = c.prepare("SELECT id FROM chunks WHERE doc_id=?1 ORDER BY id")?;
        Ok(st.query_map([doc_id], |r| r.get(0))?.collect::<std::result::Result<Vec<_>, _>>()?)
    }).unwrap();
    mem1_core::ingest::pipeline::retry_from(&core.db, doc_id, Some("summary")).unwrap();
    wait_nth_job_succeeded(&core, doc_id, 2);
    let d = documents::get(&core.db, doc_id).unwrap();
    assert_eq!(d.status, "ready");
    let ids_after: Vec<i64> = core.db.read(move |c| {
        let mut st = c.prepare("SELECT id FROM chunks WHERE doc_id=?1 ORDER BY id")?;
        Ok(st.query_map([doc_id], |r| r.get(0))?.collect::<std::result::Result<Vec<_>, _>>()?)
    }).unwrap();
    assert_eq!(ids_before, ids_after, "from_stage 不得重建 chunks");
}

/// 硬阶段失败档禁止按阶段重试（评审守卫）：部分重跑只聚合软阶段，
/// 放行会把 parse 失败档错标 ready/partial 掩盖致命失败。
#[tokio::test(flavor = "multi_thread")]
async fn retry_from_rejects_doc_with_failed_hard_stage() {
    let (dir, core, _s) = env(r#"["t"]"#, "s").await;
    let _ = dir;
    let doc_id = core
        .db
        .write(|c| {
            c.execute(
                "INSERT INTO documents(source, title, status, stages, uploaded_at, created_at, updated_at)
                 VALUES ('upload', 'bad', 'failed', '{\"parse\":\"failed: 损坏\"}', 0, 0, 0)",
                [],
            )?;
            Ok(c.last_insert_rowid())
        })
        .unwrap();
    let err = mem1_core::ingest::pipeline::retry_from(&core.db, doc_id, Some("tag"));
    assert!(err.is_err(), "parse 失败档的按阶段重试必须被拒绝");
    assert!(err.unwrap_err().to_string().contains("全量重试"));
    // 全量重试不受守卫影响（照常入队）
    mem1_core::ingest::pipeline::retry_from(&core.db, doc_id, None).unwrap();
}

/// 离线 → tag/summary 标 offline + partial；reenqueue 谓词覆盖。
#[tokio::test(flavor = "multi_thread")]
async fn offline_marks_tag_summary_and_reenqueue_covers() {
    let (dir, core, _s) = env(r#"["x"]"#, "y").await;
    core.settings.lock().unwrap().offline = true;
    let doc_id = upload_and_wait(&core, dir.path(), "d.md", "内容。");
    let d = documents::get(&core.db, doc_id).unwrap();
    assert_eq!(d.status, "partial");
    let stages: serde_json::Value = serde_json::from_str(&d.stages).unwrap();
    assert_eq!(stages["tag"], "offline");
    assert_eq!(stages["summary"], "offline");
    core.settings.lock().unwrap().offline = false;
    let n = mem1_core::ingest::pipeline::reenqueue_pending_embeds(&core.db).unwrap();
    assert_eq!(n, 1, "离线文档应被补全谓词命中");
}
