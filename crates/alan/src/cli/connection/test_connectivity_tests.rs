use super::*;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[test]
fn managed_opencode_probe_only_uses_open_code_or_loopback_endpoints() {
    for (base, expected) in [
        (
            "https://opencode.ai/zen/go/v1/",
            "https://opencode.ai/zen/go/v1/models",
        ),
        (
            "http://127.0.0.1:9010/v1",
            "http://127.0.0.1:9010/v1/models",
        ),
    ] {
        assert_eq!(opencode_models_url(base).unwrap().as_str(), expected);
    }
    for base in [
        "https://example.test/v1",
        "http://opencode.ai/v1",
        "https://opencode.ai:8443/v1",
        "https://user@opencode.ai/v1",
        "https://opencode.ai/v1?target=example.test",
    ] {
        assert!(opencode_models_url(base).is_err(), "{base}");
    }
}

#[test]
fn custom_endpoint_detection_matches_non_default_urls() {
    let mut config = Config::default();
    assert!(!is_custom_endpoint(LlmProvider::OpenAiResponses, &config));
    assert!(!is_custom_endpoint(
        LlmProvider::GoogleGeminiGenerateContent,
        &config
    ));
    config.openai_responses_base_url = "http://localhost:8000/v1".to_string();
    assert!(is_custom_endpoint(LlmProvider::OpenAiResponses, &config));
    config.google_gemini_generate_content_base_url =
        Some("https://gemini.proxy.example/v1beta".to_string());
    assert!(is_custom_endpoint(
        LlmProvider::GoogleGeminiGenerateContent,
        &config
    ));
}

#[test]
fn vertex_adc_catalog_url_resolves_global_empty_regional_and_base_override() {
    for location in ["global", "GLOBAL", " global ", "", "   "] {
        assert_eq!(
            vertex_adc_catalog_url(location, None).unwrap().as_str(),
            "https://us-central1-aiplatform.googleapis.com/v1beta1/publishers/google/models",
            "location={location:?}"
        );
    }

    assert_eq!(
        vertex_adc_catalog_url("us-central1", None)
            .unwrap()
            .as_str(),
        "https://us-central1-aiplatform.googleapis.com/v1beta1/publishers/google/models"
    );
    assert_eq!(
        vertex_adc_catalog_url("europe-west4", None)
            .unwrap()
            .as_str(),
        "https://europe-west4-aiplatform.googleapis.com/v1beta1/publishers/google/models"
    );

    for location in ["global", "", "europe-west4"] {
        assert_eq!(
            vertex_adc_catalog_url(location, Some("http://127.0.0.1:18080/"))
                .unwrap()
                .as_str(),
            "http://127.0.0.1:18080/v1beta1/publishers/google/models",
            "override location={location:?}"
        );
    }

    for invalid in ["us/evil", "us-central1?x=1", "us central1", "evil.example#"] {
        assert!(
            vertex_adc_catalog_url(invalid, None).is_err(),
            "expected invalid location rejection for {invalid:?}"
        );
        assert!(
            vertex_adc_catalog_url(invalid, Some("http://127.0.0.1:18080")).is_err(),
            "expected invalid location rejection with base_url for {invalid:?}"
        );
    }
}

#[derive(Debug, Clone)]
struct RecordedRequest {
    request_line: String,
    headers: BTreeMap<String, String>,
}

async fn spawn_probe_mock(
    status_line: &'static str,
) -> (
    String,
    Arc<Mutex<Vec<RecordedRequest>>>,
    tokio::task::JoinHandle<()>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let recorded_clone = recorded.clone();
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let recorded = recorded_clone.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 2048];
                while let Ok(read) = socket.read(&mut chunk).await {
                    if read == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..read]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() >= 16_384 {
                        break;
                    }
                }
                let raw = String::from_utf8_lossy(&buf);
                let mut lines = raw.split("\r\n");
                let request_line = lines.next().unwrap_or_default().to_string();
                let mut headers = BTreeMap::new();
                for line in lines {
                    if line.is_empty() {
                        break;
                    }
                    if let Some((name, value)) = line.split_once(':') {
                        headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
                    }
                }
                recorded.lock().unwrap().push(RecordedRequest {
                    request_line,
                    headers,
                });
                let body = r#"{"publisherModels":[]}"#;
                let response = format!(
                    "HTTP/1.1 {status_line}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });
    (format!("http://{addr}"), recorded, handle)
}

fn write_temp_google_auth(dir: &Path, credential_id: &str, token: &str) -> std::path::PathBuf {
    let auth_path = dir.join("auth.json");
    let mut store = alan_auth::AuthStore::default();
    store.upsert_google(
        credential_id,
        alan_auth::StoredGoogleAuth {
            refresh_token: "fake-refresh-token".to_string(),
            access_token: token.to_string(),
            expires_at: Some(chrono::Utc::now() + chrono::Duration::hours(1)),
            client_id: None,
            client_secret: None,
            token_uri: None,
            email: Some("test@example.invalid".to_string()),
            last_refresh_at: None,
        },
    );
    alan_auth::AuthStorage::new(auth_path.clone())
        .unwrap()
        .save(&store)
        .unwrap();
    auth_path
}

#[tokio::test]
async fn vertex_adc_connectivity_probe_sends_v1beta1_catalog_request_with_user_project_header() {
    let temp = tempfile::tempdir().unwrap();
    let token = "vertex-probe-secret-token";
    let auth_path = write_temp_google_auth(temp.path(), "vertex-test", token);

    let (ok_base, recorded, ok_handle) = spawn_probe_mock("200 OK").await;
    for location in ["global", "", "europe-west4"] {
        let config = Config {
            llm_provider: LlmProvider::GoogleGeminiGenerateContent,
            google_gemini_generate_content_project_id: Some("demo-gcp-project".to_string()),
            google_gemini_generate_content_location: location.to_string(),
            google_gemini_generate_content_base_url: Some(ok_base.clone()),
            ..Config::default()
        };

        verify_connection_connectivity_with_managed_auth(
            &auth_path,
            "vertex-main",
            LlmProvider::GoogleGeminiGenerateContent,
            Some("vertex-test"),
            &config,
        )
        .await
        .unwrap_or_else(|err| panic!("location={location:?} failed: {err:#}"));
    }
    let requests = recorded.lock().unwrap().clone();
    assert_eq!(requests.len(), 3);
    for req in &requests {
        assert_eq!(
            req.request_line,
            "GET /v1beta1/publishers/google/models HTTP/1.1"
        );
        assert_eq!(
            req.headers.get("authorization").map(String::as_str),
            Some("Bearer vertex-probe-secret-token")
        );
        assert_eq!(
            req.headers.get("x-goog-user-project").map(String::as_str),
            Some("demo-gcp-project")
        );
    }
    ok_handle.abort();

    for (status, expected_msg) in [
        ("401 Unauthorized", "authentication failed"),
        ("403 Forbidden", "authentication failed"),
        ("500 Internal Server Error", "connection test failed"),
    ] {
        let (err_base, _, err_handle) = spawn_probe_mock(status).await;
        let config = Config {
            llm_provider: LlmProvider::GoogleGeminiGenerateContent,
            google_gemini_generate_content_project_id: Some("demo-gcp-project".to_string()),
            google_gemini_generate_content_location: "global".to_string(),
            google_gemini_generate_content_base_url: Some(err_base),
            ..Config::default()
        };

        let err = verify_connection_connectivity_with_managed_auth(
            &auth_path,
            "vertex-main",
            LlmProvider::GoogleGeminiGenerateContent,
            Some("vertex-test"),
            &config,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(err.contains(expected_msg), "status={status}, err={err}");
        assert!(
            !err.contains(token),
            "error must never leak access token: {err}"
        );
        err_handle.abort();
    }
}
