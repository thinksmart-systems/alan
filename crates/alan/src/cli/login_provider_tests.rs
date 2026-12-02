use super::*;
use alan_auth::{AuthStorage, StoredOpencodeAuth};
use alan_service_manager::RoleTarget;
use chrono::DateTime;
use reqwest::Url;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

#[tokio::test]
async fn commandcode_browser_flow_returns_the_key_from_a_loopback_callback() {
    let (send_url, receive_url) = tokio::sync::oneshot::channel::<String>();
    let login = tokio::spawn(commandcode_browser_login(
        CommandCodeLoginConfig::default().with_ports(0, 1),
        false,
        |url, opened| {
            assert!(!opened);
            send_url.send(url.to_string()).unwrap();
        },
    ));
    let raw_url = match receive_url.await {
        Ok(url) => url,
        Err(_) => panic!(
            "Command Code callback listener did not start: {:?}",
            login.await.unwrap()
        ),
    };
    let url = Url::parse(&raw_url).unwrap();
    let params: BTreeMap<_, _> = url.query_pairs().into_owned().collect();
    let callback = Url::parse(&params["callback"]).unwrap();
    let callback_port = callback.port().unwrap();
    let response = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap()
        .post(format!("http://127.0.0.1:{callback_port}/callback"))
        .header("Origin", "https://commandcode.ai")
        .json(&json!({
            "state": params["state"], "apiKey": "callback-key",
            "userId": "test-user", "userName": "Test User", "keyName": "Alan"
        }))
        .send()
        .await
        .unwrap();
    assert!(response.status().is_success());
    assert_eq!(login.await.unwrap().unwrap().api_key, "callback-key");
}

fn bindings(root: &std::path::Path) -> ConnectionStoreBindings {
    ConnectionStoreBindings::new(root.join("connections.toml")).unwrap()
}

#[tokio::test]
async fn opencode_profiles_publish_independent_managed_grants_and_clean_up_a_lost_commit() {
    let temp = tempfile::tempdir().unwrap();
    let bindings = bindings(temp.path());
    let auth_path = temp.path().join("auth.json");
    let storage = AuthStorage::new(auth_path.clone()).unwrap();
    let config = OpenCodeAuthConfig::with_storage_path(auth_path);

    let mut credential_ids = Vec::new();
    for (preset, model, base) in [
        ("opencode_go", "kimi-k3", "https://opencode.ai/zen/go/v1"),
        (
            "opencode_zen",
            "deepseek-v4.1-flash-free",
            "https://opencode.ai/zen/v1",
        ),
    ] {
        let login = ApiKeyLoginPreset::from_name(preset).unwrap();
        let flow = OpenCodeLogin::prepare_at(bindings.clone(), login, None, false, config.clone())
            .await
            .unwrap();
        let losing_flow =
            OpenCodeLogin::prepare_at(bindings.clone(), login, None, false, config.clone())
                .await
                .unwrap();
        assert_eq!(flow.profile, losing_flow.profile);
        assert_ne!(flow.credential_id, losing_flow.credential_id);
        let losing_id = losing_flow.credential_id.clone();
        for id in [&flow.credential_id, &losing_id] {
            storage.upsert_opencode_auth(id, stored_grant()).unwrap();
        }

        let (profile, saved_model) = flow.save().await.unwrap();
        assert_eq!(saved_model.as_deref(), Some(model));
        assert!(losing_flow.save().await.is_err());
        assert!(storage.opencode_auth(&losing_id).unwrap().is_none());

        let metadata = bindings
            .inspect()
            .unwrap()
            .read_metadata()
            .unwrap()
            .unwrap();
        let resolved = metadata.resolve_profile(Some(&profile)).unwrap();
        assert_eq!(resolved.provider, COMPATIBLE_PROVIDER);
        assert_eq!(resolved.credential_kind, CredentialKind::ManagedOauth);
        assert_eq!(resolved.settings["preset"], preset);
        assert_eq!(resolved.settings["driver"], "openai_chat");
        assert_eq!(resolved.settings["base_url"], base);
        let credential_id = resolved.credential_id.unwrap();
        assert_eq!(
            storage.opencode_auth(&credential_id).unwrap(),
            Some(stored_grant())
        );
        assert_eq!(metadata.default_profile.as_deref(), Some(profile.as_str()));
        credential_ids.push(credential_id);
    }
    assert_ne!(credential_ids[0], credential_ids[1]);
    assert_eq!(storage.load().unwrap().opencode_accounts.len(), 2);
}

#[tokio::test]
async fn opencode_device_reauthentication_preserves_existing_profile_settings() {
    let temp = tempfile::tempdir().unwrap();
    let bindings = bindings(temp.path());
    let auth_path = temp.path().join("auth.json");
    let storage = AuthStorage::new(auth_path.clone()).unwrap();
    let config = OpenCodeAuthConfig::with_storage_path(auth_path);

    for preset in ["opencode_go", "opencode_zen"] {
        let login = ApiKeyLoginPreset::from_name(preset).unwrap();
        let profile = format!("{preset}-work");
        let old_id = format!("{preset}-old");
        let mut settings = login.settings().unwrap();
        settings.insert("model".into(), "custom-model".into());
        settings.insert("base_url".into(), "https://opencode.ai/custom/v1".into());
        storage
            .upsert_opencode_auth(&old_id, stored_grant())
            .unwrap();
        persist_profile(
            connection_metadata_at(&bindings).await.unwrap(),
            &profile,
            COMPATIBLE_PROVIDER,
            Some(&old_id),
            None,
            settings.clone(),
            true,
        )
        .await
        .unwrap();
        let (_, mut metadata) = connection_metadata_at(&bindings).await.unwrap();
        metadata.default_profile = None;
        metadata.save_to_path(&bindings.metadata_path).unwrap();

        let flow = OpenCodeLogin::prepare_at(
            bindings.clone(),
            login,
            Some(&profile),
            true,
            config.clone(),
        )
        .await
        .unwrap();
        let new_id = flow.credential_id.clone();
        let grant = StoredOpencodeAuth {
            access_token: "replacement-access".into(),
            ..stored_grant()
        };
        storage
            .upsert_opencode_auth(&new_id, grant.clone())
            .unwrap();
        let (saved_profile, saved_model) = flow.save_with_default(false).await.unwrap();
        assert_eq!(saved_profile, profile);
        assert_eq!(saved_model.as_deref(), Some("custom-model"));

        let (_, metadata) = connection_metadata_at(&bindings).await.unwrap();
        assert_eq!(metadata.default_profile, None);
        let resolved = metadata.resolve_profile(Some(&profile)).unwrap();
        assert_eq!(resolved.settings, settings);
        assert_eq!(resolved.credential_kind, CredentialKind::ManagedOauth);
        assert_eq!(resolved.credential_id.as_deref(), Some(new_id.as_str()));
        assert_ne!(new_id, old_id);
        assert_eq!(storage.opencode_auth(&new_id).unwrap(), Some(grant));
    }
}

#[tokio::test]
async fn opencode_device_login_publishes_a_replacement_grant_after_logout() {
    let temp = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let console = format!("http://{}/console", listener.local_addr().unwrap());
    let verification_url = format!("{console}/device");
    let server = tokio::spawn(async move {
        for (path, response) in [
            (
                "/console/auth/device/code",
                json!({
                    "device_code": "device-test", "user_code": "TEST-CODE",
                    "verification_uri": verification_url, "interval": 1, "expires_in": 20
                }),
            ),
            (
                "/console/auth/device/token",
                json!({
                    "access_token": "access-test", "refresh_token": "refresh-test",
                    "expires_in": 3600, "org_id": "test-org"
                }),
            ),
        ] {
            let (stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            assert_eq!(line, format!("POST {path} HTTP/1.1\r\n"));
            let mut length = 0;
            loop {
                line.clear();
                assert_ne!(reader.read_line(&mut line).await.unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            reader.read_exact(&mut vec![0; length]).await.unwrap();
            let body = response.to_string();
            reader.get_mut().write_all(format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ).as_bytes()).await.unwrap();
        }
    });
    let auth_path = temp.path().join("auth.json");
    let storage = AuthStorage::new(auth_path.clone()).unwrap();
    let bindings = bindings(temp.path());
    let login = ApiKeyLoginPreset::from_name("opencode_go").unwrap();
    let profile = "device-work";
    let old_id = "old-grant";
    let mut settings = login.settings().unwrap();
    settings.insert("model".into(), "custom-model".into());
    settings.insert("base_url".into(), "https://opencode.ai/custom/v1".into());
    persist_profile(
        connection_metadata_at(&bindings).await.unwrap(),
        profile,
        COMPATIBLE_PROVIDER,
        Some(old_id),
        None,
        settings.clone(),
        false,
    )
    .await
    .unwrap();
    storage
        .upsert_opencode_auth(old_id, stored_grant())
        .unwrap();
    let config = OpenCodeAuthConfig::with_storage_path(auth_path).with_console_url(console);
    let old_manager = OpenCodeAuthManager::with_credential_id(config.clone(), old_id).unwrap();
    assert!(old_manager.logout().await.unwrap());
    assert!(storage.opencode_auth(old_id).unwrap().is_none());

    let flow = OpenCodeLogin::prepare_at(bindings.clone(), login, Some(profile), true, config)
        .await
        .unwrap();
    let id = flow.reauthenticate(false).await.unwrap();
    let auth = storage.opencode_auth(&id).unwrap().unwrap();
    assert_eq!(auth.access_token, "access-test");
    assert_eq!(auth.org_id.as_deref(), Some("test-org"));
    assert!(storage.opencode_auth(old_id).unwrap().is_none());
    let (_, metadata) = connection_metadata_at(&bindings).await.unwrap();
    let resolved = metadata.resolve_profile(Some(profile)).unwrap();
    assert_eq!(resolved.credential_id.as_deref(), Some(id.as_str()));
    assert_eq!(resolved.credential_kind, CredentialKind::ManagedOauth);
    assert_eq!(resolved.settings, settings);
    server.await.unwrap();
}

#[tokio::test]
async fn typesafe_fills_empty_system1_and_replaces_an_existing_binding_only_on_request() {
    let temp = tempfile::tempdir().unwrap();
    let store = RoutingStore::from_bindings(bindings(temp.path())).unwrap();
    for profile in ["typesafe-main", "typesafe-other"] {
        let (shell, metadata) = connection_metadata_at(&store.bindings).await.unwrap();
        persist_profile(
            (shell, metadata),
            profile,
            LlmProvider::TypesafeEvaluation,
            Some(profile),
            None,
            BTreeMap::from([("model".into(), TYPESAFE_MODEL.into())]),
            false,
        )
        .await
        .unwrap();
    }

    assert!(bind_typesafe_system1(&store, "typesafe-main", None).unwrap());
    assert!(!bind_typesafe_system1(&store, "typesafe-other", None).unwrap());
    assert!(!bind_typesafe_system1(&store, "typesafe-other", Some(false)).unwrap());
    assert_eq!(
        store.read_roles().unwrap().system1,
        Some(RoleTarget {
            target: "accounts/typesafe-main/call/jev-1.13.0".into(),
            reasoning_effort: None,
        })
    );
    assert!(bind_typesafe_system1(&store, "typesafe-other", Some(true)).unwrap());
    assert_eq!(
        store.read_roles().unwrap().system1,
        Some(RoleTarget {
            target: "accounts/typesafe-other/call/jev-1.13.0".into(),
            reasoning_effort: None,
        })
    );

    // Scheme A: create calibrated_first fallback pool targeting [typesafe, existing].
    let first_msg = apply_typesafe_system1_action(
        &store,
        "typesafe-main",
        TypeSafeSystem1Action::CreateFallbackPool {
            fallback_account: "typesafe-other".into(),
            fallback_model: "jev-1.13.0".into(),
        },
    )
    .unwrap();
    assert!(first_msg.contains("system1-fallback"));
    assert_eq!(
        store.read_roles().unwrap().system1,
        Some(RoleTarget {
            target: "pools/system1-fallback".into(),
            reasoning_effort: None,
        })
    );
    let pool = store.read_pool("system1-fallback").unwrap().unwrap();
    assert_eq!(pool.strategy, "calibrated_first");
    assert!(pool.cross_model_fallback);
    assert_eq!(pool.candidates.len(), 2);
    assert_eq!(pool.candidates[0].account, "typesafe-main");
    assert_eq!(pool.candidates[1].account, "typesafe-other");

    let second_msg = apply_typesafe_system1_action(
        &store,
        "typesafe-other",
        TypeSafeSystem1Action::CreateFallbackPool {
            fallback_account: "typesafe-main".into(),
            fallback_model: "jev-1.13.0".into(),
        },
    )
    .unwrap();
    assert!(second_msg.contains("system1-fallback-2"));
    assert_eq!(
        store.read_roles().unwrap().system1,
        Some(RoleTarget {
            target: "pools/system1-fallback-2".into(),
            reasoning_effort: None,
        })
    );
}

fn stored_grant() -> StoredOpencodeAuth {
    StoredOpencodeAuth {
        access_token: "access-test".into(),
        refresh_token: "refresh-test".into(),
        expires_at: Some(
            DateTime::parse_from_rfc3339("2099-01-01T00:00:00Z")
                .unwrap()
                .into(),
        ),
        client_id: "opencode-cli".into(),
        console_url: "https://opencode.ai/console".into(),
        org_id: None,
        email: None,
        last_refresh_at: None,
    }
}
