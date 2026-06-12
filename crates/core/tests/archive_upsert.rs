use mem1_core::archive::{self, ConvMessage, UpsertRequest};
use mem1_core::db::Db;

fn open() -> (tempfile::TempDir, Db) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("k.db")).unwrap();
    (dir, db)
}

fn msg(id: Option<&str>, role: &str, content: &str, ts: Option<i64>) -> ConvMessage {
    ConvMessage {
        external_id: id.map(|s| s.to_string()),
        role: role.into(),
        content: content.into(),
        ts_ms: ts,
    }
}

fn req(messages: Vec<ConvMessage>) -> UpsertRequest {
    UpsertRequest {
        source: "claude_code".into(),
        external_id: "sess-1".into(),
        title: Some("测试会话".into()),
        messages,
        tags: vec![],
    }
}

/// PRD 验收逐字对应：同一会话归档三次 → 一条会话记录、消息不重复。
#[test]
fn archiving_three_times_yields_one_conversation_no_dup_messages() {
    let (_d, db) = open();
    let m = vec![
        msg(Some("m1"), "user", "你好", Some(1_000)),
        msg(Some("m2"), "assistant", "你好！有什么可以帮你？", Some(2_000)),
    ];
    let r1 = archive::upsert_conversation(&db, req(m.clone())).unwrap();
    let r2 = archive::upsert_conversation(&db, req(m.clone())).unwrap();
    let r3 = archive::upsert_conversation(&db, req(m)).unwrap();
    assert_eq!(r1.new_messages, 2);
    assert_eq!(r2.new_messages, 0);
    assert_eq!(r3.new_messages, 0);
    assert_eq!(r1.conversation_id, r3.conversation_id);
    assert_eq!(r1.document_id, r3.document_id, "同会话恒同一文档");
    let (convs, msgs): (i64, i64) = db
        .read(|c| {
            Ok((
                c.query_row("SELECT count(*) FROM conversations", [], |r| r.get(0))?,
                c.query_row("SELECT count(*) FROM messages", [], |r| r.get(0))?,
            ))
        })
        .unwrap();
    assert_eq!((convs, msgs), (1, 2));
    assert!(r1.reingest_enqueued, "首次归档应入队重摄取");
    assert!(!r2.reingest_enqueued, "零新消息不得重复摄取");
    assert!(!r3.reingest_enqueued, "第三次归档零新消息不得重复摄取");
}

/// 增量合并：第二次带 1 条新消息 → 只插新；seq 连续；transcript 重渲染覆写 text。
#[test]
fn incremental_merge_appends_and_rerenders() {
    let (_d, db) = open();
    let r1 = archive::upsert_conversation(
        &db,
        req(vec![msg(Some("m1"), "user", "第一问", Some(1_000))]),
    )
    .unwrap();
    let r2 = archive::upsert_conversation(
        &db,
        req(vec![
            msg(Some("m1"), "user", "第一问", Some(1_000)),
            msg(Some("m2"), "assistant", "第一答", Some(2_000)),
        ]),
    )
    .unwrap();
    assert_eq!(r2.new_messages, 1);
    assert_eq!(r2.total_messages, 2);
    assert!(r2.reingest_enqueued);
    let text: String = db
        .read(move |c| {
            Ok(c.query_row(
                "SELECT text FROM documents WHERE id=?1",
                [r1.document_id],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert!(text.contains("【用户】\n第一问"), "{text}");
    assert!(text.contains("【Claude】\n第一答"), "{text}");
    let seqs: Vec<i64> = db
        .read(move |c| {
            let mut st = c.prepare(
                "SELECT seq FROM messages WHERE conversation_id=?1 ORDER BY seq",
            )?;
            Ok(st.query_map([r1.conversation_id], |r| r.get(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?)
        })
        .unwrap();
    assert_eq!(seqs, vec![0, 1]);
}

/// 无外部 id 的消息：dedup_key = blake3(role+content+分钟桶)——同分钟重复内容去重，
/// 不同分钟视为新消息（设计 §10.4）。
#[test]
fn dedup_key_falls_back_to_content_hash_with_minute_bucket() {
    let (_d, db) = open();
    let r1 = archive::upsert_conversation(
        &db,
        req(vec![msg(None, "user", "同句", Some(60_000))]),
    )
    .unwrap();
    assert_eq!(r1.new_messages, 1);
    // 同分钟（60_000 与 90_000 同属分钟桶 1）→ 去重
    let r2 = archive::upsert_conversation(
        &db,
        req(vec![msg(None, "user", "同句", Some(90_000))]),
    )
    .unwrap();
    assert_eq!(r2.new_messages, 0);
    // 下一分钟 → 新消息
    let r3 = archive::upsert_conversation(
        &db,
        req(vec![msg(None, "user", "同句", Some(120_000))]),
    )
    .unwrap();
    assert_eq!(r3.new_messages, 1);
}

/// 同一批内重复消息（评审实证回归）：不得撞 UNIQUE 整单回滚——
/// 批内 dedup 与跨批 dedup 同口径，静默跳过。
#[test]
fn intra_batch_duplicates_are_skipped_not_fatal() {
    let (_d, db) = open();
    // 外部 id 路径：同 id 两条
    let r1 = archive::upsert_conversation(
        &db,
        req(vec![
            msg(Some("m1"), "user", "重发", Some(1_000)),
            msg(Some("m1"), "user", "重发", Some(1_000)),
        ]),
    )
    .unwrap();
    assert_eq!(r1.new_messages, 1, "批内同 id 应只入一条");
    // 哈希路径：同分钟同内容两条
    let r2 = archive::upsert_conversation(
        &db,
        req(vec![
            msg(None, "tool", "完成", Some(60_000)),
            msg(None, "tool", "完成", Some(89_000)),
        ]),
    )
    .unwrap();
    assert_eq!(r2.new_messages, 1, "批内同分钟同内容应只入一条");
}

/// tags 走 AI 建议（FR-104 保守口径）；title 仅在提供非空时更新。
#[test]
fn tags_become_suggestions_and_title_updates_only_when_given() {
    let (_d, db) = open();
    let mut q = req(vec![msg(Some("m1"), "user", "内容", None)]);
    q.tags = vec!["项目甲".into()];
    let r1 = archive::upsert_conversation(&db, q).unwrap();
    let dt = mem1_core::db::tags::tags_of_doc(&db, r1.document_id).unwrap();
    assert!(
        dt.iter().any(|t| t.name == "项目甲" && t.origin == "ai" && t.status == "suggested"),
        "MCP tags 必须以 ai/suggested 入库: {dt:?}"
    );
    // 不带 title 的再归档不得清空既有标题
    let mut q2 = req(vec![msg(Some("m2"), "user", "再来", None)]);
    q2.title = None;
    archive::upsert_conversation(&db, q2).unwrap();
    let title: String = db
        .read(move |c| {
            Ok(c.query_row("SELECT title FROM documents WHERE id=?1", [r1.document_id], |r| r.get(0))?)
        })
        .unwrap();
    assert_eq!(title, "测试会话");
}

/// 非法 source 拒绝（schema CHECK 之前给出可读错误）。
#[test]
fn invalid_source_is_rejected() {
    let (_d, db) = open();
    let mut q = req(vec![msg(Some("m1"), "user", "x", None)]);
    q.source = "upload".into();
    assert!(archive::upsert_conversation(&db, q).is_err());
}

use mem1_core::app::{AppCore, InitOptions};
use mem1_core::secrets::MemorySecretStore;
use std::sync::Arc;

/// 归档→重摄取端到端：会话文档无附件，parse 直通已渲染 text，
/// chunk/fts 正常，最终 ready 且 FTS 可命中。
#[tokio::test(flavor = "multi_thread")]
async fn archived_conversation_ingests_to_ready_and_searchable() {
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
        jobs.register("ingest", mem1_core::ingest::pipeline::ingest_handler(core.clone()));
    }
    core.start_workers(2);

    let r = archive::upsert_conversation(
        &core.db,
        UpsertRequest {
            source: "claude_code".into(),
            external_id: "sess-e2e".into(),
            title: Some("归档检索回环".into()),
            messages: vec![
                msg(Some("m1"), "user", "如何配置混合检索的权重？", Some(1_000)),
                msg(Some("m2"), "assistant", "混合检索使用 RRF 融合，无需手工权重。", Some(2_000)),
            ],
            tags: vec![],
        },
    )
    .unwrap();
    // 等 ready
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let d = mem1_core::db::documents::get(&core.db, r.document_id).unwrap();
        if d.status == "ready" {
            let stages: serde_json::Value = serde_json::from_str(&d.stages).unwrap();
            assert_eq!(stages["parse"], "ok", "{}", d.stages);
            break;
        }
        assert!(d.status != "failed", "不应失败: {}", d.stages);
        assert!(std::time::Instant::now() < deadline, "超时: {}", d.status);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    // FTS 命中（jieba 词级）
    let hits = mem1_core::search::fts::search(
        &core.db, "混合 检索", &mem1_core::search::fts::SearchFilters::default(), 10,
    )
    .unwrap();
    assert!(hits.iter().any(|g| g.doc_id == r.document_id), "归档会话应可检索");
    drop(core);
}
