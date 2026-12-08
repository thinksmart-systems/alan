//! macOS `Alan.app` bundle discovery, zip archive inspection, and atomic swap.

use super::archive::create_private_dir;
use super::ownership::{canonicalize_with_existing_ancestor, ensure_writable_install_dir};
use anyhow::{Context, Result, bail, ensure};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const ALAN_BUNDLE_ID: &str = "systems.thinksmart.alan";
const APP_LOCK_DIR_NAME: &str = ".alan-app-install.lock";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledAppInfo {
    pub path: PathBuf,
    pub version: String,
}

#[derive(Debug, Clone)]
pub(super) struct AppUpdatePlan {
    pub asset: String,
    pub download_url: String,
    pub sha256: String,
    pub size: u64,
    pub app_dir: PathBuf,
    pub app_path: PathBuf,
    pub current_version: Option<String>,
    pub needs_install: bool,
    pub verify_codesign: bool,
}

#[expect(
    clippy::too_many_arguments,
    reason = "resolves full Alan.app update plan from explicit flags, env, enclosing bundle, and manifest"
)]
pub(super) fn resolve_app_update_plan(
    app_artifact: Option<&super::TargetArtifact>,
    manifest_version: &str,
    target_triple: &str,
    explicit_app: bool,
    no_app: bool,
    explicit_version: bool,
    explicit_app_dir: Option<&Path>,
    env_app_dir: Option<&str>,
    enclosing_app: Option<&Path>,
    home_dir: Option<&Path>,
    force: bool,
    is_channel_switch: bool,
) -> Result<Option<AppUpdatePlan>> {
    if enclosing_app.is_some() && no_app {
        bail!(
            "`alan` is running inside an `Alan.app` bundle; remove `--no-app` to update the bundle together or pass `--install-dir <DIR>` for a standalone binary"
        );
    }
    if no_app {
        return Ok(None);
    }
    let Some(artifact) = app_artifact else {
        if enclosing_app.is_some() {
            bail!(
                "`alan` is running inside an `Alan.app` bundle, but the release manifest has no `Alan.app` bundle artifact for target `{target_triple}`; pass `--install-dir <DIR>` to install a standalone binary instead"
            );
        }
        if explicit_app {
            bail!(
                "release manifest has no `Alan.app` bundle artifact for target `{target_triple}`"
            );
        }
        return Ok(None);
    };

    let target_ver = super::parse_semver(manifest_version)?;
    let app_dir = resolve_app_install_dir(explicit_app_dir, env_app_dir, enclosing_app, home_dir)?;
    if let Some(enclosing) = enclosing_app
        && let Some(enclosing_parent) = enclosing.parent()
    {
        let canonical_enclosing_parent = canonicalize_with_existing_ancestor(enclosing_parent)?;
        if app_dir != canonical_enclosing_parent {
            bail!(
                "`alan` is running inside `{}` and cannot target a different `--app-dir` (`{}`); omit `--app-dir` (`ALAN_APP_DIR`) to update the running bundle in place or pass `--install-dir <DIR>` for a standalone binary",
                enclosing.display(),
                app_dir.display()
            );
        }
    }
    let app_path = app_dir.join("Alan.app");
    let installed = read_installed_app_info(&app_path, force)?;
    let current_version = installed.as_ref().map(|info| info.version.clone());
    let needs_install = match current_version
        .as_deref()
        .and_then(|v| super::parse_semver(v).ok())
    {
        Some(installed_ver) if target_ver < installed_ver => {
            if is_channel_switch || (explicit_version && force) {
                true
            } else if explicit_app || explicit_version || enclosing_app.is_some() {
                let cur_str = current_version.as_deref().unwrap_or("unknown");
                bail!(
                    "refusing to downgrade `Alan.app` from `{cur_str}` to `{manifest_version}` (pass both `--version {manifest_version}` and `--force` to allow downgrade)"
                );
            } else {
                false
            }
        }
        Some(installed_ver) if target_ver == installed_ver => {
            force || is_channel_switch || !app_path.join("Contents/Resources/bin/alan").is_file()
        }
        Some(_) | None => true,
    };
    let asset = if artifact.asset.trim().is_empty() {
        format!("Alan-{manifest_version}-{target_triple}.zip")
    } else {
        artifact.asset.clone()
    };

    Ok(Some(AppUpdatePlan {
        asset,
        download_url: artifact.url.clone(),
        sha256: artifact.sha256.to_ascii_lowercase(),
        size: artifact.size,
        app_dir,
        app_path,
        current_version,
        needs_install,
        verify_codesign: artifact.signed || artifact.notarized,
    }))
}

struct AppInstallLock {
    path: PathBuf,
}

impl AppInstallLock {
    fn acquire(app_dir: &Path) -> Result<Self> {
        ensure_writable_install_dir(app_dir)?;
        let lock_path = app_dir.join(APP_LOCK_DIR_NAME);
        match std::fs::create_dir(&lock_path) {
            Ok(()) => Ok(Self { path: lock_path }),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => bail!(
                "app installation lock exists at `{}`; stop any running installer or updater before recovering an interrupted installation",
                lock_path.display()
            ),
            Err(err) if err.kind() == ErrorKind::PermissionDenied => bail!(
                "application directory `{}` is not writable ({err}); adjust permissions or pass `--app-dir <DIR>`",
                app_dir.display()
            ),
            Err(err) => Err(err)
                .with_context(|| format!("create app installation lock `{}`", lock_path.display())),
        }
    }
}

impl Drop for AppInstallLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir(&self.path);
    }
}

struct AppSwapCleanupGuard {
    staging_app: PathBuf,
    backup_app: PathBuf,
}

impl Drop for AppSwapCleanupGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.staging_app);
        let _ = std::fs::remove_dir_all(&self.backup_app);
    }
}

/// Detect whether `current_exe` lives inside an `Alan.app` bundle
/// (`.../Alan.app/Contents/Resources/bin/alan` or `.../Alan.app/Contents/MacOS/alan`).
pub fn detect_enclosing_app_bundle(current_exe: Option<&Path>) -> Option<PathBuf> {
    let exe = current_exe?;
    let resolved = std::fs::canonicalize(exe).unwrap_or_else(|_| exe.to_path_buf());
    if resolved.file_name() != Some(OsStr::new("alan")) {
        return None;
    }
    let parent = resolved.parent()?;
    let contents = if parent.file_name() == Some(OsStr::new("bin")) {
        let resources = parent.parent()?;
        if resources.file_name() != Some(OsStr::new("Resources")) {
            return None;
        }
        resources.parent()?
    } else if parent.file_name() == Some(OsStr::new("MacOS")) {
        parent.parent()?
    } else {
        return None;
    };
    if contents.file_name() != Some(OsStr::new("Contents")) {
        return None;
    }
    let app_dir = contents.parent()?;
    (app_dir.file_name() == Some(OsStr::new("Alan.app"))).then(|| app_dir.to_path_buf())
}

fn dir_is_writable(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    let probe = dir.join(format!(".alan-write-probe-{}", uuid::Uuid::new_v4()));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Resolve destination Applications directory for `Alan.app`.
pub fn resolve_app_install_dir(
    explicit_app_dir: Option<&Path>,
    env_app_dir: Option<&str>,
    enclosing_app: Option<&Path>,
    home_dir: Option<&Path>,
) -> Result<PathBuf> {
    let raw_override = explicit_app_dir.map(PathBuf::from).or_else(|| {
        env_app_dir
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    });
    if let Some(dir) = raw_override {
        ensure!(!dir.as_os_str().is_empty(), "`--app-dir` cannot be empty");
        let abs = if dir.is_absolute() {
            dir
        } else {
            std::env::current_dir()
                .context("resolve current directory for `--app-dir`")?
                .join(dir)
        };
        if std::fs::symlink_metadata(&abs).is_ok() {
            ensure!(
                std::fs::metadata(&abs).is_ok_and(|m| m.is_dir()),
                "`--app-dir` path `{}` exists and is not a directory",
                abs.display()
            );
        }
        return canonicalize_with_existing_ancestor(&abs);
    }

    if let Some(app_path) = enclosing_app
        && let Some(parent) = app_path.parent()
    {
        return canonicalize_with_existing_ancestor(parent);
    }

    if cfg!(target_os = "macos") {
        let system_apps = Path::new("/Applications");
        if dir_is_writable(system_apps) {
            return canonicalize_with_existing_ancestor(system_apps);
        }
    }

    let home = home_dir
        .context("cannot determine application installation directory; pass `--app-dir <DIR>`")?;
    canonicalize_with_existing_ancestor(&home.join("Applications"))
}

/// Extract XML `<key>...</key><string>...</string>` top-level pairs from `Info.plist`.
pub fn parse_plist_string_values(xml: &str) -> Result<BTreeMap<String, String>> {
    let mut map = BTreeMap::new();
    let mut rest = xml;
    while let Some(key_start) = rest.find("<key>") {
        let after_key_tag = &rest[key_start + 5..];
        let Some(key_end) = after_key_tag.find("</key>") else {
            bail!("malformed Info.plist: unclosed <key>");
        };
        let key = decode_xml_entities(after_key_tag[..key_end].trim());
        let after_key = &after_key_tag[key_end + 6..];
        let trimmed = after_key.trim_start();
        if let Some(after_str_tag) = trimmed.strip_prefix("<string>")
            && let Some(str_end) = after_str_tag.find("</string>")
        {
            let value = decode_xml_entities(after_str_tag[..str_end].trim());
            map.insert(key, value);
            rest = &after_str_tag[str_end + 9..];
            continue;
        }
        rest = after_key;
    }
    Ok(map)
}

fn decode_xml_entities(raw: &str) -> String {
    raw.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

/// Inspect existing `<app_dir>/Alan.app` and verify it is owned by `systems.thinksmart.alan`
/// unless `force` is set.
pub fn read_installed_app_info(app_path: &Path, force: bool) -> Result<Option<InstalledAppInfo>> {
    let meta = match std::fs::symlink_metadata(app_path) {
        Ok(m) => m,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(err).with_context(|| format!("inspect `{}`", app_path.display()));
        }
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        if force {
            return Ok(None);
        }
        bail!(
            "refusing to overwrite non-bundle path `{}` (re-run with `--force` to replace)",
            app_path.display()
        );
    }

    let plist_path = app_path.join("Contents").join("Info.plist");
    let xml = match std::fs::read_to_string(&plist_path) {
        Ok(content) => content,
        Err(err) if force => {
            let _ = err;
            return Ok(None);
        }
        Err(err) => {
            return Err(err).with_context(|| {
                format!(
                    "read `{}` to verify ownership of `{}` (re-run with `--force` to replace)",
                    plist_path.display(),
                    app_path.display()
                )
            });
        }
    };

    let props = parse_plist_string_values(&xml)?;
    let bundle_id = props.get("CFBundleIdentifier").map(String::as_str);
    if bundle_id != Some(ALAN_BUNDLE_ID) {
        if force {
            return Ok(None);
        }
        bail!(
            "existing `{}` has CFBundleIdentifier `{}` (expected `{ALAN_BUNDLE_ID}`; re-run with `--force` to replace)",
            app_path.display(),
            bundle_id.unwrap_or("<missing>")
        );
    }

    let version = props
        .get("CFBundleShortVersionString")
        .cloned()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "unknown".to_string());
    Ok(Some(InstalledAppInfo {
        path: app_path.to_path_buf(),
        version,
    }))
}

fn is_allowed_macosx_metadata_entry(norm: &str) -> bool {
    matches!(
        norm,
        "__MACOSX" | "__MACOSX/._Alan.app" | "__MACOSX/Alan.app"
    ) || norm.starts_with("__MACOSX/Alan.app/")
}

/// Validate `unzip -Z1` entry paths before extracting an `Alan.app` zip archive.
pub fn validate_app_zip_listing(listing: &str) -> Result<()> {
    let mut entry_count = 0usize;
    let mut has_gui = false;
    let mut has_cli = false;
    let mut has_plist = false;

    for raw_line in listing.lines() {
        let entry = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if entry.is_empty() {
            continue;
        }
        entry_count += 1;

        ensure!(
            !entry.chars().any(char::is_control),
            "app archive entry contains control characters"
        );
        ensure!(
            !entry.starts_with('/') && !entry.starts_with('\\') && !entry.contains('\\'),
            "refusing unsafe path in app archive: `{entry}`"
        );
        let bytes = entry.as_bytes();
        ensure!(
            !(bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'),
            "refusing unsafe drive-prefixed path in app archive: `{entry}`"
        );
        let trimmed = entry.strip_prefix("./").unwrap_or(entry);
        let norm = trimmed.trim_end_matches('/');
        if norm.is_empty() {
            continue;
        }
        ensure!(
            !norm.split('/').any(|seg| seg == ".."),
            "refusing path traversal (`..`) in app archive: `{entry}`"
        );
        ensure!(
            norm == "Alan.app"
                || norm.starts_with("Alan.app/")
                || is_allowed_macosx_metadata_entry(norm),
            "refusing archive entry outside `Alan.app/`: `{entry}`"
        );

        match norm {
            "Alan.app/Contents/MacOS/Alan" => has_gui = true,
            "Alan.app/Contents/Resources/bin/alan" => has_cli = true,
            "Alan.app/Contents/Info.plist" => has_plist = true,
            _ => {}
        }
    }

    ensure!(entry_count > 0, "app zip archive is empty");
    ensure!(
        has_gui && has_cli && has_plist,
        "app archive missing required `Alan.app` bundle entries"
    );
    Ok(())
}

/// Inspect, extract, and validate a downloaded `Alan.app` zip inside `staging_dir`.
pub fn inspect_and_extract_app_zip(
    zip_path: &Path,
    staging_dir: &Path,
    expected_version: &str,
    verify_codesign: bool,
) -> Result<PathBuf> {
    let list_out = Command::new("unzip")
        .arg("-Z1")
        .arg(zip_path)
        .output()
        .context("invoke `unzip -Z1` to inspect app archive")?;
    ensure!(
        list_out.status.success(),
        "`unzip -Z1` failed ({}): {}",
        list_out.status,
        String::from_utf8_lossy(&list_out.stderr).trim()
    );
    let listing =
        String::from_utf8(list_out.stdout).context("`unzip -Z1` emitted non-UTF-8 entry paths")?;
    validate_app_zip_listing(&listing)?;

    let extract_dir = staging_dir.join("app-extract");
    create_private_dir(&extract_dir)?;

    let extract_out = if cfg!(target_os = "macos") {
        Command::new("ditto")
            .arg("-xk")
            .arg(zip_path)
            .arg(&extract_dir)
            .output()
            .context("invoke `ditto -xk` to extract Alan.app")?
    } else {
        Command::new("unzip")
            .arg("-q")
            .arg(zip_path)
            .arg("-d")
            .arg(&extract_dir)
            .output()
            .context("invoke `unzip -q` to extract Alan.app")?
    };
    ensure!(
        extract_out.status.success(),
        "failed to extract Alan.app archive ({}): {}",
        extract_out.status,
        String::from_utf8_lossy(&extract_out.stderr).trim()
    );

    let staged_app = extract_dir.join("Alan.app");
    let app_meta = std::fs::symlink_metadata(&staged_app)
        .with_context(|| format!("inspect extracted `{}`", staged_app.display()))?;
    ensure!(
        app_meta.is_dir() && !app_meta.file_type().is_symlink(),
        "extracted `{}` is not a real directory",
        staged_app.display()
    );

    verify_no_escaping_symlinks(&staged_app, &staged_app)?;

    for rel in ["Contents/MacOS/Alan", "Contents/Resources/bin/alan"] {
        let bin = staged_app.join(rel);
        let meta = std::fs::symlink_metadata(&bin)
            .with_context(|| format!("inspect `{}` in extracted bundle", bin.display()))?;
        ensure!(
            meta.is_file() && !meta.file_type().is_symlink() && meta.len() > 0,
            "extracted bundle binary `{}` must be a non-empty regular file",
            bin.display()
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = meta.permissions();
            if perms.mode() & 0o111 == 0 {
                perms.set_mode(0o755);
                std::fs::set_permissions(&bin, perms)?;
            }
        }
    }

    let plist_xml = std::fs::read_to_string(staged_app.join("Contents").join("Info.plist"))
        .context("read extracted Alan.app/Contents/Info.plist")?;
    let props = parse_plist_string_values(&plist_xml)?;
    ensure!(
        props.get("CFBundleIdentifier").map(String::as_str) == Some(ALAN_BUNDLE_ID),
        "extracted Alan.app has unexpected CFBundleIdentifier `{}`",
        props
            .get("CFBundleIdentifier")
            .map(String::as_str)
            .unwrap_or("<missing>")
    );
    ensure!(
        props.get("CFBundleShortVersionString").map(String::as_str) == Some(expected_version),
        "extracted Alan.app version `{}` does not match manifest version `{expected_version}`",
        props
            .get("CFBundleShortVersionString")
            .map(String::as_str)
            .unwrap_or("<missing>")
    );

    if cfg!(target_os = "macos") && verify_codesign {
        let verify = Command::new("codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(&staged_app)
            .output()
            .context("invoke `codesign --verify` on extracted Alan.app")?;
        ensure!(
            verify.status.success(),
            "`codesign --verify --deep --strict` failed for extracted Alan.app: {}",
            String::from_utf8_lossy(&verify.stderr).trim()
        );
    }

    Ok(staged_app)
}

fn verify_no_escaping_symlinks(bundle_root: &Path, dir: &Path) -> Result<()> {
    for entry in std::fs::read_dir(dir)
        .with_context(|| format!("scan extracted bundle directory `{}`", dir.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            let link_target = std::fs::read_link(&path)?;
            ensure!(
                !link_target.is_absolute(),
                "extracted bundle symlink `{}` uses absolute target `{}`",
                path.display(),
                link_target.display()
            );
            let parent = path.parent().unwrap_or(bundle_root);
            let resolved = normalize_lexical_path(&parent.join(&link_target));
            ensure!(
                resolved.starts_with(bundle_root),
                "extracted bundle symlink `{}` escapes Alan.app/ (`{}`)",
                path.display(),
                link_target.display()
            );
        } else if meta.is_dir() {
            verify_no_escaping_symlinks(bundle_root, &path)?;
        }
    }
    Ok(())
}

fn normalize_lexical_path(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                } else {
                    out.push(comp);
                }
            }
            other => out.push(other),
        }
    }
    out
}

fn copy_bundle_tree(src: &Path, dst: &Path) -> Result<()> {
    if cfg!(target_os = "macos") {
        let out = Command::new("ditto")
            .arg(src)
            .arg(dst)
            .output()
            .with_context(|| format!("copy Alan.app bundle to staging `{}`", dst.display()))?;
        ensure!(
            out.status.success(),
            "`ditto` staging failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        );
        return Ok(());
    }
    copy_dir_recursive(src, dst)
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        let meta = std::fs::symlink_metadata(&src_path)?;
        if meta.file_type().is_symlink() {
            #[cfg(unix)]
            {
                let target = std::fs::read_link(&src_path)?;
                std::os::unix::fs::symlink(target, &dst_path)?;
            }
        } else if meta.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else {
            std::fs::copy(&src_path, &dst_path)?;
            std::fs::set_permissions(&dst_path, meta.permissions())?;
        }
    }
    Ok(())
}

/// Atomically install `staged_app` into `<app_dir>/Alan.app` with rollback on failure.
pub fn atomic_install_app_bundle(
    app_dir: &Path,
    staged_app: &Path,
    force: bool,
) -> Result<PathBuf> {
    let _lock = AppInstallLock::acquire(app_dir)?;
    let dest_app = app_dir.join("Alan.app");
    let _ = read_installed_app_info(&dest_app, force)?;

    let run_id = uuid::Uuid::new_v4();
    let staging_app = app_dir.join(format!(".Alan.app.staging.{run_id}"));
    let backup_app = app_dir.join(format!(".Alan.app.backup.{run_id}"));
    let _cleanup = AppSwapCleanupGuard {
        staging_app: staging_app.clone(),
        backup_app: backup_app.clone(),
    };

    copy_bundle_tree(staged_app, &staging_app)?;

    let had_prior = std::fs::symlink_metadata(&dest_app).is_ok();
    if had_prior {
        std::fs::rename(&dest_app, &backup_app)
            .with_context(|| format!("back up existing `{}`", dest_app.display()))?;
    }

    if let Err(err) = std::fs::rename(&staging_app, &dest_app) {
        if had_prior {
            let _ = std::fs::rename(&backup_app, &dest_app);
        }
        return Err(err).with_context(|| format!("publish `{}`", dest_app.display()));
    }

    Ok(dest_app)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_bundle(root: &Path, bundle_id: &str, version: &str) -> PathBuf {
        let app = root.join("Alan.app");
        let macos = app.join("Contents").join("MacOS");
        let bin = app.join("Contents").join("Resources").join("bin");
        std::fs::create_dir_all(&macos).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(macos.join("Alan"), b"#!/bin/sh\necho gui\n").unwrap();
        std::fs::write(bin.join("alan"), b"#!/bin/sh\necho cli\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(macos.join("Alan"), std::fs::Permissions::from_mode(0o755))
                .unwrap();
            std::fs::set_permissions(bin.join("alan"), std::fs::Permissions::from_mode(0o755))
                .unwrap();
        }
        let plist = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\n  <key>CFBundleIdentifier</key>\n  <string>{bundle_id}</string>\n  <key>CFBundleShortVersionString</key>\n  <string>{version}</string>\n</dict></plist>\n"
        );
        std::fs::write(app.join("Contents").join("Info.plist"), plist).unwrap();
        app
    }

    #[test]
    fn detects_enclosing_app_bundle_for_bundled_cli() {
        let temp = tempfile::tempdir().unwrap();
        let app = create_bundle(temp.path(), ALAN_BUNDLE_ID, "0.2.0");
        let canonical_app = std::fs::canonicalize(&app).unwrap();
        let bundled = app.join("Contents/Resources/bin/alan");
        assert_eq!(
            detect_enclosing_app_bundle(Some(&bundled)),
            Some(canonical_app.clone())
        );

        #[cfg(unix)]
        {
            let local_bin = temp.path().join("local-bin");
            std::fs::create_dir_all(&local_bin).unwrap();
            let linked = local_bin.join("alan");
            std::os::unix::fs::symlink(&bundled, &linked).unwrap();
            assert_eq!(
                detect_enclosing_app_bundle(Some(&linked)),
                Some(canonical_app)
            );
        }

        let standalone = temp.path().join(".local/bin/alan");
        assert_eq!(detect_enclosing_app_bundle(Some(&standalone)), None);
    }

    #[test]
    fn resolves_app_install_dir_by_precedence() {
        let temp = tempfile::tempdir().unwrap();
        let explicit = temp.path().join("explicit-apps");
        let env_dir = temp.path().join("env-apps");
        let home = temp.path().join("home");
        let enclosing = temp.path().join("Custom/Alan.app");
        std::fs::create_dir_all(&explicit).unwrap();
        std::fs::create_dir_all(&env_dir).unwrap();
        std::fs::create_dir_all(&home).unwrap();

        assert_eq!(
            resolve_app_install_dir(
                Some(&explicit),
                Some(env_dir.to_str().unwrap()),
                Some(&enclosing),
                Some(&home)
            )
            .unwrap(),
            std::fs::canonicalize(&explicit).unwrap()
        );
        assert_eq!(
            resolve_app_install_dir(
                None,
                Some(env_dir.to_str().unwrap()),
                Some(&enclosing),
                Some(&home)
            )
            .unwrap(),
            std::fs::canonicalize(&env_dir).unwrap()
        );
        assert_eq!(
            resolve_app_install_dir(None, None, Some(&enclosing), Some(&home)).unwrap(),
            canonicalize_with_existing_ancestor(&temp.path().join("Custom")).unwrap()
        );
    }

    #[test]
    fn validates_zip_listings_and_bundle_ownership_cleanly() {
        let valid = "Alan.app/\nAlan.app/Contents/Info.plist\nAlan.app/Contents/MacOS/Alan\nAlan.app/Contents/Resources/bin/alan\n";
        assert!(validate_app_zip_listing(valid).is_ok());

        let valid_macosx = "__MACOSX/\n__MACOSX/._Alan.app\n__MACOSX/Alan.app/Contents/._Info.plist\nAlan.app/\nAlan.app/Contents/Info.plist\nAlan.app/Contents/MacOS/Alan\nAlan.app/Contents/Resources/bin/alan\n";
        assert!(validate_app_zip_listing(valid_macosx).is_ok());

        for bad in [
            "",
            "/Alan.app/Contents/Info.plist",
            "Alan.app/../../escape",
            "Evil.app/Contents/Info.plist\nAlan.app/Contents/MacOS/Alan\nAlan.app/Contents/Resources/bin/alan\nAlan.app/Contents/Info.plist",
            "__MACOSX/Other.app/._Info.plist\nAlan.app/Contents/Info.plist\nAlan.app/Contents/MacOS/Alan\nAlan.app/Contents/Resources/bin/alan",
            "Alan.app/Contents/Info.plist\nAlan.app/Contents/MacOS/Alan",
        ] {
            assert!(
                validate_app_zip_listing(bad).is_err(),
                "expected err for `{bad}`"
            );
        }

        let temp = tempfile::tempdir().unwrap();
        let app_dir = temp.path().join("Apps");
        std::fs::create_dir_all(&app_dir).unwrap();
        let foreign = create_bundle(&app_dir, "com.example.other", "1.0.0");
        assert!(read_installed_app_info(&foreign, false).is_err());
        assert!(read_installed_app_info(&foreign, true).unwrap().is_none());

        let staged_root = temp.path().join("stage");
        let staged = create_bundle(&staged_root, ALAN_BUNDLE_ID, "0.3.0");
        let installed = atomic_install_app_bundle(&app_dir, &staged, true).unwrap();
        assert_eq!(
            read_installed_app_info(&installed, false)
                .unwrap()
                .unwrap()
                .version,
            "0.3.0"
        );
    }

    #[cfg(unix)]
    #[test]
    fn rejects_escaping_symlinks_inside_bundle() {
        let temp = tempfile::tempdir().unwrap();
        let app = create_bundle(temp.path(), ALAN_BUNDLE_ID, "0.2.0");
        std::os::unix::fs::symlink("../../../outside", app.join("Contents/MacOS/escape")).unwrap();
        assert!(verify_no_escaping_symlinks(&app, &app).is_err());
    }

    #[test]
    fn enclosing_bundle_requires_app_artifact_or_explicit_install_dir() {
        let temp = tempfile::tempdir().unwrap();
        let enclosing = temp.path().join("Alan.app");
        let err = resolve_app_update_plan(
            None,
            "0.2.0",
            "aarch64-apple-darwin",
            false,
            false,
            false,
            None,
            None,
            Some(&enclosing),
            Some(temp.path()),
            false,
            false,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("--install-dir"));

        assert!(
            resolve_app_update_plan(
                None,
                "0.2.0",
                "aarch64-apple-darwin",
                false,
                false,
                false,
                None,
                None,
                None,
                Some(temp.path()),
                false,
                false,
            )
            .unwrap()
            .is_none()
        );
    }

    #[test]
    fn guards_against_automatic_app_downgrade() {
        let temp = tempfile::tempdir().unwrap();
        let app_dir = temp.path().join("Apps");
        std::fs::create_dir_all(&app_dir).unwrap();
        create_bundle(&app_dir, ALAN_BUNDLE_ID, "0.3.0");

        let artifact = super::super::TargetArtifact {
            asset: "Alan-0.2.0-aarch64-apple-darwin.zip".to_string(),
            url: "https://example.invalid/Alan.zip".to_string(),
            sha256: "a".repeat(64),
            size: 123,
            signed: false,
            notarized: false,
            app: None,
        };

        // Ordinary standalone update leaves newer installed Alan.app untouched.
        let plan = resolve_app_update_plan(
            Some(&artifact),
            "0.2.0",
            "aarch64-apple-darwin",
            false,
            false,
            false,
            Some(&app_dir),
            None,
            None,
            Some(temp.path()),
            false,
            false,
        )
        .unwrap()
        .unwrap();
        assert!(!plan.needs_install);

        // Explicit --app, explicit --version without --force, or enclosing bundle refuses downgrade.
        for (explicit_app, explicit_version, enclosing) in [
            (true, false, None),
            (false, true, None),
            (false, false, Some(app_dir.join("Alan.app"))),
        ] {
            let err = resolve_app_update_plan(
                Some(&artifact),
                "0.2.0",
                "aarch64-apple-darwin",
                explicit_app,
                false,
                explicit_version,
                Some(&app_dir),
                None,
                enclosing.as_deref(),
                Some(temp.path()),
                false,
                false,
            )
            .unwrap_err()
            .to_string();
            assert!(err.contains("refusing to downgrade"), "err was: {err}");
        }

        // Explicit --version + --force or channel switch permits installing older version.
        for (explicit_version, force, is_channel_switch) in
            [(true, true, false), (false, false, true)]
        {
            let allowed = resolve_app_update_plan(
                Some(&artifact),
                "0.2.0",
                "aarch64-apple-darwin",
                false,
                false,
                explicit_version,
                Some(&app_dir),
                None,
                None,
                Some(temp.path()),
                force,
                is_channel_switch,
            )
            .unwrap()
            .unwrap();
            assert!(allowed.needs_install);
        }
    }

    #[test]
    fn enclosing_bundle_rejects_conflicting_app_dir() {
        let temp = tempfile::tempdir().unwrap();
        let dir_a = temp.path().join("AppsA");
        let dir_b = temp.path().join("AppsB");
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();
        let enclosing = create_bundle(&dir_a, ALAN_BUNDLE_ID, "0.2.0");
        let artifact = super::super::TargetArtifact {
            asset: "Alan-0.3.0-aarch64-apple-darwin.zip".to_string(),
            url: "https://example.invalid/Alan.zip".to_string(),
            sha256: "a".repeat(64),
            size: 123,
            signed: false,
            notarized: false,
            app: None,
        };
        for (exp, env_v) in [(Some(dir_b.as_path()), None), (None, dir_b.to_str())] {
            let err = resolve_app_update_plan(
                Some(&artifact),
                "0.3.0",
                "aarch64-apple-darwin",
                false,
                false,
                false,
                exp,
                env_v,
                Some(&enclosing),
                Some(temp.path()),
                false,
                false,
            )
            .unwrap_err()
            .to_string();
            assert!(
                err.contains("--app-dir") && err.contains("--install-dir"),
                "{err}"
            );
        }
        let ok = resolve_app_update_plan(
            Some(&artifact),
            "0.3.0",
            "aarch64-apple-darwin",
            false,
            false,
            false,
            Some(&dir_a),
            None,
            Some(&enclosing),
            Some(temp.path()),
            false,
            false,
        )
        .unwrap()
        .unwrap();
        assert_eq!(ok.app_dir, std::fs::canonicalize(&dir_a).unwrap());
    }
}
