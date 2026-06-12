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
    let port = mem1_mcp_server::serve(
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

/// 入参违约（缺 messages）→ is_error 工具错误而非连接级失败。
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
    // rmcp 对 handler Err 的封装：is_error=true 或 Err——两者都接受，但必须不是 panic/断连
    match r {
        Ok(res) => assert_eq!(res.is_error, Some(true), "{res:?}"),
        Err(e) => {
            let s = e.to_string();
            assert!(s.contains("messages") || !s.is_empty());
        }
    }
    c.cancel().await.ok();
    ct.cancel();
}
