use std::io;

use reqwest::StatusCode;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde::Deserialize;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::{CALLBACK_PATH, CommandCodeBrowserLoginSuccess};
use crate::browser::{LoopbackCallbackError, read_http_request_prefix};

const MAX_BODY_BYTES: usize = 16 * 1024;
const SUCCESS: &str = r#"{"success":true}"#;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CallbackFields {
    api_key: String,
    state: String,
    user_id: String,
    user_name: String,
    key_name: String,
}

impl CallbackFields {
    fn complete(&self) -> bool {
        [
            &self.api_key,
            &self.state,
            &self.user_id,
            &self.user_name,
            &self.key_name,
        ]
        .iter()
        .all(|field| !field.trim().is_empty())
    }
}

type CallbackResult = Result<CommandCodeBrowserLoginSuccess, LoopbackCallbackError>;

pub(super) async fn handle(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    expected_state: &str,
    origins: &[String],
) -> io::Result<Option<CallbackResult>> {
    let request = read_http_request_prefix(&mut stream).await?;
    let mut response = Response::new(origins);
    let Some((method, target, headers, body_start)) = request_parts(&request) else {
        return response
            .reject(&mut stream, StatusCode::BAD_REQUEST, "Invalid request")
            .await;
    };
    if let Some(value) = headers
        .get("access-control-request-headers")
        .and_then(|value| value.to_str().ok())
    {
        response.allowed_headers = value;
    }
    if let Some(origin) = headers.get("origin").and_then(|value| value.to_str().ok()) {
        response.origin = Some(origin);
        if !origins.iter().any(|allowed| allowed == origin) {
            return response
                .reject(&mut stream, StatusCode::FORBIDDEN, "Origin not allowed")
                .await;
        }
    } else if headers.contains_key("origin") {
        return response
            .reject(&mut stream, StatusCode::FORBIDDEN, "Origin not allowed")
            .await;
    }
    if method == "OPTIONS" {
        response
            .write(&mut stream, StatusCode::NO_CONTENT, "")
            .await?;
        return Ok(None);
    }
    if target.split('?').next() != Some(CALLBACK_PATH) {
        return response
            .reject(&mut stream, StatusCode::NOT_FOUND, "Not found")
            .await;
    }
    if method != "POST" {
        return response
            .reject(
                &mut stream,
                StatusCode::METHOD_NOT_ALLOWED,
                "Method not allowed",
            )
            .await;
    }
    let size = headers
        .get("content-length")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|_| !headers.contains_key("transfer-encoding"));
    let Some(size) = size else {
        return response
            .reject(
                &mut stream,
                StatusCode::BAD_REQUEST,
                "Invalid Content-Length",
            )
            .await;
    };
    if size > MAX_BODY_BYTES {
        return response
            .reject(
                &mut stream,
                StatusCode::PAYLOAD_TOO_LARGE,
                "Callback body too large",
            )
            .await;
    }
    let prefix = &request[body_start..];
    let mut body = vec![0; size];
    let prefix_len = prefix.len().min(size);
    body[..prefix_len].copy_from_slice(&prefix[..prefix_len]);
    stream.read_exact(&mut body[prefix_len..]).await?;
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&body) else {
        return response
            .reject(&mut stream, StatusCode::BAD_REQUEST, "Invalid JSON")
            .await;
    };
    if let Some(error) = value.get("error") {
        let Some(error) = error.as_str().filter(|error| !error.trim().is_empty()) else {
            return response
                .reject(
                    &mut stream,
                    StatusCode::BAD_REQUEST,
                    "Invalid callback error",
                )
                .await;
        };
        let description = value
            .get("error_description")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("Sign-in failed")
            .to_owned();
        response.write(&mut stream, StatusCode::OK, SUCCESS).await?;
        return Ok(Some(Err(LoopbackCallbackError::ProviderError {
            error: error.to_owned(),
            description,
        })));
    }
    let Ok(fields) = serde_json::from_value::<CallbackFields>(value) else {
        return response
            .reject(
                &mut stream,
                StatusCode::BAD_REQUEST,
                "Missing or invalid callback fields",
            )
            .await;
    };
    if !fields.complete() {
        return response
            .reject(
                &mut stream,
                StatusCode::BAD_REQUEST,
                "Missing or invalid callback fields",
            )
            .await;
    }
    if fields.state != expected_state {
        return response
            .reject(&mut stream, StatusCode::FORBIDDEN, "State mismatch")
            .await;
    }
    response.write(&mut stream, StatusCode::OK, SUCCESS).await?;
    Ok(Some(Ok(CommandCodeBrowserLoginSuccess {
        api_key: fields.api_key,
        user_id: fields.user_id,
        user_name: fields.user_name,
        key_name: fields.key_name,
    })))
}

fn request_parts(request: &[u8]) -> Option<(&str, &str, HeaderMap, usize)> {
    let end = request.windows(4).position(|bytes| bytes == b"\r\n\r\n")?;
    let mut lines = std::str::from_utf8(&request[..end]).ok()?.split("\r\n");
    let mut first = lines.next()?.split_ascii_whitespace();
    let method = first.next()?;
    let target = first.next()?;
    let mut headers = HeaderMap::new();
    for line in lines {
        let (name, value) = line.split_once(':')?;
        let name = HeaderName::from_bytes(name.as_bytes()).ok()?;
        let value = HeaderValue::from_str(value.trim()).ok()?;
        if headers.insert(name, value).is_some() {
            return None;
        }
    }
    Some((method, target, headers, end + 4))
}

struct Response<'a> {
    origin: Option<&'a str>,
    allowed_headers: &'a str,
}

impl<'a> Response<'a> {
    fn new(origins: &'a [String]) -> Self {
        Self {
            origin: origins.first().map(String::as_str),
            allowed_headers: "Content-Type",
        }
    }

    async fn reject(
        &self,
        stream: &mut (impl AsyncWrite + Unpin),
        status: StatusCode,
        error: &str,
    ) -> io::Result<Option<CallbackResult>> {
        let body = serde_json::json!({"success": false, "error": error});
        self.write(stream, status, &body.to_string()).await?;
        Ok(None)
    }

    async fn write(
        &self,
        stream: &mut (impl AsyncWrite + Unpin),
        status: StatusCode,
        body: &str,
    ) -> io::Result<()> {
        let origin = self
            .origin
            .and_then(|origin| HeaderValue::from_str(origin).ok());
        let cors_origin = origin
            .as_ref()
            .and_then(|value| value.to_str().ok())
            .map_or_else(String::new, |value| {
                format!("Access-Control-Allow-Origin: {value}\r\n")
            });
        let length = if status == StatusCode::NO_CONTENT {
            String::new()
        } else {
            format!("Content-Length: {}\r\n", body.len())
        };
        let response = format!(
            "HTTP/1.1 {status}\r\n{cors_origin}Access-Control-Allow-Methods: POST, OPTIONS\r\n\
             Access-Control-Allow-Headers: {}\r\nAccess-Control-Allow-Private-Network: true\r\n\
             Content-Type: application/json\r\n{length}Connection: close\r\n\r\n{body}",
            self.allowed_headers,
        );
        stream.write_all(response.as_bytes()).await
    }
}
