use mem1_core::db::Db;
use mem1_core::llm::client::{LlmClient, EMBED_BATCH};
use mem1_core::llm::router::Resolved;
use mem1_core::llm::{ChatMessage, LlmError};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

fn open_db() -> (tempfile::TempDir, Db) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("k.db")).unwrap();
    (dir, db)
}

fn resolved(base: &str) -> Resolved {
    Resolved {
        provider: "mock".into(),
        base_url: base.trim_end_matches('/').into(),
        api_key: "sk-test".into(),
        model: "fake-embed".into(),
    }
}

fn client(db: &Db) -> LlmClient {
    let mut c = LlmClient::new(db.clone()).unwrap();
    c.backoff = |_| 0; // 测试加速
    c
}

/// 假 embeddings 端点：按输入条数返回确定性 4 维向量（未归一化，验证客户端归一化）。
fn embeddings_responder(req: &Request) -> ResponseTemplate {
    let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap();
    let n = body["input"].as_array().map(|a| a.len()).unwrap_or(0);
    let data: Vec<serde_json::Value> = (0..n)
        .map(|i| {
            serde_json::json!({
                "index": i,
                "embedding": [3.0, 4.0, 0.0, (i as f64)]
            })
        })
        .collect();
    ResponseTemplate::new(200).set_body_json(serde_json::json!({
        "data": data,
        "usage": { "prompt_tokens": (n * 7) as i64, "total_tokens": (n * 7) as i64 }
    }))
}

#[tokio::test]
async fn embed_batches_normalizes_and_records_usage() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(embeddings_responder)
        .expect(3) // 25 条 ÷ 批 10 = 3 请求
        .mount(&server)
        .await;

    let (_d, db) = open_db();
    let c = client(&db);
    let texts: Vec<String> = (0..25).map(|i| format!("文本{i}")).collect();
    let r = resolved(&server.uri());

    let out = tokio::task::spawn_blocking(move || c.embed(&r, &texts)).await.unwrap().unwrap();
    assert_eq!(out.len(), 25);
    assert!(out.len() > EMBED_BATCH, "覆盖跨批");
    for v in &out {
        let norm: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-5, "向量必须 L2 归一化, norm={norm}");
    }
    // 用量记账：3 次请求各落一行
    let rows: i64 = db
        .read(|c| {
            Ok(c.query_row(
                "SELECT count(*) FROM llm_usage WHERE task='embed' AND provider='mock'",
                [],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(rows, 3);
}

#[tokio::test]
async fn rate_limit_retries_then_succeeds() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(ResponseTemplate::new(429).set_body_string("slow down"))
        .up_to_n_times(2)
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(embeddings_responder)
        .expect(1)
        .mount(&server)
        .await;

    let (_d, db) = open_db();
    let c = client(&db);
    let r = resolved(&server.uri());
    let out = tokio::task::spawn_blocking(move || c.embed(&r, &["你好".to_string()]))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(out.len(), 1);
}

#[tokio::test]
async fn server_error_exhausts_retries_with_body_passthrough() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(
            ResponseTemplate::new(500).set_body_string("内容审核拦截：示例策略信息"),
        )
        .expect(3)
        .mount(&server)
        .await;

    let (_d, db) = open_db();
    let c = client(&db);
    let r = resolved(&server.uri());
    let err = tokio::task::spawn_blocking(move || c.embed(&r, &["x".to_string()]))
        .await
        .unwrap()
        .unwrap_err();
    match err {
        LlmError::Http { status, body } => {
            assert_eq!(status, 500);
            assert!(body.contains("内容审核拦截"), "NFR-8 透传: {body}");
        }
        other => panic!("应为 Http 错误: {other:?}"),
    }
}

/// 锁定毒锁加固：async 上下文误用 panic 后，客户端必须仍可在 blocking 线程使用。
#[tokio::test]
async fn async_misuse_panic_does_not_poison_client() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(embeddings_responder)
        .mount(&server)
        .await;

    let (_d, db) = open_db();
    let c = std::sync::Arc::new(client(&db));
    let r = resolved(&server.uri());

    // 直接在 async 上下文调用（误用）——reqwest blocking 会 panic；
    // 加固后该 panic 发生在锁外，不得毒化 Mutex
    let c2 = c.clone();
    let r2 = r.clone();
    let misuse = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let _ = c2.embed(&r2, &["误用".to_string()]);
    }));
    assert!(misuse.is_err(), "async 上下文误用应 panic（reqwest blocking 行为）");

    // 正确用法仍然可用（毒锁未发生）
    let c3 = c.clone();
    let out = tokio::task::spawn_blocking(move || c3.embed(&r, &["正确".to_string()]))
        .await
        .unwrap()
        .expect("加固后 blocking 路径必须不受先前 panic 影响");
    assert_eq!(out.len(), 1);
}

#[tokio::test]
async fn chat_once_returns_content() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "choices": [{ "message": { "role": "assistant", "content": "pong" } }],
            "usage": { "prompt_tokens": 3, "completion_tokens": 1 }
        })))
        .mount(&server)
        .await;

    let (_d, db) = open_db();
    let c = client(&db);
    let r = resolved(&server.uri());
    let msgs = vec![ChatMessage { role: "user".into(), content: "ping".into() }];
    let out = tokio::task::spawn_blocking(move || c.chat_once(&r, "qa", &msgs, Some(8)))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(out, "pong");
}

// ─── chat_stream helpers & tests ──────────────────────────────────────────────

async fn setup_chat() -> (tempfile::TempDir, Db, MockServer, Resolved) {
    let server = MockServer::start().await;
    let (dir, db) = open_db();
    let r = resolved(&server.uri());
    (dir, db, server, r)
}

/// SSE 流式：分片回调逐段到达、最终拼接一致、usage 落账。
#[tokio::test(flavor = "multi_thread")]
async fn chat_stream_delivers_deltas_and_records_usage() {
    let (dir, db, server, resolved) = setup_chat().await;
    let _ = dir;
    let sse = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"答\"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"案 [S1]\"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":7,\"completion_tokens\":3}}\n\n",
        "data: [DONE]\n\n"
    );
    wiremock::Mock::given(wiremock::matchers::path("/chat/completions"))
        .respond_with(
            wiremock::ResponseTemplate::new(200)
                .set_body_raw(sse, "text/event-stream"),
        )
        .mount(&server)
        .await;

    let db2 = db.clone();
    let out = tokio::task::spawn_blocking(move || {
        let client = mem1_core::llm::client::LlmClient::new(db2).unwrap();
        let mut got: Vec<String> = vec![];
        let full = client
            .chat_stream(
                &resolved,
                "qa",
                &[mem1_core::llm::ChatMessage { role: "user".into(), content: "问".into() }],
                Some(0.2),
                &mut |d| {
                    got.push(d.to_string());
                    true
                },
            )
            .unwrap();
        (got, full)
    })
    .await
    .unwrap();
    assert_eq!(out.0, vec!["答".to_string(), "案 [S1]".to_string()]);
    assert_eq!(out.1, "答案 [S1]");
    let n: i64 = db
        .read(|c| Ok(c.query_row(
            "SELECT count(*) FROM llm_usage WHERE task='qa' AND prompt_tokens=7 AND completion_tokens=3",
            [], |r| r.get(0))?))
        .unwrap();
    assert_eq!(n, 1, "流式 usage 应落账一次");
}

/// CRLF 行尾回归锚（评审 M2）：SSE 规范允许 \r\n——BufRead::lines 会剥 \r，
/// 若未来有人把 lines() 换成手工 split('\n')，此测试会暴露 "...}\r" 解析失败。
#[tokio::test(flavor = "multi_thread")]
async fn chat_stream_tolerates_crlf_line_endings() {
    let (dir, db, server, resolved) = setup_chat().await;
    let _ = dir;
    let sse = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"答案 [S1]\"},\"finish_reason\":null}]}\r\n\r\n",
        "data: [DONE]\r\n\r\n"
    );
    wiremock::Mock::given(wiremock::matchers::path("/chat/completions"))
        .respond_with(wiremock::ResponseTemplate::new(200).set_body_raw(sse, "text/event-stream"))
        .mount(&server)
        .await;
    let full = tokio::task::spawn_blocking(move || {
        let client = mem1_core::llm::client::LlmClient::new(db).unwrap();
        client.chat_stream(&resolved, "qa", &[], None, &mut |_| true).unwrap()
    })
    .await
    .unwrap();
    assert_eq!(full, "答案 [S1]");
}

/// 消费方中止（回调返回 false）：立即停读并返回已累积文本，不报错。
#[tokio::test(flavor = "multi_thread")]
async fn chat_stream_abort_via_callback_returns_partial() {
    let (dir, db, server, resolved) = setup_chat().await;
    let _ = dir;
    let sse = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"第一段\"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"第二段\"},\"finish_reason\":null}]}\n\n",
        "data: [DONE]\n\n"
    );
    wiremock::Mock::given(wiremock::matchers::path("/chat/completions"))
        .respond_with(wiremock::ResponseTemplate::new(200).set_body_raw(sse, "text/event-stream"))
        .mount(&server)
        .await;
    let full = tokio::task::spawn_blocking(move || {
        let client = mem1_core::llm::client::LlmClient::new(db).unwrap();
        client
            .chat_stream(&resolved, "qa", &[], None, &mut |_| false)
            .unwrap()
    })
    .await
    .unwrap();
    assert_eq!(full, "第一段", "首个分片后中止");
}

// ─── existing connectivity test ───────────────────────────────────────────────

#[tokio::test]
async fn connectivity_reports_chat_and_embed() {
    use mem1_core::llm::connectivity::test_provider;
    use mem1_core::secrets::{MemorySecretStore, SecretStore as _};
    use mem1_core::settings::{ModelBinding, ProviderConfig, Settings};

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "choices": [{ "message": { "role": "assistant", "content": "ok" } }],
            "usage": { "prompt_tokens": 1, "completion_tokens": 1 }
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(embeddings_responder)
        .mount(&server)
        .await;

    let (_d, db) = open_db();
    let c = client(&db);
    let mut settings = Settings::default();
    settings.providers.push(ProviderConfig {
        name: "mock".into(),
        base_url: server.uri(),
        model: "fake-chat".into(),
        api_key_ref: "provider/mock".into(),
        no_embedding: false,
    });
    settings.task_models.embed = Some(ModelBinding {
        provider: "mock".into(),
        model: "fake-embed".into(),
    });
    let secrets = MemorySecretStore::default();
    secrets.set("provider/mock", "sk-test").unwrap();

    let report = tokio::task::spawn_blocking(move || {
        test_provider(&c, &settings, &secrets, "mock")
    })
    .await
    .unwrap()
    .unwrap();
    assert!(report.chat_ok, "{:?}", report.chat_error);
    assert_eq!(report.embed_ok, Some(true));
    assert_eq!(report.embed_dim, Some(4), "应返回实测维度");
}
