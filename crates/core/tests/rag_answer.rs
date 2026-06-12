use mem1_core::app::{AppCore, InitOptions};
use mem1_core::search::fts::SearchFilters;
use mem1_core::search::rag::{self, QaEvent};
use mem1_core::search::vector::VectorIndex;
use mem1_core::secrets::MemorySecretStore;
use mem1_core::settings::{ModelBinding, ProviderConfig};
use std::sync::Arc;

/// 完整 AppCore + wiremock provider（qa 绑定指向 mock；embed 不绑定 → 检索走关键词降级）
async fn env_with_chat(sse_body: &str) -> (tempfile::TempDir, Arc<AppCore>, wiremock::MockServer) {
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let (core, _none) = AppCore::init(
        dir.path().join("data"),
        InitOptions { enable_logging: false, secrets: Some(secrets) },
    )
    .unwrap();
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::path("/chat/completions"))
        .respond_with(
            wiremock::ResponseTemplate::new(200).set_body_raw(sse_body.to_string(), "text/event-stream"),
        )
        .mount(&server)
        .await;
    {
        let mut s = core.settings.lock().unwrap();
        s.providers.push(ProviderConfig {
            name: "mock".into(),
            base_url: server.uri(),
            model: "m".into(),
            api_key_ref: "provider/mock".into(),
            no_embedding: true,
        });
        s.task_models.qa = Some(ModelBinding { provider: "mock".into(), model: "m".into() });
    }
    core.secrets.set("provider/mock", "k").unwrap();
    (dir, core, server)
}

/// 种一份可被关键词命中的文档（直接写 documents+chunks，含 fts_tokens）
fn seed_doc(core: &AppCore, title: &str, text: &str) -> i64 {
    let toks = mem1_core::ingest::tokenize::fts_tokens(text);
    let (t, x) = (title.to_string(), text.to_string());
    core.db
        .write(move |c| {
            c.execute(
                "INSERT INTO documents(source, title, status, text, uploaded_at, created_at, updated_at)
                 VALUES ('upload', ?1, 'ready', ?2, 0, 0, 0)",
                rusqlite::params![t, x],
            )?;
            let doc = c.last_insert_rowid();
            c.execute(
                "INSERT INTO chunks(doc_id, seq, text, fts_tokens, char_start, char_end)
                 VALUES (?1, 0, ?2, ?3, 0, ?4)",
                rusqlite::params![doc, x, toks, x.chars().count() as i64],
            )?;
            Ok(doc)
        })
        .unwrap()
}

fn collect_events(core: &AppCore, q: &str) -> Vec<QaEvent> {
    let mut evs = vec![];
    rag::answer_stream(core, q, &SearchFilters::default(), &mut |e| {
        evs.push(e);
        true
    })
    .unwrap();
    evs
}

#[tokio::test(flavor = "multi_thread")]
async fn answer_stream_emits_sources_deltas_done() {
    let sse = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"答案 [S1]\"},\"finish_reason\":null}]}\n\n",
        "data: [DONE]\n\n"
    );
    let (_d, core, _s) = env_with_chat(sse).await;
    let doc = seed_doc(&core, "检索笔记", "混合检索结合关键词与语义。");
    let evs = tokio::task::spawn_blocking(move || collect_events(&core, "混合 检索"))
        .await
        .unwrap();
    // 事件序：Sources → Delta+ → Done
    let QaEvent::Sources { sources: srcs } = &evs[0] else { panic!("首事件应为 Sources: {evs:?}") };
    assert_eq!(srcs[0].doc_id, doc);
    assert_eq!(srcs[0].s_no, 1);
    assert!(matches!(evs.last(), Some(QaEvent::Done { degraded_to_keyword: true, .. })),
        "embed 未配置 → 检索降级标记应为 true: {evs:?}");
    let text: String = evs.iter().filter_map(|e| match e {
        QaEvent::Delta { text: t } => Some(t.as_str()), _ => None,
    }).collect();
    assert_eq!(text, "答案 [S1]");
}

#[tokio::test(flavor = "multi_thread")]
async fn zero_hits_short_circuits_without_llm_call() {
    let (_d, core, server) = env_with_chat("data: [DONE]\n\n").await;
    // 不种文档——零命中
    let evs = tokio::task::spawn_blocking(move || collect_events(&core, "无关问题"))
        .await
        .unwrap();
    assert!(matches!(&evs[0], QaEvent::Sources { sources: s } if s.is_empty()));
    assert!(evs.iter().any(|e| matches!(e, QaEvent::Delta { text: t } if t.contains("未找到"))));
    assert!(matches!(evs.last(), Some(QaEvent::Done { .. })));
    assert!(server.received_requests().await.unwrap().is_empty(), "零命中不得调 LLM");
}

/// LRU 上提回归（M5-3）：同一问题问两次，/embeddings 仅被调用一次。
#[tokio::test(flavor = "multi_thread")]
async fn repeated_question_hits_query_cache_single_embed_call() {
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let (core, _none) = AppCore::init(
        dir.path().join("data"),
        InitOptions { enable_logging: false, secrets: Some(secrets) },
    )
    .unwrap();
    let server = wiremock::MockServer::start().await;
    // chat：固定 SSE；embeddings：固定 4 维向量
    let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"答 [S1]\"},\"finish_reason\":null}]}\n\ndata: [DONE]\n\n";
    wiremock::Mock::given(wiremock::matchers::path("/chat/completions"))
        .respond_with(wiremock::ResponseTemplate::new(200).set_body_raw(sse, "text/event-stream"))
        .mount(&server)
        .await;
    wiremock::Mock::given(wiremock::matchers::path("/embeddings"))
        .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [{"index": 0, "embedding": [1.0, 0.0, 0.0, 0.0]}],
            "usage": {"prompt_tokens": 1, "completion_tokens": 0}
        })))
        .expect(1) // ★ 核心断言：两次提问只允许一次 embed 网络调用
        .mount(&server)
        .await;
    {
        let mut s = core.settings.lock().unwrap();
        s.embedding_dim = 4;
        s.providers.push(ProviderConfig {
            name: "mock".into(), base_url: server.uri(), model: "m".into(),
            api_key_ref: "provider/mock".into(), no_embedding: false,
        });
        s.task_models.qa = Some(ModelBinding { provider: "mock".into(), model: "m".into() });
        s.task_models.embed = Some(ModelBinding { provider: "mock".into(), model: "m".into() });
    }
    core.secrets.set("provider/mock", "k").unwrap();
    core.vec_index.ensure_ready(4).unwrap();
    seed_doc(&core, "缓存目标", "查询向量缓存命中验证。");

    for _ in 0..2 {
        let core2 = core.clone();
        let evs = tokio::task::spawn_blocking(move || collect_events(&core2, "缓存 验证"))
            .await
            .unwrap();
        assert!(matches!(evs.last(), Some(QaEvent::Done { .. })), "{evs:?}");
    }
    // MockServer drop 时校验 expect(1)
}

#[tokio::test(flavor = "multi_thread")]
async fn offline_emits_error_event() {
    let (_d, core, _s) = env_with_chat("data: [DONE]\n\n").await;
    seed_doc(&core, "x", "有内容可命中。");
    core.settings.lock().unwrap().offline = true;
    let evs = tokio::task::spawn_blocking(move || collect_events(&core, "内容"))
        .await
        .unwrap();
    assert!(
        evs.iter().any(|e| matches!(e, QaEvent::Error { message } if message.contains("离线"))),
        "离线应以 Error 事件呈现: {evs:?}"
    );
}
