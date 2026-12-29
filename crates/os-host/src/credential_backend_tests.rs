use super::*;
use crate::SecretStore;

#[test]
fn envelope_backend_encrypts_at_rest_detects_tampering_and_preserves_revoked_tombstones() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
    let key_bytes = [0x5au8; 32];
    let backend = Arc::new(
        EnvelopeCredentialBackend::from_raw_key(
            dir.path().to_path_buf(),
            &key_bytes,
            EnvelopeKeySource::SessionKeyFile,
        )
        .unwrap_or_else(|e| panic!("envelope backend: {e}")),
    );
    let store = SecretStore::with_backend(dir.path(), Arc::clone(&backend) as _)
        .unwrap_or_else(|e| panic!("secret store: {e}"));

    let report = store.trust_report();
    assert_eq!(report.backend_id, "secrets_enc");
    assert_eq!(report.trust_level, CredentialTrustLevel::SessionEnvelope);
    assert!(report.encrypted_at_rest);
    assert!(!report.shared_with_same_uid_session);

    let sentinel = "sk-envelope-secret-never-plaintext-998877";
    store
        .save("openrouter-main", sentinel)
        .unwrap_or_else(|e| panic!("save: {e}"));
    assert_eq!(
        store
            .load("openrouter-main")
            .unwrap_or_else(|e| panic!("load: {e}"))
            .as_deref(),
        Some(sentinel)
    );

    // Plaintext secret MUST NOT appear on disk in secrets.enc.
    let enc_path = backend
        .file_path()
        .unwrap_or_else(|e| panic!("enc_path: {e}"));
    let raw_on_disk =
        std::fs::read_to_string(&enc_path).unwrap_or_else(|e| panic!("read enc: {e}"));
    assert!(!raw_on_disk.contains(sentinel));
    assert!(!raw_on_disk.contains("openrouter-main"));
    assert!(!format!("{backend:?}").contains(sentinel));

    // Wrong key fails closed without leaking plaintext.
    let wrong_backend = Arc::new(
        EnvelopeCredentialBackend::from_raw_key(
            dir.path().to_path_buf(),
            &[0xa5u8; 32],
            EnvelopeKeySource::SessionKeyFile,
        )
        .unwrap_or_else(|e| panic!("wrong backend: {e}")),
    );
    let wrong_store = SecretStore::with_backend(dir.path(), wrong_backend)
        .unwrap_or_else(|e| panic!("wrong store: {e}"));
    assert!(wrong_store.load("openrouter-main").is_err());

    // Tampered header AAD (`key_source`) fails closed.
    let mut header_tampered: EncryptedEnvelopeDoc =
        serde_json::from_str(&raw_on_disk).unwrap_or_else(|e| panic!("parse header: {e}"));
    header_tampered.key_source = "hardware_sealed_key_file".to_string();
    std::fs::write(
        &enc_path,
        serde_json::to_vec(&header_tampered).unwrap_or_else(|e| panic!("encode header: {e}")),
    )
    .unwrap_or_else(|e| panic!("write header tampered: {e}"));
    assert!(store.load("openrouter-main").is_err());
    std::fs::write(&enc_path, &raw_on_disk).unwrap_or_else(|e| panic!("restore enc: {e}"));

    // Revoked tombstone persists across restarts and blocks legacy fallback.
    assert!(
        store
            .delete("openrouter-main")
            .unwrap_or_else(|e| panic!("delete: {e}"))
    );
    let restarted = SecretStore::with_backend_and_resolved_secret(
        dir.path(),
        Arc::clone(&backend) as _,
        "openrouter-main",
        "legacy-fallback-secret".into(),
    )
    .unwrap_or_else(|e| panic!("restarted store: {e}"));
    assert_eq!(
        restarted
            .load("openrouter-main")
            .unwrap_or_else(|e| panic!("load after revoke: {e}")),
        None
    );

    // Tampered ciphertext fails closed.
    let mut doc: EncryptedEnvelopeDoc = serde_json::from_str(
        &std::fs::read_to_string(&enc_path).unwrap_or_else(|e| panic!("read enc2: {e}")),
    )
    .unwrap_or_else(|e| panic!("parse doc: {e}"));
    let mut ct = BASE64
        .decode(doc.ciphertext_b64.as_bytes())
        .unwrap_or_else(|e| panic!("decode ct: {e}"));
    ct[0] ^= 0xff;
    doc.ciphertext_b64 = BASE64.encode(&ct);
    std::fs::write(
        &enc_path,
        serde_json::to_vec(&doc).unwrap_or_else(|e| panic!("encode doc: {e}")),
    )
    .unwrap_or_else(|e| panic!("write tampered: {e}"));
    assert!(store.load("openrouter-main").is_err());
}

#[cfg(unix)]
#[test]
fn envelope_key_file_and_store_files_reject_symlinks_and_loose_key_modes() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
    let key_path = dir.path().join("session.key");
    std::fs::write(&key_path, [0x11u8; 32]).unwrap_or_else(|e| panic!("write key: {e}"));
    std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o644))
        .unwrap_or_else(|e| panic!("chmod 0644: {e}"));
    assert!(
        EnvelopeCredentialBackend::from_key_file(
            dir.path().to_path_buf(),
            &key_path,
            EnvelopeKeySource::SessionKeyFile,
        )
        .is_err()
    );

    std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600))
        .unwrap_or_else(|e| panic!("chmod 0600: {e}"));
    assert!(
        EnvelopeCredentialBackend::from_key_file(
            dir.path().to_path_buf(),
            &key_path,
            EnvelopeKeySource::HardwareSealedKeyFile,
        )
        .is_ok()
    );

    let link_path = dir.path().join("key.link");
    symlink(&key_path, &link_path).unwrap_or_else(|e| panic!("symlink: {e}"));
    assert!(
        EnvelopeCredentialBackend::from_key_file(
            dir.path().to_path_buf(),
            &link_path,
            EnvelopeKeySource::SessionKeyFile,
        )
        .is_err()
    );

    // Symlinked secrets.toml fails closed via O_NOFOLLOW.
    let target = dir.path().join("decoy.toml");
    std::fs::write(&target, "[secrets]\nkimi = \"sk-decoy\"\n")
        .unwrap_or_else(|e| panic!("write decoy: {e}"));
    symlink(&target, dir.path().join(SECRET_STORE_FILE_NAME))
        .unwrap_or_else(|e| panic!("symlink store: {e}"));
    let toml_store = SecretStore::with_backend(
        dir.path(),
        Arc::new(
            LocalTomlCredentialBackend::new(dir.path().to_path_buf())
                .unwrap_or_else(|e| panic!("toml backend: {e}")),
        ),
    )
    .unwrap_or_else(|e| panic!("toml store: {e}"));
    assert!(toml_store.load("kimi").is_err());
}

#[cfg(unix)]
#[test]
fn systemd_creds_backend_seals_over_stdio_and_reports_hardware_sealed_trust() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
    let mock_bin = dir.path().join("mock-systemd-creds");
    // Deterministic reversible wrapper simulating `systemd-creds encrypt|decrypt` via stdin/stdout,
    // cryptographically binding `--name <cred>` into the sealed blob just like real `systemd-creds`.
    std::fs::write(
        &mock_bin,
        "#!/bin/sh\n\
         set -eu\n\
         cmd=\"$1\"\n\
         shift\n\
         cred_name=\"\"\n\
         while [ $# -gt 0 ]; do\n\
           if [ \"$1\" = \"--name\" ]; then\n\
             cred_name=\"$2\"\n\
             shift 2\n\
           else\n\
             shift\n\
           fi\n\
         done\n\
         if [ \"$cmd\" = \"encrypt\" ]; then\n\
           printf 'SEALED:%s:' \"$cred_name\"\n\
           base64 | tr -d '\\n'\n\
         elif [ \"$cmd\" = \"decrypt\" ]; then\n\
           input=$(cat)\n\
           prefix=\"SEALED:${cred_name}:\"\n\
           case \"$input\" in\n\
             \"$prefix\"*) printf '%s' \"${input#\"$prefix\"}\" | base64 -d ;;\n\
             *) exit 1 ;;\n\
           esac\n\
         else\n\
           exit 2\n\
         fi\n",
    )
    .unwrap_or_else(|e| panic!("write mock bin: {e}"));
    std::fs::set_permissions(&mock_bin, std::fs::Permissions::from_mode(0o700))
        .unwrap_or_else(|e| panic!("chmod mock bin: {e}"));

    let creds_dir = dir.path().join("creds");
    // `--with-key=auto` must not over-claim TPM2 hardware sealing because it can fall back to host key.
    let auto_backend = SystemdCredsCredentialBackend::new(
        creds_dir.clone(),
        mock_bin.clone(),
        SystemdCredsKeyMode::Auto,
    )
    .unwrap_or_else(|e| panic!("auto systemd backend: {e}"));
    assert_eq!(
        auto_backend.report().trust_level,
        CredentialTrustLevel::SessionEnvelope
    );
    assert!(auto_backend.report().disclosure.contains("--with-key=auto"));

    let backend = Arc::new(
        SystemdCredsCredentialBackend::new(
            creds_dir.clone(),
            mock_bin.clone(),
            SystemdCredsKeyMode::Tpm2,
        )
        .unwrap_or_else(|e| panic!("systemd backend: {e}")),
    );
    let store = SecretStore::with_backend(&creds_dir, Arc::clone(&backend) as _)
        .unwrap_or_else(|e| panic!("store: {e}"));

    let report = store.trust_report();
    assert_eq!(report.backend_id, "systemd_creds");
    assert_eq!(report.trust_level, CredentialTrustLevel::HardwareSealed);
    assert!(report.encrypted_at_rest);
    assert!(!report.shared_with_same_uid_session);

    let secret = "sk-tpm2-sealed-credential-445566";
    store
        .save("vertex-main", secret)
        .unwrap_or_else(|e| panic!("save: {e}"));
    let on_disk = std::fs::read_to_string(
        backend
            .file_path()
            .unwrap_or_else(|e| panic!("cred path: {e}")),
    )
    .unwrap_or_else(|e| panic!("read cred: {e}"));
    assert!(on_disk.contains("\"key_mode\": \"tpm2\""));
    assert!(!on_disk.contains(secret));
    assert_eq!(
        store
            .load("vertex-main")
            .unwrap_or_else(|e| panic!("load: {e}"))
            .as_deref(),
        Some(secret)
    );

    // Revocation persists cleanly through systemd-creds.
    assert!(
        store
            .delete("vertex-main")
            .unwrap_or_else(|e| panic!("delete: {e}"))
    );
    assert_eq!(
        store
            .load("vertex-main")
            .unwrap_or_else(|e| panic!("load after delete: {e}")),
        None
    );

    // A store sealed with `host` MUST NOT report `hardware_sealed` or silently decrypt when
    // re-opened under `tpm2` mode (even if the outer JSON header is tampered with).
    let host_dir = dir.path().join("host-sealed");
    let host_backend = Arc::new(
        SystemdCredsCredentialBackend::new(
            host_dir.clone(),
            mock_bin.clone(),
            SystemdCredsKeyMode::Host,
        )
        .unwrap_or_else(|e| panic!("host backend: {e}")),
    );
    let host_store = SecretStore::with_backend(&host_dir, Arc::clone(&host_backend) as _)
        .unwrap_or_else(|e| panic!("host store: {e}"));
    host_store
        .save("openrouter-main", "sk-host-sealed-only")
        .unwrap_or_else(|e| panic!("host save: {e}"));

    let upgraded_tpm2 = Arc::new(
        SystemdCredsCredentialBackend::new(host_dir.clone(), mock_bin, SystemdCredsKeyMode::Tpm2)
            .unwrap_or_else(|e| panic!("upgraded tpm2 backend: {e}")),
    );
    let upgraded_report = upgraded_tpm2.report();
    assert_eq!(
        upgraded_report.trust_level,
        CredentialTrustLevel::SessionEnvelope
    );
    assert!(upgraded_report.disclosure.contains("reseal"));
    let upgraded_store = SecretStore::with_backend(&host_dir, Arc::clone(&upgraded_tpm2) as _)
        .unwrap_or_else(|e| panic!("upgraded store: {e}"));
    assert!(upgraded_store.load("openrouter-main").is_err());

    // Even if someone tampers the JSON `key_mode` to `tpm2`, `--name alan-secrets-tpm2` fails closed.
    let cred_path = host_backend
        .file_path()
        .unwrap_or_else(|e| panic!("host cred path: {e}"));
    let tampered = std::fs::read_to_string(&cred_path)
        .unwrap_or_else(|e| panic!("read host cred: {e}"))
        .replace("\"host\"", "\"tpm2\"");
    std::fs::write(&cred_path, tampered).unwrap_or_else(|e| panic!("write tampered cred: {e}"));
    assert!(upgraded_store.load("openrouter-main").is_err());
}

#[test]
fn oversized_store_write_fails_before_replacing_existing_readable_store() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
    let backend = Arc::new(
        EnvelopeCredentialBackend::from_raw_key(
            dir.path().to_path_buf(),
            &[0x33u8; 32],
            EnvelopeKeySource::InMemoryKey,
        )
        .unwrap_or_else(|e| panic!("envelope backend: {e}")),
    );
    let store = SecretStore::with_backend(dir.path(), backend)
        .unwrap_or_else(|e| panic!("secret store: {e}"));
    store
        .save("openrouter-main", "sk-existing-valid-secret")
        .unwrap_or_else(|e| panic!("save valid: {e}"));

    // 3.5 MiB plaintext expands past 4 MiB after base64 envelope encoding; must fail BEFORE
    // replacing the existing file so previously saved credentials remain intact and readable.
    let huge = "A".repeat(3_500_000);
    assert!(store.save("oversized-entry", &huge).is_err());
    assert_eq!(
        store
            .load("openrouter-main")
            .unwrap_or_else(|e| panic!("load after rejected oversized save: {e}"))
            .as_deref(),
        Some("sk-existing-valid-secret")
    );
}

#[test]
fn trust_levels_disclose_lower_trust_postures_explicitly() {
    assert_eq!(
        CredentialTrustLevel::HardwareSealed.as_str(),
        "hardware_sealed"
    );
    assert_eq!(
        CredentialTrustLevel::SessionEnvelope.as_str(),
        "session_envelope"
    );
    assert_eq!(
        CredentialTrustLevel::HostPrivatePlaintext.as_str(),
        "host_private_plaintext"
    );
    assert_eq!(
        CredentialTrustLevel::SharedSessionKeyring.as_str(),
        "shared_session_keyring"
    );
    assert!(
        CredentialTrustLevel::HostPrivatePlaintext
            .disclosure()
            .contains("Lower-trust")
    );
    assert!(
        CredentialTrustLevel::SharedSessionKeyring
            .disclosure()
            .contains("same-UID")
    );
}
