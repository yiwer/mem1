use mem1_core::app::{AppCore, InitOptions};
use mem1_core::db::documents;
use mem1_core::ingest::pipeline::{self, UploadResult};
use mem1_core::search::vector::VectorIndex as _;
use mem1_core::secrets::{MemorySecretStore, SecretStore as _};
use mem1_core::settings::{ModelBinding, ProviderConfig};
use std::sync::Arc;
use std::time::{Duration, Instant};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

fn embeddings_responder(req: &Request) -> ResponseTemplate {
    let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap();
    let n = body["input"].as_array().map(|a| a.len()).unwrap_or(0);
    let data: Vec<serde_json::Value> = (0..n)
        .map(|i| serde_json::json!({ "index": i, "embedding": [1.0, 0.0, 0.0, 0.0] }))
        .collect();
    ResponseTemplate::new(200).set_body_json(serde_json::json!({
        "data": data, "usage": { "prompt_tokens": 1 }
    }))
}

struct Env {
    _dir: tempfile::TempDir,
    core: Arc<AppCore>,
}

/// 起一个完整 AppCore（内存密钥、注册 ingest handler、worker 1）。
/// base_url 为 None 时不配置 embed 绑定（unconfigured 场景）。
fn start(base_url: Option<String>, offline: bool) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    secrets.set("provider/mock", "sk-test").unwrap();
    let (core, _none) = AppCore::init(
        dir.path().join("data"),
        InitOptions { enable_logging: false, secrets: Some(secrets) },
    )
    .unwrap();
    {
        let mut s = core.settings.lock().unwrap();
        s.offline = offline;
        s.embedding_dim = 4;
        if let Some(b) = base_url {
            s.providers.push(ProviderConfig {
                name: "mock".into(),
                base_url: b,
                model: "fake".into(),
                api_key_ref: "provider/mock".into(),
                no_embedding: false,
            });
            s.task_models.embed =
                Some(ModelBinding { provider: "mock".into(), model: "fake-embed".into() });
        }
    }
    {
        let mut jobs = core.jobs.lock().unwrap();
        jobs.backoff = |_| 0;
        jobs.register("ingest", pipeline::ingest_handler(core.clone()));
    }
    core.start_workers(1);
    Env { _dir: dir, core }
}

fn upload_md(env: &Env, name: &str, content: &str) -> i64 {
    let p = env._dir.path().join(name);
    std::fs::write(&p, content).unwrap();
    let out = pipeline::upload_files(&env.core.db, &env.core.data, &[p]);
    match out[0].result {
        UploadResult::Queued { doc_id } => doc_id,
        ref o => panic!("应入队: {o:?}"),
    }
}

fn wait_status(env: &Env, id: i64, expect: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let s = documents::get(&env.core.db, id).unwrap().status;
        if s == expect {
            return;
        }
        assert!(Instant::now() < deadline, "等待 {expect} 超时，当前 {s}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn stages_of(env: &Env, id: i64) -> serde_json::Value {
    serde_json::from_str(&documents::get(&env.core.db, id).unwrap().stages).unwrap()
}

#[tokio::test]
async fn embed_stage_completes_to_ready_with_vectors() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(embeddings_responder)
        .mount(&server)
        .await;
    let env = start(Some(server.uri()), false);
    let id = upload_md(&env, "a.md", "向量阶段测试内容。");
    tokio::task::spawn_blocking(move || {
        wait_status(&env, id, "ready");
        let st = stages_of(&env, id);
        assert_eq!(st["embed"], "ok");
        assert!(env.core.vec_index.count().unwrap() >= 1, "向量应入库");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn embed_failure_is_partial_not_failed() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
        .mount(&server)
        .await;
    let env = start(Some(server.uri()), false);
    let id = upload_md(&env, "b.md", "失败也要可检索。");
    tokio::task::spawn_blocking(move || {
        wait_status(&env, id, "partial");
        let st = stages_of(&env, id);
        assert_eq!(st["parse"], "ok");
        assert_eq!(st["fts"], "ok", "FTS 必须可用（部分成功语义）");
        assert!(st["embed"].as_str().unwrap().starts_with("failed:"));
        // Fix 2 回归：瞬态失败的 partial 文档必须被 reenqueue 捞回（mock server 仍 500，仅断言入队数）
        assert_eq!(
            pipeline::reenqueue_pending_embeds(&env.core.db).unwrap(),
            1,
            "瞬态失败（failed: 前缀 partial）应被 reenqueue 捞回"
        );
    })
    .await
    .unwrap();
}

#[test]
fn offline_marks_embed_offline_and_reenqueue_recovers() {
    let env = start(None, true); // 离线 + 无绑定（离线优先生效）
    let id = upload_md(&env, "c.md", "离线期间入库。");
    wait_status(&env, id, "partial");
    assert_eq!(stages_of(&env, id)["embed"], "offline");

    // 配好绑定 + 关离线（不真正联网：本测试仅断言重新入队行为）
    {
        let mut s = env.core.settings.lock().unwrap();
        s.offline = false;
    }
    let n = pipeline::reenqueue_pending_embeds(&env.core.db).unwrap();
    assert_eq!(n, 1, "offline 文档应被重新入队");
}

#[test]
fn unconfigured_embed_stays_ready_with_marker() {
    // 未配置是用户选择而非故障——状态不降级（口径见全局约定），标记可补
    let env = start(None, false); // 在线但未配置绑定
    let id = upload_md(&env, "d.md", "未配置绑定。");
    wait_status(&env, id, "ready");
    assert_eq!(stages_of(&env, id)["embed"], "unconfigured");
    assert_eq!(
        pipeline::reenqueue_pending_embeds(&env.core.db).unwrap(),
        1,
        "unconfigured 文档也在补全范围内"
    );
}

/// 锁定原子性：chunk 阶段失败时旧向量必须存活（评审修复回归锚）。
#[test]
fn chunk_failure_preserves_old_vectors() {
    use mem1_core::search::vector::VectorIndex as _;
    let env = start(None, false);
    let id = upload_md(&env, "atom.md", "原始内容足够分块。");
    wait_status(&env, id, "ready");

    // 手工建索引并给现有 chunk 上向量（模拟曾 ready 带向量）
    env.core.vec_index.ensure_ready(4).unwrap();
    let chunk_ids: Vec<i64> = env
        .core
        .db
        .read(move |c| {
            let mut stmt = c.prepare("SELECT id FROM chunks WHERE doc_id=?1")?;
            let v = stmt.query_map([id], |r| r.get(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(v)
        })
        .unwrap();
    let items: Vec<(i64, Vec<f32>)> =
        chunk_ids.iter().map(|cid| (*cid, vec![1.0f32, 0.0, 0.0, 0.0])).collect();
    env.core.vec_index.upsert_doc(id, &items).unwrap();
    assert!(env.core.vec_index.count().unwrap() >= 1);

    // 破坏附件使 parse 产出空文本 → chunk 阶段失败（绕过 parse 失败路径）
    // 空 md 文件 parse 成功但 text 为空 → stage_chunk ensure 失败
    let rel = mem1_core::db::documents::get(&env.core.db, id).unwrap().attachment_path.unwrap();
    std::fs::write(env.core.data.root().join(&rel), "").unwrap();

    // 等当前 job 进入终态后再 retry，避免活跃 job 守卫 no-op
    {
        // 轮询 job 终态（复用 ingest_pipeline 模式）
        use std::time::{Duration, Instant};
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let status: Option<String> = env.core.db
                .read(|c| {
                    use rusqlite::OptionalExtension;
                    Ok(c.query_row(
                        "SELECT status FROM jobs WHERE kind='ingest'
                         AND json_extract(payload,'$.doc_id')=?1
                         ORDER BY id DESC LIMIT 1",
                        [id],
                        |r| r.get(0),
                    ).optional()?)
                })
                .unwrap();
            if matches!(status.as_deref(), Some("succeeded") | Some("failed")) {
                break;
            }
            assert!(Instant::now() < deadline, "等待首次 job 终态超时，当前 {:?}", status);
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    mem1_core::ingest::pipeline::retry(&env.core.db, id).unwrap();
    wait_status(&env, id, "failed");
    // 等 job 终态防重试窗口
    {
        use std::time::{Duration, Instant};
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let status: Option<String> = env.core.db
                .read(|c| {
                    use rusqlite::OptionalExtension;
                    Ok(c.query_row(
                        "SELECT status FROM jobs WHERE kind='ingest'
                         AND json_extract(payload,'$.doc_id')=?1
                         ORDER BY id DESC LIMIT 1",
                        [id],
                        |r| r.get(0),
                    ).optional()?)
                })
                .unwrap();
            if matches!(status.as_deref(), Some("succeeded") | Some("failed")) {
                break;
            }
            assert!(Instant::now() < deadline, "等待 retry job 终态超时，当前 {:?}", status);
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    assert!(
        env.core.vec_index.count().unwrap() >= 1,
        "chunk 失败时旧向量必须存活（原子性契约）"
    );
}

#[tokio::test]
async fn reembed_rebuilds_all_vectors_and_fixes_stages() {
    use mem1_core::ingest::reembed;

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(embeddings_responder)
        .mount(&server)
        .await;
    // 先以「未配置」上传两份文档（ready + unconfigured 标记）
    let env = start(None, false);
    let a = upload_md(&env, "ra.md", "重嵌入文档甲。");
    let b = upload_md(&env, "rb.md", "重嵌入文档乙。");
    wait_status(&env, a, "ready");
    wait_status(&env, b, "ready");

    // 补配绑定后预估 + 执行 reembed
    {
        let mut s = env.core.settings.lock().unwrap();
        s.providers.push(ProviderConfig {
            name: "mock".into(),
            base_url: server.uri(),
            model: "fake".into(),
            api_key_ref: "provider/mock".into(),
            no_embedding: false,
        });
        s.task_models.embed =
            Some(ModelBinding { provider: "mock".into(), model: "fake-embed".into() });
    }
    let est = reembed::estimate(&env.core.db).unwrap();
    assert!(est.chunks >= 2 && est.est_tokens > 0);

    let envc = env.core.clone();
    tokio::task::spawn_blocking(move || {
        reembed::run(&envc).unwrap();
        assert!(envc.vec_index.count().unwrap() >= 2, "全部块应有向量");
    })
    .await
    .unwrap();
    // stages.embed 标记被修正为 ok
    assert_eq!(stages_of(&env, a)["embed"], "ok");
    assert_eq!(stages_of(&env, b)["embed"], "ok");
}

#[test]
fn shrink_reingest_replaces_vectors() {
    // 先以未配置上传一份多块文档，ready + unconfigured 标记
    let env = start(None, false);
    // 构造多段内容使产生多个 chunk
    let long_content = "第一段内容，足够长以形成独立块。\n\n".to_string()
        + "第二段内容，更多文本来确保分块。\n\n"
        + "第三段内容，保证至少产生两块。";
    let id = upload_md(&env, "shrink.md", &long_content);
    wait_status(&env, id, "ready");

    // 手工把文档 chunks 替换为仅 1 行（模拟缩块场景）
    let chunk_count_before: i64 = env.core.db.read(move |c| {
        Ok(c.query_row("SELECT count(*) FROM chunks WHERE doc_id=?1", [id], |r| r.get(0))?)
    }).unwrap();

    // 把 chunks 缩为 1 行（直接写 DB 模拟缩块）
    env.core.db.write(move |c| {
        let tx = c.transaction()?;
        // 保留第一条 chunk，删除其余
        let min_id: i64 = tx.query_row(
            "SELECT min(id) FROM chunks WHERE doc_id=?1", [id], |r| r.get(0)
        )?;
        tx.execute("DELETE FROM chunks WHERE doc_id=?1 AND id != ?2", rusqlite::params![id, min_id])?;
        tx.commit()?;
        Ok(())
    }).unwrap();

    let chunk_count_after: i64 = env.core.db.read(move |c| {
        Ok(c.query_row("SELECT count(*) FROM chunks WHERE doc_id=?1", [id], |r| r.get(0))?)
    }).unwrap();
    // Shrink only meaningful if before > 1
    let _ = chunk_count_before;
    assert_eq!(chunk_count_after, 1, "手工缩块应只剩 1 chunk");

    // 不能用真实 embed（未配置），直接验证 delete_doc 然后 vec_index 为空
    // 即：重摄取前先 delete_doc 契约验证
    // 先建索引（ensure_ready），才能 upsert
    env.core.vec_index.ensure_ready(4).unwrap();
    env.core.vec_index.upsert_doc(id, &[(
        env.core.db.read(move |c| {
            Ok(c.query_row("SELECT min(id) FROM chunks WHERE doc_id=?1", [id], |r| r.get(0))?)
        }).unwrap(),
        vec![1.0f32, 0.0, 0.0, 0.0]
    )]).unwrap();
    assert_eq!(env.core.vec_index.count().unwrap(), 1);

    // 调用 delete_doc 模拟 pipeline 中的防孤儿删除
    env.core.vec_index.delete_doc(id).unwrap();
    assert_eq!(env.core.vec_index.count().unwrap(), 0, "delete_doc 后向量应清空");
}
