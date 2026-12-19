use super::*;
use alan_service_manager::ConnectionStoreBindings;

fn headers(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

#[test]
fn all_four_protocols_map_to_their_adapter_and_canonical_driver() {
    for (protocol, provider, driver) in [
        (
            "openai_chat",
            LlmProvider::OpenAiChatCompletionsCompatible,
            "openai_chat",
        ),
        (
            "openai_responses",
            LlmProvider::OpenAiResponses,
            "openai_responses",
        ),
        (
            "anthropic_messages",
            LlmProvider::AnthropicMessages,
            "anthropic_messages",
        ),
        (
            "gemini_generate_content",
            LlmProvider::GoogleGeminiGenerateContent,
            "gemini_generate_content",
        ),
    ] {
        let endpoint = CustomEndpoint::new(
            protocol,
            "https://api.example.com/v1/",
            " m1 ",
            BTreeMap::new(),
            false,
        )
        .unwrap();
        assert_eq!(endpoint.provider, provider);
        let settings = endpoint.settings().unwrap();
        assert_eq!(settings["driver"], driver);
        assert_eq!(settings["base_url"], "https://api.example.com/v1");
        assert_eq!(settings["model"], "m1");
        assert!(!settings.contains_key("auth_mode"));
        assert!(!settings.contains_key("custom_headers"));
    }
    assert!(parse_protocol("carrier_pigeon").is_err());
}

#[test]
fn custom_headers_are_stored_as_json_and_auth_headers_are_rejected() {
    let parsed = parse_header_args(&["X-Org-Id: acme".into(), "X-Team:core".into()]).unwrap();
    let endpoint = CustomEndpoint::new(
        "openai_chat",
        "https://api.example.com/v1",
        "m",
        parsed,
        false,
    )
    .unwrap();
    let stored = &endpoint.settings().unwrap()["custom_headers"];
    assert_eq!(
        serde_json::from_str::<BTreeMap<String, String>>(stored).unwrap(),
        headers(&[("X-Org-Id", "acme"), ("X-Team", "core")])
    );

    for forbidden in [
        "Authorization: Bearer x",
        "x-api-key:k",
        "X-Goog-Api-Key: k",
        "Proxy-Authorization: x",
        "Cookie: a=b",
    ] {
        let error = parse_header_args(&[forbidden.into()]).unwrap_err();
        assert!(format!("{error:#}").contains("forbidden"), "{forbidden}");
    }
    assert!(parse_header_args(&["missing-colon".into()]).is_err());
    assert!(parse_header_list("A:1, B:2").unwrap().len() == 2);
    assert!(parse_header_list("  ").unwrap().is_empty());
}

#[test]
fn no_auth_is_explicit_for_openai_and_refused_for_other_protocols() {
    let endpoint = CustomEndpoint::new(
        "openai_chat",
        "http://llm.internal:8000/v1",
        "m",
        BTreeMap::new(),
        true,
    )
    .unwrap();
    assert_eq!(endpoint.settings().unwrap()["auth_mode"], "none");
    assert!(endpoint.may_omit_key());

    for protocol in ["anthropic_messages", "gemini_generate_content"] {
        assert!(
            CustomEndpoint::new(
                protocol,
                "http://localhost:1/v1",
                "m",
                BTreeMap::new(),
                true
            )
            .is_err()
        );
    }
}

#[test]
fn loopback_openai_endpoints_may_omit_the_key_but_remote_ones_may_not() {
    let make = |protocol, url| CustomEndpoint::new(protocol, url, "m", BTreeMap::new(), false);
    assert!(
        make("openai_chat", "http://localhost:11434/v1")
            .unwrap()
            .may_omit_key()
    );
    assert!(
        make("openai_responses", "http://127.0.0.1:8000/v1")
            .unwrap()
            .may_omit_key()
    );
    assert!(
        !make("openai_chat", "https://api.example.com/v1")
            .unwrap()
            .may_omit_key()
    );
    assert!(
        !make("anthropic_messages", "http://localhost:9/v1")
            .unwrap()
            .may_omit_key()
    );
}

#[test]
fn base_urls_are_validated_and_plain_http_remote_hosts_warn() {
    assert!(normalize_base_url("ftp://example.com").is_err());
    assert!(normalize_base_url("https://user:pw@example.com/v1").is_err());
    assert!(normalize_base_url("not a url").is_err());
    assert!(insecure_http_warning("http://api.example.com/v1").is_some());
    assert!(insecure_http_warning("https://api.example.com/v1").is_none());
    assert!(insecure_http_warning("http://localhost:11434/v1").is_none());
    assert!(insecure_http_warning("http://[::1]:8080/v1").is_none());
}

#[test]
fn account_ids_come_from_the_host_and_are_deduplicated() {
    assert_eq!(
        host_derived_id("https://api.example.com/v1"),
        "api-example-com"
    );
    assert_eq!(
        host_derived_id("http://localhost:11434/v1"),
        "localhost-11434"
    );
    assert_eq!(host_derived_id("http://[::1]:8080"), "1-8080");

    let mut connections = ConnectionsFile::default();
    assert_eq!(
        available_profile_id(&connections, "https://api.example.com/v1"),
        "api-example-com"
    );
    let endpoint = CustomEndpoint::new(
        "openai_chat",
        "https://api.example.com/v1",
        "m",
        BTreeMap::new(),
        false,
    )
    .unwrap();
    let now = chrono::Utc::now();
    connections.profiles.insert(
        "api-example-com".into(),
        ConnectionProfile {
            provider: endpoint.provider,
            label: None,
            credential_id: None,
            created_at: now,
            updated_at: now,
            source: "custom".into(),
            settings: endpoint.settings().unwrap(),
        },
    );
    assert_eq!(
        available_profile_id(&connections, "https://api.example.com/v1"),
        "api-example-com-main"
    );
}

#[tokio::test]
async fn saved_no_auth_endpoint_round_trips_through_the_connection_store() {
    let temp = tempfile::tempdir().unwrap();
    let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    let endpoint = CustomEndpoint::new(
        "openai_chat",
        "http://localhost:11434/v1",
        "llama3",
        headers(&[("X-Org-Id", "acme")]),
        true,
    )
    .unwrap();
    let metadata = connection_metadata_at(&bindings).await.unwrap();
    let model = persist_profile_with(
        metadata,
        "localhost-11434",
        endpoint.provider,
        None,
        None,
        endpoint.settings().unwrap(),
        true,
        ProfileExtras {
            source: Some("custom".into()),
            label: Some("Local Ollama".into()),
        },
    )
    .await
    .unwrap();
    assert_eq!(model.as_deref(), Some("llama3"));

    let saved = bindings
        .inspect()
        .unwrap()
        .read_metadata()
        .unwrap()
        .unwrap();
    assert_eq!(saved.default_profile.as_deref(), Some("localhost-11434"));
    let profile = &saved.profiles["localhost-11434"];
    assert_eq!(profile.source, "custom");
    assert_eq!(profile.label.as_deref(), Some("Local Ollama"));
    assert!(profile.credential_id.is_none());
    assert_eq!(profile.settings["driver"], "openai_chat");
    assert_eq!(profile.settings["auth_mode"], "none");

    let line = profile_list_line("localhost-11434", profile, true);
    assert_eq!(
        line,
        "localhost-11434 | provider=openai_chat_completions_compatible | driver=openai_chat \
         | endpoint=http://localhost:11434/v1 | credential=none | default"
    );
}

#[test]
fn connection_list_shows_endpoint_without_credentials_and_distinguishes_unset() {
    let now = chrono::Utc::now();
    let profile = |credential: Option<&str>, url: &str| ConnectionProfile {
        provider: LlmProvider::AnthropicMessages,
        label: None,
        credential_id: credential.map(Into::into),
        created_at: now,
        updated_at: now,
        source: "custom".into(),
        settings: BTreeMap::from([
            ("driver".into(), "anthropic_messages".into()),
            ("base_url".into(), url.into()),
        ]),
    };
    assert_eq!(
        profile_list_line(
            "claude",
            &profile(
                Some("claude"),
                "https://proxy.example.com/v1?api_key=SECRET"
            ),
            false
        ),
        "claude | provider=anthropic_messages | driver=anthropic_messages \
         | endpoint=https://proxy.example.com/v1 | credential=configured"
    );
    assert!(
        profile_list_line("claude", &profile(None, "https://p.example.com"), false)
            .ends_with("credential=unset")
    );
}
