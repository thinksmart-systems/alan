//! Shared Settings / headless setup. Inspect every destination before writing.
use super::*;
use anyhow::{bail, ensure};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};

/// Configure both external clients for the installed CLI, without launching it.
pub fn setup_agents(check: bool) -> Result<String> {
    let home = home_dir().context("HOME is unset")?;
    let (bin, found) = resolve_mcp_alan_bin();
    ensure!(
        found
            && bin.is_absolute()
            && bin.is_file()
            && fs::metadata(&bin)?.permissions().mode() & 0o111 != 0,
        "Install the Alan CLI before configuring clients"
    );
    setup_at(&home, &bin, check)
}

fn read_optional(path: &Path) -> Result<Option<String>> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => Ok(Some(fs::read_to_string(path)?)),
        Ok(_) => bail!("Expected a regular file at {}", path.display()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn check_server(servers: &Value, desired: &Value, client: &str) -> Result<bool> {
    let entries = servers
        .as_object()
        .with_context(|| format!("Invalid {client} MCP table"))?;
    for (name, entry) in entries {
        if name == "alan" {
            ensure!(
                entry == desired,
                "Review custom {client} alan configuration first"
            );
        } else {
            ensure!(
                !is_alan_mcp_entry(entry),
                "Review existing {client} Alan alias first"
            );
        }
    }
    Ok(entries.contains_key("alan"))
}

pub(super) fn setup_at(home: &Path, bin: &Path, check: bool) -> Result<String> {
    let codex = home.join(CODEX_CONFIG_REL_PATH);
    let [current, legacy] = ANTIGRAVITY_CONFIG_REL_PATHS.map(|p| home.join(p));
    ensure!(
        !(current.try_exists()? && legacy.try_exists()?),
        "Multiple Antigravity configurations found. Select one before setup."
    );
    let ag = if legacy.try_exists()? {
        legacy
    } else {
        current
    };
    let skill = home.join(SKILL_REL_PATH);
    let dir = skill.parent().context("Missing skill directory")?;
    let link = ag.with_file_name("skills").join("alan-external-control");
    ensure!(
        !dir.is_symlink() && !dir.join("references").is_symlink(),
        "Review linked Alan skill first"
    );
    let needs_link = match fs::symlink_metadata(&link) {
        Ok(m) => {
            ensure!(
                m.is_symlink() && link.canonicalize()? == dir.canonicalize()?,
                "Existing Antigravity skill conflicts with Alan"
            );
            false
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
        Err(e) => return Err(e.into()),
    };

    let mut changes = Vec::new();
    let desired = json!({"command": bin, "args": ["mcp-serve"]});
    let original = read_optional(&codex)?;
    let source = original.as_deref().unwrap_or_default();
    let config = source
        .parse::<toml::Table>()
        .map_err(|_| anyhow!("Invalid Codex TOML"))?;
    let servers = match config.get("mcp_servers") {
        Some(v) => serde_json::to_value(v)?,
        None => json!({}),
    };
    if !check_server(&servers, &desired, "Codex")? {
        let updated = codex_toml::upsert_codex_toml(source, bin)?;
        let parsed = updated
            .parse::<toml::Table>()
            .map_err(|_| anyhow!("Cannot merge Codex TOML"))?;
        ensure!(
            parsed
                .get("mcp_servers")
                .and_then(|v| v.get("alan"))
                .map(serde_json::to_value)
                .transpose()?
                .as_ref()
                == Some(&desired),
            "Cannot verify Codex merge"
        );
        changes.push((codex, original, updated));
    }
    let original = read_optional(&ag)?;
    let mut config: Value = serde_json::from_str(original.as_deref().unwrap_or("{}"))?;
    let servers = config
        .as_object_mut()
        .context("Invalid Antigravity config")?
        .entry("mcpServers")
        .or_insert(json!({}));
    if !check_server(servers, &desired, "Antigravity")? {
        servers["alan"] = desired;
        changes.push((ag, original, serde_json::to_string_pretty(&config)? + "\n"));
    }
    for (path, content) in [
        (
            dir.join(SKILL_TEMPLATES_SUBPATH),
            CANONICAL_ORCHESTRATION_TEMPLATES_MD,
        ),
        (skill.clone(), CANONICAL_SKILL_MD_RAW),
    ] {
        let old = read_optional(&path)?;
        if old.as_deref() != Some(content) {
            changes.push((path, old, content.to_owned()));
        }
    }
    if changes.is_empty() && !needs_link {
        return Ok("Codex and Antigravity are already configured.".into());
    }
    if check {
        return Ok(format!(
            "Setup needed: {} file changes, skill link needed: {needs_link}. CLI: {}",
            changes.len(),
            bin.display()
        ));
    }

    let backup = home.join(".local/state/alan/agent-backups").join(format!(
        "{}-{}",
        chrono::Utc::now().timestamp_micros(),
        std::process::id()
    ));
    fs::create_dir_all(backup.parent().context("Missing backup parent")?)?;
    fs::DirBuilder::new().mode(0o700).create(&backup)?;
    for (path, old, _) in &changes {
        if let Some(bytes) = old {
            atomic_write_file(&backup.join(path.strip_prefix(home)?), bytes.as_bytes())?;
        }
    }
    let apply = || -> Result<()> {
        for (path, old, new) in &changes {
            ensure!(
                read_optional(path)? == *old,
                "File changed during setup: {}",
                path.display()
            );
            atomic_write_file(path, new.as_bytes())?;
            ensure!(
                fs::read_to_string(path)? == *new,
                "Could not verify {}",
                path.display()
            );
        }
        if needs_link {
            fs::create_dir_all(link.parent().context("Missing skill link parent")?)?;
            symlink(dir, &link)?;
        }
        Ok(())
    };
    apply().with_context(|| format!("Setup incomplete. Backups: {}", backup.display()))?;
    Ok(format!(
        "Reload Codex and Antigravity. Backups: {}",
        backup.display()
    ))
}
