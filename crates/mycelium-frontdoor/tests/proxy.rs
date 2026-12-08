use axum::body::Bytes;
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use futures_util::StreamExt;
use mycelium_frontdoor::server;
use reqwest::Client;
use serde_json::json;
use std::{fs, time::Duration};
use tokio::net::TcpListener;
use tokio::time::sleep;

fn temp_path(label: &str) -> std::path::PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "mycelium-frontdoor-{label}-{}-{id}.json",
        std::process::id()
    ))
}

async fn wait_health(frontdoor: &std::net::SocketAddr, client: &Client) -> bool {
    for _ in 0..50 {
        if let Ok(response) = client
            .get(format!("http://127.0.0.1:{}/healthz", frontdoor.port()))
            .send()
            .await
        {
            if response.status().is_success() {
                return true;
            }
        }
        sleep(Duration::from_millis(50)).await;
    }
    false
}

async fn start_frontdoor(
    route_path: std::path::PathBuf,
    token_path: Option<std::path::PathBuf>,
) -> Result<(std::net::SocketAddr, tokio::task::JoinHandle<()>), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    drop(listener);
    let handle = tokio::spawn(async move {
        if let Err(error) = server::run(address, Some(route_path), token_path, 0).await {
            panic!("frontdoor exited: {error}");
        }
    });
    Ok((address, handle))
}

async fn start_frontdoor_tls(
    route_path: std::path::PathBuf,
    cert_path: std::path::PathBuf,
    key_path: std::path::PathBuf,
) -> Result<(std::net::SocketAddr, tokio::task::JoinHandle<()>), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    drop(listener);
    let handle = tokio::spawn(async move {
        if let Err(error) = server::run_with_tls(
            address,
            Some(route_path),
            None,
            0,
            Some(mycelium_ingress::ServerTls::new(cert_path, key_path)),
        )
        .await
        {
            panic!("frontdoor exited: {error}");
        }
    });
    Ok((address, handle))
}

#[tokio::test]
async fn routes_by_host_and_requires_auth() -> Result<(), Box<dyn std::error::Error>> {
    let upstream = TcpListener::bind("127.0.0.1:0").await?;
    let upstream_addr = upstream.local_addr()?;
    let upstream_handle = tokio::spawn(async move {
        axum::serve(
            upstream,
            Router::new().route("/hello", get(|| async { Json(json!({"backend": "ai"})) })),
        )
        .await
        .expect("upstream serve should succeed");
    });

    let token_path = temp_path("token");
    let token = "top-secret";
    fs::write(&token_path, token)?;

    let route_path = temp_path("routes");
    fs::write(
        &route_path,
        format!(
            r#"{{
              "routes": [
                {{
                  "name": "ai",
                  "hosts": ["ai.myc", "api.myc"],
                  "upstream": "http://127.0.0.1:{}",
                  "priority": 10
                }}
              ]
            }}"#,
            upstream_addr.port()
        ),
    )?;

    let (frontdoor_addr, frontdoor) =
        start_frontdoor(route_path.clone(), Some(token_path.clone())).await?;

    let client = Client::new();
    assert!(
        wait_health(&frontdoor_addr, &client).await,
        "frontdoor did not become healthy"
    );

    let denied = client
        .get(format!("http://127.0.0.1:{}/hello", frontdoor_addr.port()))
        .header("host", "ai.myc")
        .send()
        .await?;
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);

    let allowed = client
        .get(format!("http://127.0.0.1:{}/hello", frontdoor_addr.port()))
        .header("host", "ai.myc")
        .header("authorization", format!("Bearer {token}"))
        .send()
        .await?;
    assert_eq!(allowed.status(), StatusCode::OK);
    let backend: serde_json::Value = allowed.json().await?;
    assert_eq!(backend["backend"], json!("ai"));

    let missing = client
        .get(format!("http://127.0.0.1:{}/hello", frontdoor_addr.port()))
        .header("host", "no-route.myc")
        .header("authorization", format!("Bearer {token}"))
        .send()
        .await?;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);

    let bad = client
        .get(format!("http://127.0.0.1:{}/hello", frontdoor_addr.port()))
        .header("host", "ai.myc")
        .header("authorization", "Bearer wrong")
        .send()
        .await?;
    assert_eq!(bad.status(), StatusCode::UNAUTHORIZED);

    frontdoor.abort();
    upstream_handle.abort();
    let _ = fs::remove_file(token_path);
    let _ = fs::remove_file(route_path);
    Ok(())
}

#[tokio::test]
async fn health_reports_routes_and_auth() -> Result<(), Box<dyn std::error::Error>> {
    let route_path = temp_path("health");
    fs::write(
        &route_path,
        r#"{
          "routes": [
            {
              "name": "default",
              "hosts": ["*"],
              "upstream": "http://127.0.0.1:4000",
              "priority": 0
            }
          ]
        }"#,
    )?;

    let (addr, frontdoor) = start_frontdoor(route_path.clone(), None).await?;
    let client = Client::new();
    let health = loop {
        if let Ok(response) = client
            .get(format!("http://127.0.0.1:{}/healthz", addr.port()))
            .send()
            .await
        {
            if response.status().is_success() {
                break response.json::<serde_json::Value>().await?;
            }
        }
        sleep(Duration::from_millis(50)).await;
    };

    assert_eq!(health["ok"], json!(true));
    assert_eq!(health["routes"], json!(1));
    assert_eq!(health["auth_required"], json!(false));
    assert_eq!(health["tls"], json!(false));

    frontdoor.abort();
    let _ = fs::remove_file(route_path);
    Ok(())
}

#[tokio::test]
async fn refresh_keeps_previous_routes_on_bad_edit() -> Result<(), Box<dyn std::error::Error>> {
    let upstream = TcpListener::bind("127.0.0.1:0").await?;
    let upstream_addr = upstream.local_addr()?;
    let upstream_handle = tokio::spawn(async move {
        axum::serve(
            upstream,
            Router::new().route("/hello", get(|| async { Json(json!({"ok": true})) })),
        )
        .await
        .expect("upstream serve should succeed");
    });

    let route_path = temp_path("reload");
    fs::write(
        &route_path,
        format!(
            r#"{{"routes": [{{"name": "ai", "hosts": ["ai.myc"],
                "upstream": "http://127.0.0.1:{}"}}]}}"#,
            upstream_addr.port()
        ),
    )?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    drop(listener);
    let frontdoor = tokio::spawn(server::run(addr, Some(route_path.clone()), None, 1));

    let client = Client::new();
    assert!(wait_health(&addr, &client).await);

    sleep(Duration::from_millis(1100)).await;
    fs::write(&route_path, "not json")?;
    sleep(Duration::from_millis(1600)).await;

    let response = client
        .get(format!("http://127.0.0.1:{}/hello", addr.port()))
        .header("host", "ai.myc")
        .send()
        .await?;
    assert_eq!(response.status(), StatusCode::OK);

    frontdoor.abort();
    upstream_handle.abort();
    let _ = fs::remove_file(route_path);
    Ok(())
}

#[tokio::test]
async fn streams_upstream_chunks_without_buffering() -> Result<(), Box<dyn std::error::Error>> {
    let upstream = TcpListener::bind("127.0.0.1:0").await?;
    let upstream_addr = upstream.local_addr()?;
    let upstream_handle = tokio::spawn(async move {
        let app = Router::new().route(
            "/stream",
            get(|| async {
                let chunks = futures_util::stream::iter(vec![
                    Ok::<_, std::io::Error>(Bytes::from("first")),
                    Ok(Bytes::from("second")),
                ])
                .then(|chunk| async move {
                    if !chunk.as_ref().is_ok_and(|value| value == "first") {
                        sleep(Duration::from_millis(500)).await;
                    }
                    chunk
                });
                axum::body::Body::from_stream(chunks)
            }),
        );
        axum::serve(upstream, app).await.expect("upstream serve");
    });

    let route_path = temp_path("stream");
    fs::write(
        &route_path,
        format!(
            r#"{{"routes": [{{"name": "ai", "hosts": ["ai.myc"],
                "upstream": "http://127.0.0.1:{}"}}]}}"#,
            upstream_addr.port()
        ),
    )?;
    let (addr, frontdoor) = start_frontdoor(route_path.clone(), None).await?;
    let client = Client::new();
    assert!(wait_health(&addr, &client).await);

    let mut response = client
        .get(format!("http://127.0.0.1:{}/stream", addr.port()))
        .header("host", "ai.myc")
        .send()
        .await?;
    let first = tokio::time::timeout(Duration::from_millis(300), response.chunk()).await??;
    assert_eq!(first.as_deref(), Some(&b"first"[..]));

    frontdoor.abort();
    upstream_handle.abort();
    let _ = fs::remove_file(route_path);
    Ok(())
}

#[tokio::test]
async fn serves_https_and_reports_the_forwarded_proto() -> Result<(), Box<dyn std::error::Error>> {
    use axum::http::HeaderMap;
    use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair};

    let upstream = TcpListener::bind("127.0.0.1:0").await?;
    let upstream_addr = upstream.local_addr()?;
    let upstream_handle = tokio::spawn(async move {
        axum::serve(
            upstream,
            Router::new().route(
                "/proto",
                get(|headers: HeaderMap| async move {
                    Json(json!({
                        "proto": headers.get("x-forwarded-proto")
                            .and_then(|value| value.to_str().ok())
                    }))
                }),
            ),
        )
        .await
        .expect("upstream serve should succeed");
    });

    let mut ca_params = CertificateParams::new(vec!["frontdoor-test-ca".into()])?;
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca_key = KeyPair::generate()?;
    let ca = ca_params.self_signed(&ca_key)?;
    let leaf_key = KeyPair::generate()?;
    let leaf =
        CertificateParams::new(vec!["127.0.0.1".into()])?.signed_by(&leaf_key, &ca, &ca_key)?;

    let cert_path = temp_path("tls-cert").with_extension("pem");
    let key_path = temp_path("tls-key").with_extension("pem");
    fs::write(&cert_path, leaf.pem())?;
    fs::write(&key_path, leaf_key.serialize_pem())?;

    let route_path = temp_path("tls-routes");
    fs::write(
        &route_path,
        format!(
            r#"{{"routes": [{{"name": "ai", "hosts": ["ai.myc"],
                "upstream": "http://127.0.0.1:{}"}}]}}"#,
            upstream_addr.port()
        ),
    )?;

    let (addr, frontdoor) =
        start_frontdoor_tls(route_path.clone(), cert_path.clone(), key_path.clone()).await?;
    let client = Client::builder()
        .add_root_certificate(reqwest::Certificate::from_pem(ca.pem().as_bytes())?)
        .build()?;
    let base = format!("https://127.0.0.1:{}", addr.port());
    let health = loop {
        if let Ok(response) = client.get(format!("{base}/healthz")).send().await {
            if response.status().is_success() {
                break response.json::<serde_json::Value>().await?;
            }
        }
        sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(health["tls"], json!(true));

    let response = client
        .get(format!("{base}/proto"))
        .header("host", "ai.myc")
        .send()
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value = response.json().await?;
    assert_eq!(body["proto"], json!("https"));

    frontdoor.abort();
    upstream_handle.abort();
    let _ = fs::remove_file(cert_path);
    let _ = fs::remove_file(key_path);
    let _ = fs::remove_file(route_path);
    Ok(())
}

#[tokio::test]
async fn refuses_to_start_with_missing_inputs() {
    let address = "127.0.0.1:0".parse().unwrap();
    let missing_token = std::env::temp_dir().join("mycelium-frontdoor-missing-token");
    let result = server::run(address, None, Some(missing_token), 0).await;
    assert!(result.is_err());

    let missing_config = std::env::temp_dir().join("mycelium-frontdoor-missing-routes");
    let result = server::run(address, Some(missing_config), None, 0).await;
    assert!(result.is_err());
}

#[tokio::test]
async fn falls_back_to_a_discovered_local_service() -> Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::fs::PermissionsExt;

    let upstream = TcpListener::bind("127.0.0.1:0").await?;
    let upstream_addr = upstream.local_addr()?;
    let upstream_handle = tokio::spawn(async move {
        axum::serve(
            upstream,
            Router::new().route(
                "/hello",
                get(|| async { Json(json!({"backend": "discovered"})) }),
            ),
        )
        .await
        .expect("upstream serve should succeed");
    });

    let closed = TcpListener::bind("127.0.0.1:0").await?;
    let closed_port = closed.local_addr()?.port();
    drop(closed);

    let dir = temp_path("discovery").with_extension("d");
    fs::create_dir_all(&dir)?;
    let catalog = dir.join("catalog.json");
    let expires_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs()
        + 3600;
    fs::write(
        &catalog,
        format!(
            r#"{{"schema_version": 1, "observations":[{{
                "schema_version": 1,
                "service_id": "service/ai-local",
                "observed_at": 0,
                "expires_at": {expires_at},
                "provenance": {{"provider": "local", "observer": "local"}},
                "confidence": "strong",
                "value": {{
                    "kind": "ai",
                    "endpoints": ["http://127.0.0.1:{}"],
                    "attributes": {{"node_id": "local"}}
                }}
            }}]}}"#,
            upstream_addr.port()
        ),
    )?;
    let fake = dir.join("mycelium");
    fs::write(
        &fake,
        r#"#!/bin/sh
dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
case "$1" in
  node) printf '%s\n' '{"node":{"hello":{"node_id":"local"}}}' ;;
  services) cat "$dir/catalog.json" ;;
  *) exit 2 ;;
esac
"#,
    )?;
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755))?;

    let route_path = dir.join("routes.json");
    fs::write(
        &route_path,
        format!(
            r#"{{
              "mycelium_bin": "{}",
              "service_refresh_secs": 5,
              "routes": [{{
                "name": "ai",
                "hosts": ["ai.myc"],
                "upstream": "http://127.0.0.1:{}",
                "service_kind": "ai"
              }}]
            }}"#,
            fake.display(),
            closed_port
        ),
    )?;

    let (addr, frontdoor) = start_frontdoor(route_path, None).await?;
    let client = Client::new();
    assert!(wait_health(&addr, &client).await);
    let response = client
        .get(format!("http://127.0.0.1:{}/hello", addr.port()))
        .header("host", "ai.myc")
        .send()
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value = response.json().await?;
    assert_eq!(body["backend"], json!("discovered"));

    frontdoor.abort();
    upstream_handle.abort();
    let _ = fs::remove_dir_all(dir);
    Ok(())
}

#[tokio::test]
async fn route_proxy_uses_connect_and_preserves_host() -> Result<(), Box<dyn std::error::Error>> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let upstream = TcpListener::bind("127.0.0.1:0").await?;
    let upstream_addr = upstream.local_addr()?;
    let upstream_handle = tokio::spawn(async move {
        axum::serve(
            upstream,
            Router::new().route(
                "/hello",
                get(|headers: axum::http::HeaderMap| async move {
                    let host = headers
                        .get("host")
                        .and_then(|value| value.to_str().ok())
                        .unwrap_or_default()
                        .to_owned();
                    Json(json!({"host": host}))
                }),
            ),
        )
        .await
        .expect("upstream serve should succeed");
    });

    let proxy = TcpListener::bind("127.0.0.1:0").await?;
    let proxy_addr = proxy.local_addr()?;
    let proxy_handle = tokio::spawn(async move {
        while let Ok((mut client, _)) = proxy.accept().await {
            tokio::spawn(async move {
                let mut buffer = vec![0u8; 4096];
                let read = client.read(&mut buffer).await.unwrap_or(0);
                let text = String::from_utf8_lossy(&buffer[..read]);
                let request_line = text.lines().next().unwrap_or_default();
                let mut parts = request_line.split_whitespace();
                let method = parts.next().unwrap_or_default();
                let authority = parts.next().unwrap_or_default();
                let port = reqwest::Url::parse(authority)
                    .ok()
                    .and_then(|url| url.port_or_known_default())
                    .expect("proxy target port");
                let mut upstream = tokio::net::TcpStream::connect(("127.0.0.1", port))
                    .await
                    .expect("proxy upstream connect");
                if method == "CONNECT" {
                    client
                        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                        .await
                        .expect("proxy ack");
                } else {
                    upstream
                        .write_all(&buffer[..read])
                        .await
                        .expect("proxy forward request");
                }
                let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
            });
        }
    });

    let route_path = temp_path("route-proxy");
    fs::write(
        &route_path,
        format!(
            r#"{{
              "routes": [
                {{
                  "name": "notebooks-l7",
                  "hosts": ["notebooks.myc"],
                  "upstream": "http://notebooks.myc:{}",
                  "proxy": "http://127.0.0.1:{}",
                  "preserve_host": true
                }}
              ]
            }}"#,
            upstream_addr.port(),
            proxy_addr.port()
        ),
    )?;
    let (frontdoor_addr, frontdoor) = start_frontdoor(route_path.clone(), None).await?;
    let client = Client::new();
    assert!(wait_health(&frontdoor_addr, &client).await);
    let response = client
        .get(format!("http://127.0.0.1:{}/hello", frontdoor_addr.port()))
        .header("host", "notebooks.myc")
        .send()
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value = response.json().await?;
    assert_eq!(body["host"], json!("notebooks.myc"));

    frontdoor.abort();
    upstream_handle.abort();
    proxy_handle.abort();
    let _ = fs::remove_file(route_path);
    Ok(())
}

#[tokio::test]
async fn route_proxy_carries_websocket_upgrade() -> Result<(), Box<dyn std::error::Error>> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let upstream = TcpListener::bind("127.0.0.1:0").await?;
    let upstream_addr = upstream.local_addr()?;
    let upstream_handle = tokio::spawn(async move {
        let (mut socket, _) = upstream.accept().await.expect("ws upstream accept");
        let mut headers = Vec::new();
        let mut chunk = [0u8; 1024];
        while !headers.windows(4).any(|window| window == b"\r\n\r\n") {
            let read = socket.read(&mut chunk).await.expect("ws read headers");
            if read == 0 {
                return;
            }
            headers.extend_from_slice(&chunk[..read]);
        }
        socket
            .write_all(
                b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n",
            )
            .await
            .expect("ws 101");
        let read = socket.read(&mut chunk).await.expect("ws read frame");
        socket.write_all(&chunk[..read]).await.expect("ws echo");
    });

    let proxy = TcpListener::bind("127.0.0.1:0").await?;
    let proxy_addr = proxy.local_addr()?;
    let proxy_handle = tokio::spawn(async move {
        while let Ok((mut client, _)) = proxy.accept().await {
            tokio::spawn(async move {
                let mut buffer = vec![0u8; 4096];
                let read = client.read(&mut buffer).await.unwrap_or(0);
                let text = String::from_utf8_lossy(&buffer[..read]);
                let request_line = text.lines().next().unwrap_or_default().to_owned();
                let authority = request_line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or_default()
                    .to_owned();
                let port = authority
                    .rsplit_once(':')
                    .and_then(|(_, port)| port.parse::<u16>().ok())
                    .expect("proxy ws port");
                let mut upstream = tokio::net::TcpStream::connect(("127.0.0.1", port))
                    .await
                    .expect("proxy ws upstream");
                client
                    .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                    .await
                    .expect("proxy ws ack");
                let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
            });
        }
    });

    let route_path = temp_path("route-proxy-ws");
    fs::write(
        &route_path,
        format!(
            r#"{{
              "routes": [
                {{
                  "name": "notebooks-l7",
                  "hosts": ["notebooks.myc"],
                  "upstream": "http://notebooks.myc:{}",
                  "proxy": "http://127.0.0.1:{}",
                  "preserve_host": true
                }}
              ]
            }}"#,
            upstream_addr.port(),
            proxy_addr.port()
        ),
    )?;
    let (frontdoor_addr, frontdoor) = start_frontdoor(route_path.clone(), None).await?;
    let client = Client::new();
    assert!(wait_health(&frontdoor_addr, &client).await);

    let mut socket = tokio::net::TcpStream::connect(frontdoor_addr).await?;
    socket
        .write_all(
            b"GET /ws HTTP/1.1\r\nHost: notebooks.myc\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n",
        )
        .await?;
    let mut headers = Vec::new();
    let mut chunk = [0u8; 1024];
    while !headers.windows(4).any(|window| window == b"\r\n\r\n") {
        let read = socket.read(&mut chunk).await?;
        if read == 0 {
            return Err("frontdoor closed during ws handshake".into());
        }
        headers.extend_from_slice(&chunk[..read]);
    }
    assert!(String::from_utf8_lossy(&headers).starts_with("HTTP/1.1 101"));
    socket.write_all(b"ping").await?;
    let mut echo = [0u8; 4];
    socket.read_exact(&mut echo).await?;
    assert_eq!(&echo, b"ping");

    frontdoor.abort();
    upstream_handle.abort();
    proxy_handle.abort();
    let _ = fs::remove_file(route_path);
    Ok(())
}
