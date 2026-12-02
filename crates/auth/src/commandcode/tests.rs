use base64::Engine;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};

use super::*;
use crate::test_http::{listener, read_request, send_json};

const ALLOWED_ORIGIN: &str = "https://commandcode.ai";
const STATE: &str = "expected-state";

type Outcome = Option<std::result::Result<CommandCodeBrowserLoginSuccess, LoopbackCallbackError>>;

async fn handle(request: &str) -> (String, Outcome) {
    let (mut client, server) = duplex(4096);
    let origins = CommandCodeLoginConfig::default().allowed_origins;
    let exchange = async {
        client.write_all(request.as_bytes()).await.unwrap();
        let mut response = String::new();
        client.read_to_string(&mut response).await.unwrap();
        response
    };
    let (response, outcome) = tokio::join!(exchange, callback::handle(server, STATE, &origins));
    (response, outcome.unwrap())
}

fn post(headers: &str, body: Value) -> String {
    let body = body.to_string();
    format!(
        "POST /callback HTTP/1.1\r\nHost: localhost\r\n{headers}Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

fn valid_callback(state: &str) -> Value {
    json!({
        "apiKey": "test-key",
        "state": state,
        "userId": "test-user",
        "userName": "Müller",
        "keyName": "Alan"
    })
}

#[tokio::test]
async fn browser_url_encodes_callback_and_random_state_and_falls_back_to_a_free_port() {
    let occupied = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = occupied.local_addr().unwrap().port();
    let config =
        CommandCodeLoginConfig::with_base_urls("https://studio.example/", "https://api.example")
            .with_ports(port, 1);
    let pending = PendingCommandCodeBrowserLogin::start(config).await.unwrap();
    assert!(
        pending.authorize_url().starts_with(
            "https://studio.example/studio/auth/cli?callback=http%3A%2F%2Flocalhost%3A"
        )
    );
    let url = Url::parse(pending.authorize_url()).unwrap();
    let pairs: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
    let callback = Url::parse(&pairs["callback"]).unwrap();
    assert_eq!(callback.path(), "/callback");
    assert_ne!(callback.port(), Some(port));
    assert_eq!(
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(&pairs["state"])
            .unwrap()
            .len(),
        32,
    );
}

#[tokio::test]
async fn callback_preflight_and_success_include_browser_headers() {
    let request = format!(
        "OPTIONS /callback HTTP/1.1\r\nHost: localhost\r\nOrigin: {ALLOWED_ORIGIN}\r\n\
         Access-Control-Request-Headers: content-type, x-test\r\n\
         Access-Control-Request-Private-Network: true\r\n\r\n"
    );
    let (response, outcome) = handle(&request).await;
    assert!(response.starts_with("HTTP/1.1 204 "));
    assert!(response.contains(&format!(
        "Access-Control-Allow-Origin: {ALLOWED_ORIGIN}\r\n"
    )));
    assert!(response.contains("Access-Control-Allow-Methods: POST, OPTIONS\r\n"));
    assert!(response.contains("Access-Control-Allow-Headers: content-type, x-test\r\n"));
    assert!(response.contains("Access-Control-Allow-Private-Network: true\r\n"));
    assert!(response.contains("Content-Type: application/json\r\n"));
    assert!(response.ends_with("\r\n\r\n"));
    assert!(outcome.is_none());

    let (response, outcome) = handle(&post("", valid_callback(STATE))).await;
    assert!(response.starts_with("HTTP/1.1 200 "));
    assert!(response.contains(&format!(
        "Access-Control-Allow-Origin: {ALLOWED_ORIGIN}\r\n"
    )));
    assert!(response.contains("Access-Control-Allow-Headers: Content-Type\r\n"));
    assert!(response.ends_with(r#"{"success":true}"#));
    let success = outcome.unwrap().unwrap();
    assert_eq!(success.api_key, "test-key");
    assert_eq!(success.user_id, "test-user");
    assert_eq!(success.user_name, "Müller");
    assert_eq!(success.key_name, "Alan");
    assert!(!format!("{success:?}").contains("test-key"));
}

#[tokio::test]
async fn callback_rejects_untrusted_origin_and_wrong_state_without_finishing() {
    let (response, outcome) = handle(&post(
        "Origin: https://untrusted.example\r\n",
        valid_callback(STATE),
    ))
    .await;
    assert!(response.starts_with("HTTP/1.1 403 "));
    let (_, body) = response.split_once("\r\n\r\n").unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(body).unwrap(),
        json!({"success":false,"error":"Origin not allowed"}),
    );
    assert!(outcome.is_none());

    let (response, outcome) = handle(&post("", valid_callback("wrong-state"))).await;
    assert!(response.starts_with("HTTP/1.1 403 "));
    assert!(outcome.is_none());
}

#[tokio::test]
async fn callback_rejects_missing_fields_bad_method_path_and_oversized_body() {
    let mut incomplete = valid_callback(STATE);
    incomplete.as_object_mut().unwrap().remove("keyName");
    let (response, outcome) = handle(&post("", incomplete)).await;
    assert!(response.starts_with("HTTP/1.1 400 "));
    assert!(outcome.is_none());
    for (request, status) in [
        ("GET /callback HTTP/1.1\r\nHost: localhost\r\n\r\n", 405),
        ("POST /favicon.ico HTTP/1.1\r\nHost: localhost\r\n\r\n", 404),
        (
            "POST /callback HTTP/1.1\r\nHost: localhost\r\nContent-Length: 16385\r\n\r\n",
            413,
        ),
    ] {
        let (response, outcome) = handle(request).await;
        assert!(response.starts_with(&format!("HTTP/1.1 {status} ")));
        assert!(outcome.is_none());
    }
}

#[tokio::test]
async fn provider_denial_is_acknowledged_and_returned_as_a_typed_error() {
    let (response, outcome) = handle(&post(
        &format!("Origin: {ALLOWED_ORIGIN}\r\n"),
        json!({"error":"access_denied", "error_description":"User declined"}),
    ))
    .await;
    assert!(response.starts_with("HTTP/1.1 200 "));
    assert!(response.ends_with(r#"{"success":true}"#));
    assert!(matches!(
        outcome.unwrap(),
        Err(LoopbackCallbackError::ProviderError { error, description })
            if error == "access_denied" && description == "User declined"
    ));
}

#[tokio::test]
async fn browser_login_times_out() {
    let pending =
        PendingCommandCodeBrowserLogin::start(CommandCodeLoginConfig::default().with_ports(0, 0))
            .await
            .unwrap();
    let error = pending
        .wait_for_callback(Duration::from_millis(10))
        .await
        .unwrap_err();
    assert!(matches!(
        error.downcast_ref::<LoopbackCallbackError>(),
        Some(LoopbackCallbackError::TimedOut)
    ));
}

#[tokio::test]
async fn whoami_validates_the_bearer_and_rejects_non_success() {
    let (base, listener) = listener().await;
    let server = tokio::spawn(async move {
        for (key, status) in [("valid-key", "200 OK"), ("invalid-key", "401 Unauthorized")] {
            let (mut stream, _) = listener.accept().await.unwrap();
            let (headers, body) = read_request(&mut stream).await;
            assert!(headers.starts_with("GET /alpha/whoami HTTP/1.1\r\n"));
            assert!(
                headers
                    .to_ascii_lowercase()
                    .contains(&format!("authorization: bearer {key}\r\n"))
            );
            assert!(body.is_empty());
            send_json(&mut stream, status, json!({})).await;
        }
    });
    validate_commandcode_api_key("valid-key", Some(&base))
        .await
        .unwrap();
    let error = validate_commandcode_api_key("invalid-key", Some(&base))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("401"));
    server.await.unwrap();
}
