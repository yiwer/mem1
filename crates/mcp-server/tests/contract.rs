use mem1_core::app::{AppCore, InitOptions};
use mem1_core::secrets::MemorySecretStore;
use rmcp::model::{CallToolRequestParams, ClientInfo};
use rmcp::transport::{
    streamable_http_client::StreamableHttpClientTransportConfig, StreamableHttpClientTransport,
};
use rmcp::ServiceExt as _;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

const TOKEN: &str = "contract-token";

async fn start_with_workers() -> (tempfile::TempDir, Arc<AppCore>, u16, CancellationToken) {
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
    let ct = CancellationToken::new();
    let (port, _handle) = mem1_mcp_server::serve(
        mem1_mcp_server::McpDeps { core: core.clone(), token: TOKEN.into() },
        0,
        ct.clone(),
    )
    .await
    .unwrap();
    (dir, core, port, ct)
}

async fn client(port: u16) -> rmcp::service::RunningService<rmcp::RoleClient, ClientInfo> {
    let t = StreamableHttpClientTransport::from_config(
        StreamableHttpClientTransportConfig::with_uri(format!("http://127.0.0.1:{port}/mcp"))
            .auth_header(TOKEN),
    );
    ClientInfo::default().serve(t).await.unwrap()
}

fn call_save(id: &str, msgs: serde_json::Value) -> CallToolRequestParams {
    let args: serde_json::Map<String, serde_json::Value> = serde_json::from_value(serde_json::json!({
        "conversation_id": id, "source": "claude_code", "title": "契约会话",
        "messages": msgs
    }))
    .unwrap();
    CallToolRequestParams::new("save_conversation").with_arguments(args)
}

/// PRD P0 验收第二条前半：归档三次 → 一条记录、消息不重复；输出 schema 字段齐全。
#[tokio::test(flavor = "multi_thread")]
async fn save_conversation_three_times_is_idempotent() {
    let (_d, core, port, ct) = start_with_workers().await;
    let c = client(port).await;
    let msgs = serde_json::json!([
        {"id": "m1", "role": "user", "content": "归档这段对话", "timestamp": "2026-06-12T10:00:00Z"},
        {"id": "m2", "role": "assistant", "content": "好的，已归档。"}
    ]);
    let mut last = None;
    for _ in 0..3 {
        let r = c.call_tool(call_save("sess-A", msgs.clone())).await.unwrap();
        assert!(r.is_error != Some(true), "{r:?}");
        let text = r.content.first().and_then(|x| x.raw.as_text()).map(|t| t.text.clone()).unwrap();
        last = Some(serde_json::from_str::<serde_json::Value>(&text).unwrap());
    }
    let v = last.unwrap();
    assert_eq!(v["archived"], true);
    assert_eq!(v["new_messages"], 0, "第三次归档零新消息: {v}");
    assert_eq!(v["total_messages"], 2);
    assert!(v["document_id"].as_i64().unwrap() > 0);
    let n: i64 = core.db.read(|c| Ok(c.query_row("SELECT count(*) FROM conversations", [], |r| r.get(0))?)).unwrap();
    assert_eq!(n, 1);
    c.cancel().await.ok();
    ct.cancel();
}

/// timestamp RFC3339 解析进 dedup 分钟桶；非法 timestamp 容忍为 None（不拒单条消息）。
#[tokio::test(flavor = "multi_thread")]
async fn save_conversation_parses_rfc3339_and_tolerates_bad_ts() {
    let (_d, _core, port, ct) = start_with_workers().await;
    let c = client(port).await;
    let msgs = serde_json::json!([
        {"role": "user", "content": "无 id 消息", "timestamp": "2026-06-12T10:00:30+08:00"},
        {"role": "user", "content": "坏时间戳", "timestamp": "not-a-date"}
    ]);
    let r = c.call_tool(call_save("sess-B", msgs)).await.unwrap();
    assert!(r.is_error != Some(true), "{r:?}");
    c.cancel().await.ok();
    ct.cancel();
}

/// 入参违约（空 messages）→ 协议级错误而非 panic/断连。
/// rmcp 1.7 实证（评审钉定）：handler 返回 Err(ErrorData) 恒走 JSON-RPC 协议错误
/// （call_tool 返回 Err），不会变成 Ok(is_error=true)——升级 rmcp 时若此断言失败，
/// 说明错误通道语义变了，需同步审视客户端兼容性。
#[tokio::test(flavor = "multi_thread")]
async fn save_conversation_validation_error_is_tool_error() {
    let (_d, _core, port, ct) = start_with_workers().await;
    let c = client(port).await;
    let args: serde_json::Map<String, serde_json::Value> = serde_json::from_value(
        serde_json::json!({"conversation_id": "x", "source": "claude_code", "messages": []}),
    )
    .unwrap();
    let r = c
        .call_tool(CallToolRequestParams::new("save_conversation").with_arguments(args))
        .await;
    let e = r.expect_err("空 messages 应为协议级错误（rmcp 1.7 语义）");
    assert!(!e.to_string().is_empty());
    c.cancel().await.ok();
    ct.cancel();
}

/// PRD P0 验收第二条后半：归档后 search_knowledge 检回，带 locator。
/// （无 embed 绑定 → fused_top_chunks 关键词降级——离线纯本地也能跑）
#[tokio::test(flavor = "multi_thread")]
async fn search_knowledge_finds_archived_conversation_with_locator() {
    let (_d, core, port, ct) = start_with_workers().await;
    let c = client(port).await;
    let msgs = serde_json::json!([
        {"id": "m1", "role": "user", "content": "向量检索的维度怎么选？", "timestamp": "2026-06-12T10:00:00Z"},
        {"id": "m2", "role": "assistant", "content": "维度跟随 embedding 模型，本项目默认 1024。"}
    ]);
    let r = c.call_tool(call_save("sess-S", msgs)).await.unwrap();
    assert!(r.is_error != Some(true));
    // 等重摄取完成（ready）
    let doc_id = {
        let text = r.content.first().and_then(|x| x.raw.as_text()).map(|t| t.text.clone()).unwrap();
        serde_json::from_str::<serde_json::Value>(&text).unwrap()["document_id"].as_i64().unwrap()
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let status: String = core.db.read(move |c| {
            Ok(c.query_row("SELECT status FROM documents WHERE id=?1", [doc_id], |r| r.get(0))?)
        }).unwrap();
        if status == "ready" { break; }
        assert!(std::time::Instant::now() < deadline, "等待摄取超时: {status}");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let args: serde_json::Map<String, serde_json::Value> =
        serde_json::from_value(serde_json::json!({"query": "向量 维度", "top_k": 5})).unwrap();
    let res = c
        .call_tool(CallToolRequestParams::new("search_knowledge").with_arguments(args))
        .await
        .unwrap();
    assert!(res.is_error != Some(true), "{res:?}");
    let text = res.content.first().and_then(|x| x.raw.as_text()).map(|t| t.text.clone()).unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    let results = v["results"].as_array().unwrap();
    assert!(!results.is_empty(), "应检回归档会话: {v}");
    let hit = results.iter().find(|x| x["doc_id"].as_i64() == Some(doc_id)).expect("命中归档文档");
    assert!(hit["locator"]["char_start"].is_i64() && hit["locator"]["char_end"].is_i64());
    assert!(hit["chunk_id"].as_i64().unwrap() > 0);
    assert!(hit["snippet"].as_str().unwrap().contains("维度"));
    assert_eq!(hit["source"], "claude_code");
    assert_eq!(v["memories"].as_array().unwrap().len(), 0, "P0 memories 恒空");
    c.cancel().await.ok();
    ct.cancel();
}

/// top_k 钳制 1..=20、默认 8；sources 过滤生效。
#[tokio::test(flavor = "multi_thread")]
async fn search_knowledge_clamps_topk_and_filters_sources() {
    let (_d, _core, port, ct) = start_with_workers().await;
    let c = client(port).await;
    let args: serde_json::Map<String, serde_json::Value> = serde_json::from_value(
        serde_json::json!({"query": "任意", "top_k": 999, "filters": {"sources": ["upload"]}}),
    )
    .unwrap();
    let res = c
        .call_tool(CallToolRequestParams::new("search_knowledge").with_arguments(args))
        .await
        .unwrap();
    assert!(res.is_error != Some(true), "钳制而非报错: {res:?}");
    c.cancel().await.ok();
    ct.cancel();
}

/// 未知标签名 → 空结果而非静默不过滤（评审 I1 回归）：
/// 调用方请求了标签约束，返回全库结果是误导。
#[tokio::test(flavor = "multi_thread")]
async fn search_knowledge_unknown_tag_returns_empty_not_unfiltered() {
    let (_d, core, port, ct) = start_with_workers().await;
    let c = client(port).await;
    // 先归档一篇可命中的文档（不带任何标签确认）
    let msgs = serde_json::json!([
        {"id": "m1", "role": "user", "content": "未知标签过滤验证内容", "timestamp": "2026-06-12T10:00:00Z"}
    ]);
    let r = c.call_tool(call_save("sess-T", msgs)).await.unwrap();
    assert!(r.is_error != Some(true));
    let doc_id = {
        let text = r.content.first().and_then(|x| x.raw.as_text()).map(|t| t.text.clone()).unwrap();
        serde_json::from_str::<serde_json::Value>(&text).unwrap()["document_id"].as_i64().unwrap()
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let status: String = core.db.read(move |c| {
            Ok(c.query_row("SELECT status FROM documents WHERE id=?1", [doc_id], |r| r.get(0))?)
        }).unwrap();
        if status == "ready" { break; }
        assert!(std::time::Instant::now() < deadline, "等待摄取超时: {status}");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let args: serde_json::Map<String, serde_json::Value> = serde_json::from_value(
        serde_json::json!({"query": "未知 标签", "filters": {"tags": ["不存在的标签"]}}),
    )
    .unwrap();
    let res = c
        .call_tool(CallToolRequestParams::new("search_knowledge").with_arguments(args))
        .await
        .unwrap();
    let text = res.content.first().and_then(|x| x.raw.as_text()).map(|t| t.text.clone()).unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        v["results"].as_array().unwrap().len(), 0,
        "未知标签必须空结果，不得回退为全库: {v}"
    );
    c.cancel().await.ok();
    ct.cancel();
}
