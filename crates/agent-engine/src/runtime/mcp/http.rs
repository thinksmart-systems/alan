//! Streamable HTTP MCP JSON-RPC 2.0 transport (application/json and SSE responses).

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use serde_json::Value;
use tokio::sync::Mutex;

use super::protocol::{JsonRpcNotification, JsonRpcRequest, JsonRpcResponse};
use super::transport::{McpHttpTransportConfig, McpTransport, validate_http_endpoint_url};

const MAX_JSON_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const MCP_SESSION_ID_HEADER: &str = "mcp-session-id";

/// Streamable HTTP JSON-RPC 2.0 client transport for MCP servers.
pub(crate) struct StreamableHttpMcpTransport {
    server_id: String,
    config: McpHttpTransportConfig,
    client: reqwest::Client,
    session_id: Mutex<Option<String>>,
    next_id: AtomicU64,
}

impl StreamableHttpMcpTransport {
    pub(crate) fn new(server_id: &str, config: McpHttpTransportConfig) -> Result<Self> {
        super::transport::validate_safe_http_headers(&config.headers, "MCP server")?;
        let _ = validate_http_endpoint_url(&config.url, "MCP server")?;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("failed to build HTTP client for MCP transport")?;
        Ok(Self {
            server_id: server_id.to_string(),
            config,
            client,
            session_id: Mutex::new(None),
            next_id: AtomicU64::new(1),
        })
    }

    async fn build_post(
        &self,
        timeout: Duration,
        body: Vec<u8>,
    ) -> Result<reqwest::RequestBuilder> {
        let mut builder = self
            .client
            .post(&self.config.url)
            .timeout(timeout)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header(
                reqwest::header::ACCEPT,
                "application/json, text/event-stream",
            )
            .body(body);
        for (name, value) in &self.config.headers {
            builder = builder.header(name.as_str(), value.as_str());
        }
        if let Some(session_id) = self.session_id.lock().await.as_deref() {
            builder = builder.header(MCP_SESSION_ID_HEADER, session_id);
        }
        Ok(builder)
    }

    async fn check_session(
        &self,
        headers: &reqwest::header::HeaderMap,
        initialize: bool,
    ) -> Result<()> {
        let mut values = headers.get_all(MCP_SESSION_ID_HEADER).iter();
        let Some(value) = values.next() else {
            return Ok(());
        };
        let id = value.to_str().context("invalid MCP session header")?;
        if id.is_empty()
            || id.len() > 4096
            || !id.bytes().all(|b| b.is_ascii_graphic())
            || values.next().is_some()
        {
            bail!("invalid MCP session header");
        }
        let mut current = self.session_id.lock().await;
        if initialize && current.is_none() {
            *current = Some(id.into());
        } else if current.as_deref() != Some(id) {
            bail!("MCP session changed");
        }
        Ok(())
    }

    async fn read_sse_response(
        &self,
        mut response: reqwest::Response,
        expected_id: u64,
        method: &str,
        timeout: Duration,
    ) -> Result<Value> {
        let mut remaining = MAX_JSON_RESPONSE_BYTES;
        let mut parser = alan_llm::SseEventParser::new();
        tokio::time::timeout(timeout, async {
            while let Some(chunk) = response.chunk().await.context("reading MCP event stream")? {
                remaining = remaining
                    .checked_sub(chunk.len())
                    .context("MCP event stream exceeded response limit")?;
                let events = parser.try_push(&chunk).with_context(|| {
                    format!("invalid SSE frame from MCP server `{}`", self.server_id)
                })?;
                for data in events {
                    let payload = data.trim();
                    if payload.is_empty() || payload == "[DONE]" {
                        continue;
                    }
                    let Ok(rpc) = serde_json::from_str::<JsonRpcResponse>(payload) else {
                        continue;
                    };
                    if rpc.id.as_ref().and_then(Value::as_u64) == Some(expected_id) {
                        return extract_rpc_outcome(&self.server_id, rpc);
                    }
                }
            }
            // A truncated MCP response must never complete an outstanding call.
            bail!(
                "MCP SSE stream ended without response to `{method}` on `{}`",
                self.server_id
            )
        })
        .await
        .map_err(|_| {
            anyhow!(
                "MCP SSE response timed out for `{method}` on `{}`",
                self.server_id
            )
        })?
    }

    async fn read_json_response(
        &self,
        mut response: reqwest::Response,
        expected_id: u64,
        method: &str,
    ) -> Result<Value> {
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if body.len() + chunk.len() > MAX_JSON_RESPONSE_BYTES {
                bail!(
                    "MCP HTTP response exceeded size limit for `{}`",
                    self.server_id
                );
            }
            body.extend_from_slice(&chunk);
        }
        let rpc: JsonRpcResponse = serde_json::from_slice(&body).with_context(|| {
            format!(
                "failed to decode MCP JSON-RPC response for `{method}` on `{}`",
                self.server_id
            )
        })?;
        if rpc.id.as_ref().and_then(Value::as_u64) != Some(expected_id) {
            bail!(
                "MCP HTTP response id mismatch on `{}` (expected {expected_id})",
                self.server_id
            );
        }
        extract_rpc_outcome(&self.server_id, rpc)
    }
}

#[async_trait]
impl McpTransport for StreamableHttpMcpTransport {
    async fn request(
        &self,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
    ) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let payload = serde_json::to_vec(&JsonRpcRequest {
            jsonrpc: "2.0",
            id,
            method: method.to_string(),
            params,
        })?;
        let response = self
            .build_post(timeout, payload)
            .await?
            .send()
            .await
            .with_context(|| {
                format!(
                    "failed sending MCP HTTP request `{method}` to `{}`",
                    self.server_id
                )
            })?;
        let status = response.status();
        if !status.is_success() {
            if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                let retry_after_secs = response
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|value| value.to_str().ok())
                    .and_then(alan_llm::parse_retry_after_secs);
                return Err(anyhow::Error::new(alan_llm::ProviderFailure {
                    kind: alan_llm::ProviderFailureKind::RateLimited,
                    http_status: Some(status.as_u16()),
                    retry_after_secs,
                    context_length_exceeded: false,
                })
                .context(format!(
                    "MCP HTTP server returned status {status} on `{method}`"
                )));
            }
            bail!("MCP HTTP server returned status {status} on `{method}`");
        }
        self.check_session(response.headers(), method == "initialize")
            .await?;
        let is_sse = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.to_ascii_lowercase().contains("text/event-stream"));
        if is_sse {
            self.read_sse_response(response, id, method, timeout).await
        } else {
            self.read_json_response(response, id, method).await
        }
    }

    async fn notify(&self, method: &str, params: Option<Value>, timeout: Duration) -> Result<()> {
        let payload = serde_json::to_vec(&JsonRpcNotification {
            jsonrpc: "2.0",
            method: method.to_string(),
            params,
        })?;
        let response = self
            .build_post(timeout, payload)
            .await?
            .send()
            .await
            .with_context(|| {
                format!(
                    "failed sending MCP HTTP notification `{method}` to `{}`",
                    self.server_id
                )
            })?;
        let status = response.status();
        if !status.is_success() {
            bail!("MCP HTTP notification `{method}` failed with status {status}");
        }
        self.check_session(response.headers(), false).await?;
        Ok(())
    }
}

fn extract_rpc_outcome(server_id: &str, rpc: JsonRpcResponse) -> Result<Value> {
    if let Some(error) = rpc.error {
        bail!(
            "MCP error {} on `{server_id}`: {}",
            error.code,
            error.message
        );
    }
    Ok(rpc.result.unwrap_or(Value::Null))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn session_binding_cannot_be_substituted_after_initialize() {
        let mut config = McpHttpTransportConfig {
            url: "http://localhost/mcp".into(),
            headers: Default::default(),
        };
        let transport = StreamableHttpMcpTransport::new("fixture", config.clone()).unwrap();
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(MCP_SESSION_ID_HEADER, "a".parse().unwrap());
        assert!(transport.check_session(&headers, false).await.is_err());
        transport.check_session(&headers, true).await.unwrap();
        transport.check_session(&headers, false).await.unwrap();
        headers.insert(MCP_SESSION_ID_HEADER, "b".parse().unwrap());
        assert!(transport.check_session(&headers, false).await.is_err());
        assert_eq!(transport.session_id.lock().await.as_deref(), Some("a"));
        config.headers.insert("Mcp-Session-Id".into(), "a".into());
        assert!(StreamableHttpMcpTransport::new("fixture", config).is_err());
    }

    async fn request_error(reply: String) -> anyhow::Error {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = socket.read(&mut buf).await;
            socket.write_all(reply.as_bytes()).await.unwrap();
        });

        let config = McpHttpTransportConfig {
            url: format!("http://{addr}/mcp"),
            headers: Default::default(),
        };
        let transport = StreamableHttpMcpTransport::new("fixture", config).unwrap();
        let err = transport
            .request("tools/call", None, Duration::from_secs(5))
            .await
            .expect_err("request should fail");
        server.await.unwrap();
        err
    }

    #[tokio::test]
    async fn mcp_requires_a_complete_event_before_returning_an_rpc_result() {
        let body = "data: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":true}\r\n";
        let err = request_error(format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )).await;
        assert!(
            err.to_string().contains("ended without response"),
            "{err:#}"
        );
    }

    #[tokio::test]
    async fn http_429_preserves_retry_after_header_for_rate_limit_backoff() {
        let reply = "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 120\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let err = request_error(reply.into()).await;
        let (dur, reason) =
            crate::retry::rate_limit_backoff(&err).expect("429 must classify as rate limit");
        assert_eq!(dur, Duration::from_secs(120));
        assert_eq!(reason, "provider_rate_limit");
    }
}
