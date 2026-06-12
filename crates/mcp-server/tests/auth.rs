use mem1_core::app::{AppCore, InitOptions};
use mem1_core::secrets::MemorySecretStore;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

async fn start() -> (tempfile::TempDir, u16, CancellationToken) {
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let (core, _none) = AppCore::init(
        dir.path().join("data"),
        InitOptions { enable_logging: false, secrets: Some(secrets) },
    )
    .unwrap();
    let ct = CancellationToken::new();
    let (port, _handle) = mem1_mcp_server::serve(
        mem1_mcp_server::McpDeps { core, token: "tok-fixed-for-test".into() },
        0,
        ct.clone(),
    )
    .await
    .unwrap();
    (dir, port, ct)
}

fn init_body() -> serde_json::Value {
    serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": { "protocolVersion": "2025-03-26", "capabilities": {},
                    "clientInfo": {"name": "t", "version": "0"} }
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_token_401_bad_origin_403_good_passes() {
    let (_d, port, ct) = start().await;
    let url = format!("http://127.0.0.1:{port}/mcp");
    let http = reqwest::Client::new();

    // No token → 401
    let r = http
        .post(&url)
        .header("Accept", "application/json, text/event-stream")
        .json(&init_body())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401, "缺 token 应 401");

    // Good token + evil Origin → 403
    let r = http
        .post(&url)
        .header("Accept", "application/json, text/event-stream")
        .header("Authorization", "Bearer tok-fixed-for-test")
        .header("Origin", "http://evil.com")
        .json(&init_body())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403, "恶意 Origin 应 403");

    // Good token + localhost Origin → pass (not 401/403)
    let r = http
        .post(&url)
        .header("Accept", "application/json, text/event-stream")
        .header("Authorization", "Bearer tok-fixed-for-test")
        .header("Origin", "http://localhost:5173")
        .json(&init_body())
        .send()
        .await
        .unwrap();
    assert!(
        r.status() != 401 && r.status() != 403,
        "本地 Origin 应放行: {}",
        r.status()
    );

    // 端口冲突可见性：同端口再 serve → Err
    let dir2 = tempfile::tempdir().unwrap();
    let secrets2 = Arc::new(MemorySecretStore::default());
    let (core2, _n) = AppCore::init(
        dir2.path().join("data"),
        InitOptions { enable_logging: false, secrets: Some(secrets2) },
    )
    .unwrap();
    let err = mem1_mcp_server::serve(
        mem1_mcp_server::McpDeps { core: core2, token: "x".into() },
        port,
        CancellationToken::new(),
    )
    .await;
    assert!(err.is_err(), "端口占用必须显式失败");

    ct.cancel();
}

/// ct.cancel 后 server task 应在限时内优雅退出（健康回写依赖此契约）。
#[tokio::test(flavor = "multi_thread")]
async fn cancel_resolves_server_handle_gracefully() {
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let (core, _n) = AppCore::init(
        dir.path().join("data"),
        InitOptions { enable_logging: false, secrets: Some(secrets) },
    ).unwrap();
    let ct = CancellationToken::new();
    let (_port, handle) = mem1_mcp_server::serve(
        mem1_mcp_server::McpDeps { core, token: "t".into() }, 0, ct.clone(),
    ).await.unwrap();
    ct.cancel();
    let r = tokio::time::timeout(std::time::Duration::from_secs(5), handle).await;
    assert!(matches!(r, Ok(Ok(Ok(())))), "优雅退出应 resolve Ok: {r:?}");
}
