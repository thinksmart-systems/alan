use super::*;

fn unique_test_dir(label: &str) -> PathBuf {
    let seq = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "alan-gui-integrations-{label}-{}-{seq}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    dir
}

#[test]
fn skill_lifecycle_installs_companion_resources_and_detects_drift() {
    let dir = unique_test_dir("skill");
    let skill_dir = dir.join(".agents/skills/alan-external-control");
    let skill_path = skill_dir.join("SKILL.md");
    let templates_path = skill_dir.join(SKILL_TEMPLATES_SUBPATH);

    assert_eq!(inspect_skill(&skill_path), SkillStatus::NotInstalled);

    install_skill(&skill_path).expect("install skill");
    assert_eq!(inspect_skill(&skill_path), SkillStatus::Installed);

    let installed_md = fs::read_to_string(&skill_path).expect("read installed skill");
    assert_eq!(installed_md, CANONICAL_SKILL_MD_RAW);
    assert!(installed_md.contains("alan_start"));
    assert!(!skill_dir.join("scripts").exists());
    assert_eq!(
        fs::read_to_string(&templates_path).expect("read orchestration templates"),
        CANONICAL_ORCHESTRATION_TEMPLATES_MD
    );

    // Missing companion resource marks the skill Outdated until re-synced.
    fs::remove_file(&templates_path).expect("remove templates");
    assert_eq!(inspect_skill(&skill_path), SkillStatus::Outdated);

    install_skill(&skill_path).expect("restore missing companion resource");
    assert_eq!(inspect_skill(&skill_path), SkillStatus::Installed);

    // Drifted templates file also marks Outdated.
    fs::write(&templates_path, "# stale templates\n").expect("write stale templates");
    assert_eq!(inspect_skill(&skill_path), SkillStatus::Outdated);

    install_skill(&skill_path).expect("update skill");
    assert_eq!(inspect_skill(&skill_path), SkillStatus::Installed);

    // Drifted SKILL.md marks Outdated and update restores Installed.
    fs::write(&skill_path, "# stale skill\n").expect("write stale skill");
    assert_eq!(inspect_skill(&skill_path), SkillStatus::Outdated);

    install_skill(&skill_path).expect("update skill again");
    assert_eq!(inspect_skill(&skill_path), SkillStatus::Installed);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn atomic_write_creates_parents_and_replaces_existing_file() {
    let dir = unique_test_dir("atomic");
    let target = dir.join("nested/deep/config.txt");

    atomic_write_file(&target, b"first version\n").expect("initial atomic write");
    assert_eq!(
        fs::read_to_string(&target).expect("read"),
        "first version\n"
    );

    atomic_write_file(&target, b"second version\n").expect("overwrite atomic write");
    assert_eq!(
        fs::read_to_string(&target).expect("read overwritten"),
        "second version\n"
    );

    let entries: Vec<_> = fs::read_dir(target.parent().expect("parent"))
        .expect("read dir")
        .collect::<std::io::Result<Vec<_>>>()
        .expect("entries");
    assert_eq!(entries.len(), 1);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn codex_toml_inserts_into_empty_and_preserves_existing_sections_and_comments() {
    let bin = Path::new("/Applications/Alan.app/Contents/Resources/bin/alan");

    let from_empty = upsert_codex_toml("", bin).expect("upsert into empty");
    assert_eq!(
        inspect_codex_toml(&from_empty, bin),
        CodexMcpStatus::Configured
    );

    let existing = "\
# Top-level comment
model = \"gpt-5\"

[mcp_servers.other]
# Keep this comment
command = \"npx\"
args = [\"-y\", \"other-mcp\"]
";
    let inserted = upsert_codex_toml(existing, bin).expect("upsert into existing");
    assert!(inserted.contains("# Top-level comment\nmodel = \"gpt-5\""));
    assert!(inserted.contains("[mcp_servers.other]\n# Keep this comment\ncommand = \"npx\"\nargs = [\"-y\", \"other-mcp\"]"));
    assert_eq!(
        inspect_codex_toml(&inserted, bin),
        CodexMcpStatus::Configured
    );
}

#[test]
fn codex_toml_updates_existing_alan_section_without_clobbering_extra_keys_or_subtables() {
    let old_bin = Path::new("/usr/local/bin/alan");
    let new_bin = Path::new("/Applications/Alan.app/Contents/Resources/bin/alan");

    let existing = "\
model = \"gpt-5\"

[mcp_servers.alan]
# User note on Alan MCP
command = \"/usr/local/bin/alan\"
args = [\"mcp-serve\"]
startup_timeout_sec = 30

[mcp_servers.alan.env]
RUST_LOG = \"info\"

[mcp_servers.second]
command = \"uvx\"
args = [\"foo\"]
";
    assert_eq!(
        inspect_codex_toml(existing, old_bin),
        CodexMcpStatus::Configured
    );
    assert_eq!(
        inspect_codex_toml(existing, new_bin),
        CodexMcpStatus::Outdated {
            current_command: Some("/usr/local/bin/alan".to_string()),
        }
    );

    let updated = upsert_codex_toml(existing, new_bin).expect("upsert existing section");
    assert_eq!(
        inspect_codex_toml(&updated, new_bin),
        CodexMcpStatus::Configured
    );
    assert!(updated.contains("# User note on Alan MCP"));
    assert!(updated.contains("startup_timeout_sec = 30"));
    assert!(updated.contains("[mcp_servers.alan.env]\nRUST_LOG = \"info\""));
    assert!(updated.contains("[mcp_servers.second]\ncommand = \"uvx\"\nargs = [\"foo\"]"));
}

#[test]
fn codex_toml_replaces_full_multiline_args_span_and_fails_closed_on_unclosed_array() {
    let bin = Path::new("/Applications/Alan.app/Contents/Resources/bin/alan");

    let multiline_configured = "\
[mcp_servers.alan]
command = \"/Applications/Alan.app/Contents/Resources/bin/alan\"
args = [
  # Serve over stdio
  \"mcp-serve\",
]
startup_timeout_sec = 30
";
    assert_eq!(
        inspect_codex_toml(multiline_configured, bin),
        CodexMcpStatus::Configured
    );

    let multiline_outdated = "\
[mcp_servers.alan]
command = \"/old/alan\"
args = [
  \"mcp-serve\",
  \"--stale-flag\", # remove me
]
startup_timeout_sec = 30

[mcp_servers.other]
command = \"npx\"
args = [\"-y\", \"other\"]
";
    assert_eq!(
        inspect_codex_toml(multiline_outdated, bin),
        CodexMcpStatus::Outdated {
            current_command: Some("/old/alan".to_string()),
        }
    );

    let updated = upsert_codex_toml(multiline_outdated, bin).expect("replace multiline args");
    assert_eq!(
        inspect_codex_toml(&updated, bin),
        CodexMcpStatus::Configured
    );
    assert!(!updated.contains("--stale-flag"));
    assert!(!updated.contains("# remove me"));
    assert!(updated.contains("startup_timeout_sec = 30"));
    assert!(updated.contains("[mcp_servers.other]\ncommand = \"npx\"\nargs = [\"-y\", \"other\"]"));
    assert_eq!(updated.matches(']').count(), 4); // 2 headers + 2 single-line args arrays

    // Unclosed multiline array must fail closed instead of corrupting config.toml.
    let unclosed = "\
[mcp_servers.alan]
command = \"/old/alan\"
args = [
  \"mcp-serve\"
startup_timeout_sec = 30
";
    assert!(upsert_codex_toml(unclosed, bin).is_err());
}

#[test]
fn codex_toml_matches_and_replaces_quoted_command_and_args_keys_without_duplicates() {
    let bin = Path::new("/Applications/Alan.app/Contents/Resources/bin/alan");

    let quoted = "\
[mcp_servers.alan]
\"command\" = \"/old/alan\"
'args' = [\"old-arg\"]
startup_timeout_sec = 30
";
    assert_eq!(
        inspect_codex_toml(quoted, bin),
        CodexMcpStatus::Outdated {
            current_command: Some("/old/alan".to_string()),
        }
    );

    let updated = upsert_codex_toml(quoted, bin).expect("replace quoted keys");
    assert_eq!(
        inspect_codex_toml(&updated, bin),
        CodexMcpStatus::Configured
    );
    assert_eq!(updated.matches("command =").count(), 1);
    assert_eq!(updated.matches("args =").count(), 1);
    assert!(!updated.contains("\"command\""));
    assert!(!updated.contains("'args'"));
    assert!(updated.contains("startup_timeout_sec = 30"));
}

#[test]
fn codex_toml_fails_closed_on_inline_or_dotted_alan_table_definitions() {
    let bin = Path::new("/Applications/Alan.app/Contents/Resources/bin/alan");

    for conflicting in [
        "[mcp_servers]\nalan = { command = \"/old/alan\", args = [\"mcp-serve\"] }\n",
        "[mcp_servers]\nalan.command = \"/old/alan\"\n",
        "mcp_servers.alan.command = \"/old/alan\"\n",
        "mcp_servers.alan = { command = \"/old/alan\", args = [\"mcp-serve\"] }\n",
        "mcp_servers = { other = { command = \"npx\" } }\n",
    ] {
        let err = upsert_codex_toml(conflicting, bin)
            .expect_err("must fail closed on conflicting inline/dotted definition");
        assert!(err.to_string().contains("Copy TOML"));
    }

    // Unrelated inline server under [mcp_servers] does not conflict.
    let unrelated = "[mcp_servers]\nother = { command = \"npx\", args = [\"-y\", \"other\"] }\n";
    let updated = upsert_codex_toml(unrelated, bin).expect("unrelated inline entry is allowed");
    assert_eq!(
        inspect_codex_toml(&updated, bin),
        CodexMcpStatus::Configured
    );
    assert!(updated.contains("other = { command = \"npx\", args = [\"-y\", \"other\"] }"));
}

#[test]
fn codex_toml_ignores_headers_inside_multiline_strings_and_fails_closed_if_unclosed() {
    let bin = Path::new("/Applications/Alan.app/Contents/Resources/bin/alan");

    let with_multiline = "\
developer_instructions = \"\"\"
Example config:
[mcp_servers.alan]
command = \"/fake/in/string\"
args = [\"mcp-serve\"]
\"\"\"

literal_note = '''
mcp_servers.alan.command = \"/also/in/string\"
'''
";
    assert_eq!(
        inspect_codex_toml(with_multiline, bin),
        CodexMcpStatus::NotConfigured
    );

    let updated =
        upsert_codex_toml(with_multiline, bin).expect("append real table outside strings");
    assert_eq!(
        inspect_codex_toml(&updated, bin),
        CodexMcpStatus::Configured
    );
    // Multiline string contents must remain verbatim and untouched.
    assert!(updated.contains("command = \"/fake/in/string\""));
    assert!(updated.contains("mcp_servers.alan.command = \"/also/in/string\""));

    let unclosed = "\
developer_instructions = \"\"\"
[mcp_servers.alan]
command = \"/fake\"
";
    assert!(upsert_codex_toml(unclosed, bin).is_err());
}

#[test]
fn codex_toml_decodes_unicode_escapes_in_table_headers_and_keys() {
    let bin = Path::new("/Applications/Alan.app/Contents/Resources/bin/alan");

    let escaped = "\
[mcp_servers.\"\\u0061lan\"]
\"\\u0063ommand\" = \"/old/alan\"
\"\\U00000061rgs\" = [\"old\"]
startup_timeout_sec = 30
";
    assert_eq!(
        inspect_codex_toml(escaped, bin),
        CodexMcpStatus::Outdated {
            current_command: Some("/old/alan".to_string()),
        }
    );

    let updated = upsert_codex_toml(escaped, bin).expect("update unicode-escaped table and keys");
    assert_eq!(
        inspect_codex_toml(&updated, bin),
        CodexMcpStatus::Configured
    );
    assert_eq!(updated.matches("command =").count(), 1);
    assert_eq!(updated.matches("args =").count(), 1);
    assert!(!updated.contains("\\u0063ommand"));
    assert!(!updated.contains("\\U00000061rgs"));
    assert!(updated.contains("startup_timeout_sec = 30"));

    // Invalid table header must fail closed rather than silently appending.
    assert!(upsert_codex_toml("[mcp_servers.\"\\uZZZZ\"]\n", bin).is_err());
}

#[cfg(unix)]
#[test]
fn atomic_write_preserves_restrictive_permissions_and_defaults_to_0600() {
    use std::os::unix::fs::PermissionsExt;

    let dir = unique_test_dir("perms");
    let config_path = dir.join(".codex/config.toml");
    let bin = Path::new("/Applications/Alan.app/Contents/Resources/bin/alan");

    // Newly created Codex config defaults to restrictive 0o600.
    configure_codex_mcp(&config_path, bin).expect("create codex config");
    let created_mode = fs::metadata(&config_path)
        .expect("metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(created_mode, 0o600);

    // Updating an existing 0o600 config preserves 0o600 (never loosens to 0o644).
    fs::set_permissions(&config_path, fs::Permissions::from_mode(0o600)).expect("chmod 600");
    let updated_bin = Path::new("/opt/alan/bin/alan");
    configure_codex_mcp(&config_path, updated_bin).expect("update codex config");
    let preserved_mode = fs::metadata(&config_path)
        .expect("metadata after update")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(preserved_mode, 0o600);
    assert_eq!(
        inspect_codex_config(&config_path, updated_bin),
        CodexMcpStatus::Configured
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn configure_codex_mcp_round_trips_on_disk() {
    let dir = unique_test_dir("codex");
    let config_path = dir.join(".codex/config.toml");
    let bin = Path::new("/Applications/Alan.app/Contents/Resources/bin/alan");

    assert_eq!(
        inspect_codex_config(&config_path, bin),
        CodexMcpStatus::NotConfigured
    );

    configure_codex_mcp(&config_path, bin).expect("configure codex mcp");
    assert_eq!(
        inspect_codex_config(&config_path, bin),
        CodexMcpStatus::Configured
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn antigravity_json_format_and_detection_handles_configured_outdated_and_missing() {
    let dir = unique_test_dir("antigravity");
    let cfg = dir.join(".gemini/config/mcp_config.json");
    let bin = Path::new("/Applications/Alan.app/Contents/Resources/bin/alan");

    assert_eq!(
        inspect_antigravity_configs(std::slice::from_ref(&cfg), bin),
        AntigravityMcpStatus::NotConfigured { path: None }
    );

    let snippet = format_antigravity_mcp_json(bin);
    let parsed: Value = serde_json::from_str(&snippet).expect("valid json");
    assert_eq!(
        parsed["mcpServers"]["alan"]["command"].as_str(),
        Some(BUNDLED_APP_ALAN_BIN)
    );
    assert_eq!(parsed["mcpServers"]["alan"]["args"], json!(["mcp-serve"]));

    atomic_write_file(&cfg, snippet.as_bytes()).expect("write antigravity config");
    assert_eq!(
        inspect_antigravity_configs(std::slice::from_ref(&cfg), bin),
        AntigravityMcpStatus::Configured {
            path: cfg.clone(),
            server_name: "alan".to_string(),
        }
    );

    let stale = json!({
        "mcpServers": {
            "other": { "command": "npx", "args": ["-y", "foo"] },
            "alan": { "command": "/old/alan", "args": ["mcp-serve"] }
        }
    });
    atomic_write_file(&cfg, stale.to_string().as_bytes()).expect("write stale config");
    assert_eq!(
        inspect_antigravity_configs(std::slice::from_ref(&cfg), bin),
        AntigravityMcpStatus::Outdated {
            path: cfg.clone(),
            server_name: "alan".to_string(),
            current_command: Some("/old/alan".to_string()),
        }
    );

    let unrelated = json!({ "mcpServers": { "other": { "command": "npx", "args": [] } } });
    atomic_write_file(&cfg, unrelated.to_string().as_bytes()).expect("write unrelated config");
    assert_eq!(
        inspect_antigravity_configs(std::slice::from_ref(&cfg), bin),
        AntigravityMcpStatus::NotConfigured {
            path: Some(cfg.clone()),
        }
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn resolve_mcp_alan_bin_prefers_bundled_app_path() {
    let dir = unique_test_dir("bin");
    let bundled = dir.join("Alan.app/Contents/Resources/bin/alan");
    atomic_write_file(&bundled, b"#!/bin/sh\n").expect("create fake bundled alan");

    let (resolved, found) =
        resolve_mcp_alan_bin_with(&bundled, Some(PathBuf::from("/usr/local/bin/alan")));
    assert!(found);
    assert_eq!(resolved, bundled);

    let running_bundle = PathBuf::from("/Custom/Alan.app/Contents/Resources/bin/alan");
    let (resolved_current, found_current) =
        resolve_mcp_alan_bin_with(&bundled, Some(running_bundle.clone()));
    assert!(found_current);
    assert_eq!(resolved_current, running_bundle);

    let missing_bundle = dir.join("Missing.app/Contents/Resources/bin/alan");
    let (fallback, found_fallback) =
        resolve_mcp_alan_bin_with(&missing_bundle, Some(PathBuf::from("/opt/bin/alan")));
    assert!(found_fallback);
    assert_eq!(fallback, PathBuf::from("/opt/bin/alan"));

    let (default_bin, found_none) = resolve_mcp_alan_bin_with(&missing_bundle, None);
    assert!(!found_none);
    assert_eq!(default_bin, PathBuf::from("alan"));

    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn cli_link_status_detects_bundle_unavailable_missing_and_linked() {
    use std::os::unix::fs::symlink;

    let dir = unique_test_dir("cli-link-status");
    let bundle = dir.join("Alan.app/Contents/Resources/bin/alan");
    let link = dir.join(".local/bin/alan");

    // No bundled CLI on disk: nothing to link to, whatever the link path holds.
    assert_eq!(
        inspect_cli_link_at(&link, &bundle),
        CliLinkStatus::BundleUnavailable {
            link_path: link.clone(),
            expected_target: bundle.clone(),
        }
    );

    atomic_write_file(&bundle, b"#!/bin/sh\necho bundled\n").expect("create fake bundled alan");

    // Bundle present, link absent.
    assert_eq!(
        inspect_cli_link_at(&link, &bundle),
        CliLinkStatus::Missing {
            link_path: link.clone(),
            expected_target: bundle.clone(),
        }
    );

    fs::create_dir_all(link.parent().expect("link parent")).expect("create link parent");
    symlink(&bundle, &link).expect("create cli symlink");
    assert_eq!(
        inspect_cli_link_at(&link, &bundle),
        CliLinkStatus::Linked {
            link_path: link.clone(),
            target_path: bundle.clone(),
        }
    );

    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn cli_link_status_reports_drift_for_standalone_copy_wrong_and_broken_symlinks() {
    use std::os::unix::fs::symlink;

    let dir = unique_test_dir("cli-link-drift");
    let bundle = dir.join("Alan.app/Contents/Resources/bin/alan");
    let link = dir.join(".local/bin/alan");
    atomic_write_file(&bundle, b"#!/bin/sh\necho bundled\n").expect("create fake bundled alan");
    fs::create_dir_all(link.parent().expect("link parent")).expect("create link parent");

    // Unowned standalone binary copy (e.g. an older `alan` installed by curl).
    atomic_write_file(&link, b"#!/bin/sh\necho stale\n").expect("write standalone copy");
    assert_eq!(
        inspect_cli_link_at(&link, &bundle),
        CliLinkStatus::Drifted {
            link_path: link.clone(),
            actual_target: None,
            expected_target: bundle.clone(),
        }
    );

    // Symlink pointing at a different binary.
    let other = dir.join("other/alan");
    atomic_write_file(&other, b"#!/bin/sh\necho other\n").expect("create other alan");
    fs::remove_file(&link).expect("remove standalone copy");
    symlink(&other, &link).expect("link to other alan");
    assert_eq!(
        inspect_cli_link_at(&link, &bundle),
        CliLinkStatus::Drifted {
            link_path: link.clone(),
            actual_target: Some(other.clone()),
            expected_target: bundle.clone(),
        }
    );

    // Broken symlink: target deleted, link still points at it.
    fs::remove_file(&other).expect("remove other alan");
    assert_eq!(
        inspect_cli_link_at(&link, &bundle),
        CliLinkStatus::Drifted {
            link_path: link.clone(),
            actual_target: Some(other),
            expected_target: bundle.clone(),
        }
    );

    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn relink_cli_replaces_unowned_standalone_copy_atomically() {
    let dir = unique_test_dir("cli-relink");
    let bundle = dir.join("Alan.app/Contents/Resources/bin/alan");
    let link = dir.join(".local/bin/alan");
    atomic_write_file(&bundle, b"#!/bin/sh\necho bundled\n").expect("create fake bundled alan");

    // Missing parent directory and missing link: relink creates both.
    relink_cli_to_bundle_at(&link, &bundle).expect("relink into fresh directory");
    assert_eq!(
        inspect_cli_link_at(&link, &bundle),
        CliLinkStatus::Linked {
            link_path: link.clone(),
            target_path: bundle.clone(),
        }
    );
    assert_eq!(fs::read_link(&link).expect("read link"), bundle);

    // Unowned standalone copy is replaced by a symlink in a single rename.
    fs::remove_file(&link).expect("remove link");
    atomic_write_file(&link, b"#!/bin/sh\necho unowned copy\n").expect("write standalone copy");
    assert!(matches!(
        inspect_cli_link_at(&link, &bundle),
        CliLinkStatus::Drifted {
            actual_target: None,
            ..
        }
    ));

    relink_cli_to_bundle_at(&link, &bundle).expect("relink over standalone copy");
    assert_eq!(fs::read_link(&link).expect("read relinked"), bundle);
    assert_eq!(
        fs::read_to_string(&link).expect("read through link"),
        "#!/bin/sh\necho bundled\n"
    );

    // No temporary symlinks left behind next to the link.
    let entries: Vec<_> = fs::read_dir(link.parent().expect("link parent"))
        .expect("read link dir")
        .collect::<std::io::Result<Vec<_>>>()
        .expect("entries");
    assert_eq!(entries.len(), 1);

    // Refuses to link to a bundle that is not an existing file, leaving the link intact.
    let missing_bundle = dir.join("Missing.app/Contents/Resources/bin/alan");
    assert!(relink_cli_to_bundle_at(&link, &missing_bundle).is_err());
    assert_eq!(fs::read_link(&link).expect("link untouched"), bundle);

    // Refuses to replace a directory at the link path.
    let dir_link = dir.join(".local/bin/alan-dir");
    fs::create_dir_all(&dir_link).expect("create directory at link path");
    assert!(relink_cli_to_bundle_at(&dir_link, &bundle).is_err());
    assert!(dir_link.is_dir());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn resolve_bundled_app_cli_ignores_standalone_fallbacks() {
    let default_bundle = Path::new("/Applications/Alan.app/Contents/Resources/bin/alan");
    let running_bundle = PathBuf::from("/Custom/Alan.app/Contents/Resources/bin/alan");
    let standalone_cli = PathBuf::from("/Users/test/.local/bin/alan");

    assert_eq!(
        resolve_bundled_app_cli_with(default_bundle, Some(running_bundle.clone())),
        running_bundle
    );
    assert_eq!(
        resolve_bundled_app_cli_with(default_bundle, Some(standalone_cli)),
        default_bundle
    );
    assert_eq!(
        resolve_bundled_app_cli_with(default_bundle, None),
        default_bundle
    );
}

#[cfg(unix)]
#[test]
fn cli_link_overwrite_warning_and_guarded_relink_protect_regular_files_and_non_alan_symlinks() {
    use std::os::unix::fs::symlink;

    let dir = unique_test_dir("cli-relink-guard");
    let bundle = dir.join("Alan.app/Contents/Resources/bin/alan");
    let other_alan_bundle = dir.join("Alt/Alan.app/Contents/Resources/bin/alan");
    let non_alan_bin = dir.join("homebrew/bin/alan");
    let link = dir.join(".local/bin/alan");
    atomic_write_file(&bundle, b"#!/bin/sh\necho bundled\n").expect("create bundle");
    atomic_write_file(&other_alan_bundle, b"#!/bin/sh\necho alt\n").expect("create alt bundle");
    atomic_write_file(&non_alan_bin, b"#!/bin/sh\necho brew\n").expect("create brew bin");
    fs::create_dir_all(link.parent().expect("link parent")).expect("create link parent");

    // 1. Missing link requires no overwrite confirmation.
    let missing = inspect_cli_link_at(&link, &bundle);
    assert!(missing.overwrite_warning().is_none());

    // 2. Regular file at ~/.local/bin/alan requires confirmation and blocks unconfirmed relink.
    atomic_write_file(&link, b"#!/bin/sh\necho custom\n").expect("write regular file");
    let file_status = inspect_cli_link_at(&link, &bundle);
    assert!(
        file_status
            .overwrite_warning()
            .as_deref()
            .is_some_and(|w| w.contains("standalone file"))
    );
    assert!(relink_cli_to_bundle_guarded(&link, &bundle, false).is_err());
    assert_eq!(
        fs::read_to_string(&link).expect("regular file intact"),
        "#!/bin/sh\necho custom\n"
    );
    relink_cli_to_bundle_guarded(&link, &bundle, true).expect("confirmed overwrite succeeds");
    assert_eq!(fs::read_link(&link).expect("relinked"), bundle);

    // 3. Non-Alan symlink requires confirmation and blocks unconfirmed relink.
    fs::remove_file(&link).expect("remove link");
    symlink(&non_alan_bin, &link).expect("link to non-alan binary");
    let non_alan_status = inspect_cli_link_at(&link, &bundle);
    assert!(
        non_alan_status
            .overwrite_warning()
            .as_deref()
            .is_some_and(|w| w.contains("outside Alan.app"))
    );
    assert!(relink_cli_to_bundle_guarded(&link, &bundle, false).is_err());
    assert_eq!(
        fs::read_link(&link).expect("non-alan link intact"),
        non_alan_bin
    );
    relink_cli_to_bundle_guarded(&link, &bundle, true).expect("confirmed symlink replace");
    assert_eq!(fs::read_link(&link).expect("relinked to bundle"), bundle);

    // 4. Symlink pointing to another Alan.app bundle does NOT require overwrite confirmation.
    fs::remove_file(&link).expect("remove link");
    symlink(&other_alan_bundle, &link).expect("link to alt Alan.app");
    let alt_alan_status = inspect_cli_link_at(&link, &bundle);
    assert!(alt_alan_status.overwrite_warning().is_none());
    relink_cli_to_bundle_guarded(&link, &bundle, false).expect("Alan-to-Alan relink allowed");
    assert_eq!(
        fs::read_link(&link).expect("relinked to expected bundle"),
        bundle
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn shared_setup_backs_up_configs_preserves_peers_and_is_idempotent() -> Result<()> {
    let home = unique_test_dir("shared");
    let bin = Path::new(BUNDLED_APP_ALAN_BIN);
    let cg = home.join(CODEX_CONFIG_REL_PATH);
    let ag = home.join(ANTIGRAVITY_CONFIG_REL_PATHS[0]);
    let original = b"# keep\n[mcp_servers.other]\ncommand='other'\n";
    let peer = br#"{"mcpServers":{"other":{"command":"other"}}}"#;
    atomic_write_file(&cg, original)?;
    atomic_write_file(&ag, peer)?;
    assert!(setup::setup_at(&home, bin, true)?.contains("Setup needed"));
    assert_eq!(fs::read(&cg)?, original);
    let result = setup::setup_at(&home, bin, false)?;
    let backup = Path::new(result.split_once("Backups: ").expect("backup").1);
    assert_eq!(fs::read(backup.join(CODEX_CONFIG_REL_PATH))?, original);
    assert_eq!(
        fs::read(backup.join(ANTIGRAVITY_CONFIG_REL_PATHS[0]))?,
        peer
    );
    assert!(fs::read(&cg)?.starts_with(original));
    assert_eq!(inspect_codex_config(&cg, bin), CodexMcpStatus::Configured);
    let config: Value = serde_json::from_slice(&fs::read(&ag)?)?;
    assert_eq!(config["mcpServers"]["other"]["command"], "other");
    assert_eq!(
        config["mcpServers"]["alan"],
        json!({"command":bin,"args":["mcp-serve"]})
    );
    assert_eq!(
        inspect_skill(&ag.with_file_name("skills/alan-external-control/SKILL.md")),
        SkillStatus::Installed
    );
    assert!(setup::setup_at(&home, bin, false)?.contains("already configured"));
    assert_eq!(fs::read_dir(backup.parent().expect("parent"))?.count(), 1);
    fs::remove_dir_all(home)?;
    Ok(())
}

#[test]
fn shared_setup_rejects_ambiguous_configs_before_writing() -> Result<()> {
    let home = unique_test_dir("conflict");
    let bin = Path::new(BUNDLED_APP_ALAN_BIN);
    let cg = home.join(CODEX_CONFIG_REL_PATH);
    let ag = home.join(ANTIGRAVITY_CONFIG_REL_PATHS[0]);
    for invalid in [
        "{",
        "null",
        r#"{"mcpServers":{"alan":{"command":"custom"}}}"#,
    ] {
        atomic_write_file(&ag, invalid.as_bytes())?;
        assert!(setup::setup_at(&home, bin, false).is_err());
        assert!(!cg.exists());
        assert_eq!(fs::read_to_string(&ag)?, invalid);
    }
    atomic_write_file(&ag, b"{}")?;
    atomic_write_file(
        &cg,
        b"[mcp_servers.alan]\ncommand='alan'\nargs=['mcp-serve','--isolated']",
    )?;
    assert!(setup::setup_at(&home, bin, false).is_err());
    assert!(!home.join(SKILL_REL_PATH).exists());
    fs::remove_dir_all(home)?;
    Ok(())
}
