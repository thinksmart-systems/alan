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
    pub bundle_version: Option<String>,
    pub build_commit: Option<String>,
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
    pub matches_candidate: bool,
    pub verify_codesign: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct AppVersionContext<'a> {
    pub manifest_channel: Option<super::ReleaseChannel>,
    pub manifest_commit: Option<&'a str>,
    pub configured_channel: Option<super::ReleaseChannel>,
    pub selected_channel: Option<super::ReleaseChannel>,
    pub explicit_channel_arg: Option<super::ReleaseChannel>,
    pub enclosing_commit: Option<&'a str>,
    pub enclosing_receipt: Option<(&'a str, super::ReleaseChannel, Option<&'a str>)>,
    pub system_store: Option<&'a alan_os_host::SystemStorePaths>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChannelNeutralBetaRelation {
    Upgrade,
    SameBuild,
    Downgrade,
}

/// Return `true` when `Info.plist`'s `CFBundleShortVersionString` matches `expected_version`
/// directly, or matches its base SemVer `X.Y.Z` for channel-neutral prerelease (`beta`) bundles.
pub(super) fn app_bundle_version_matches(actual: &str, expected: &str) -> bool {
    if actual == expected {
        return true;
    }
    if let Ok(expected_sv) = super::parse_semver(expected)
        && !expected_sv.pre.is_empty()
    {
        let base = format!(
            "{}.{}.{}",
            expected_sv.major, expected_sv.minor, expected_sv.patch
        );
        return actual == base;
    }
    false
}

fn parse_beta_run_number(ver: &super::semver::SemVer) -> Option<u64> {
    use super::semver::PreReleaseId;
    // Matches `beta.<YYYYMMDD>.<run_number>` produced by `release-beta.yml`.
    match ver.pre.as_slice() {
        [
            PreReleaseId::AlphaNumeric(tag),
            PreReleaseId::Numeric(yyyymmdd),
            PreReleaseId::Numeric(run),
        ] if tag == "beta" && (10_000_000..=99_999_999).contains(yyyymmdd) && *run > 0 => {
            Some(*run)
        }
        _ => None,
    }
}

fn classify_channel_neutral_beta_app(
    installed: &InstalledAppInfo,
    app_commit: Option<&str>,
    manifest_commit: Option<&str>,
    target_ver: &super::semver::SemVer,
    selected_channel: Option<super::ReleaseChannel>,
    app_is_channel_switch: bool,
) -> ChannelNeutralBetaRelation {
    if app_is_channel_switch {
        return ChannelNeutralBetaRelation::Upgrade;
    }
    let bundle_build = installed
        .bundle_version
        .as_deref()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .filter(|&n| n > 0);
    let candidate_build = parse_beta_run_number(target_ver);
    if let (Some(inst_n), Some(cand_n)) = (bundle_build, candidate_build) {
        if inst_n > cand_n {
            return ChannelNeutralBetaRelation::Downgrade;
        }
        if inst_n < cand_n {
            return ChannelNeutralBetaRelation::Upgrade;
        }
        return match (app_commit, manifest_commit) {
            (Some(ac), Some(mc)) if !super::receipt::commits_match(ac, mc) => {
                ChannelNeutralBetaRelation::Upgrade
            }
            _ => ChannelNeutralBetaRelation::SameBuild,
        };
    }
    if let (Some(ac), Some(mc)) = (app_commit, manifest_commit) {
        return if super::receipt::commits_match(ac, mc) {
            ChannelNeutralBetaRelation::SameBuild
        } else {
            ChannelNeutralBetaRelation::Upgrade
        };
    }
    if selected_channel == Some(super::ReleaseChannel::Beta) {
        ChannelNeutralBetaRelation::Upgrade
    } else {
        ChannelNeutralBetaRelation::Downgrade
    }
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
    version_ctx: AppVersionContext<'_>,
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
    let has_bundled_cli = app_path.join("Contents/Resources/bin/alan").is_file();

    let (current_version, needs_install, matches_candidate) = if let Some(info) =
        installed.as_ref().filter(|_| has_bundled_cli)
    {
        let store_receipt = version_ctx.system_store.and_then(|store| {
            super::receipt::read_matching_app_receipt_in(
                store,
                &app_path,
                &info.version,
                info.build_commit.as_deref(),
            )
        });
        let is_enclosing = enclosing_app.is_some_and(|e| {
            e == app_path.as_path()
                || canonicalize_with_existing_ancestor(e).ok().as_deref()
                    == Some(app_path.as_path())
        });
        let (app_receipt_ver, app_receipt_ch, app_receipt_commit) =
            if let Some((rec, ch)) = store_receipt.as_ref() {
                (Some(rec.version.as_str()), Some(*ch), rec.commit.as_deref())
            } else if is_enclosing
                && let Some((rv, rch, rc)) = version_ctx.enclosing_receipt
                && app_bundle_version_matches(&info.version, rv)
            {
                (Some(rv), Some(rch), rc)
            } else {
                (None, None, None)
            };

        let current_version = app_receipt_ver.unwrap_or(&info.version).to_string();
        let info_sv = super::parse_semver(&info.version).ok();
        let app_channel = app_receipt_ch.or_else(|| {
            let inferred_beta = info_sv.as_ref().is_some_and(|sv| !sv.pre.is_empty())
                || (info_sv.as_ref().is_some_and(|sv| sv.pre.is_empty())
                    && version_ctx.configured_channel == Some(super::ReleaseChannel::Beta)
                    && version_ctx.manifest_channel == Some(super::ReleaseChannel::Stable)
                    && version_ctx.selected_channel == Some(super::ReleaseChannel::Stable));
            inferred_beta.then_some(super::ReleaseChannel::Beta)
        });
        let app_commit = info
            .build_commit
            .as_deref()
            .or(app_receipt_commit)
            .or_else(|| {
                is_enclosing
                    .then_some(version_ctx.enclosing_commit)
                    .flatten()
            })
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let manifest_commit = version_ctx
            .manifest_commit
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let same_base_semver = info_sv.as_ref().is_some_and(|sv| {
            (sv.major, sv.minor, sv.patch) == (target_ver.major, target_ver.minor, target_ver.patch)
        });
        let app_same_commit = !explicit_version
            && same_base_semver
            && info_sv.as_ref().is_some_and(|sv| sv.pre.is_empty())
            && app_commit.is_some()
            && manifest_commit.is_some()
            && app_commit
                .zip(manifest_commit)
                .is_some_and(|(ac, mc)| super::receipt::commits_match(ac, mc));
        let app_is_channel_switch = match (app_channel, version_ctx.manifest_channel) {
            (Some(inst_ch), Some(cand_ch)) => {
                version_ctx.selected_channel == Some(cand_ch)
                    && inst_ch != cand_ch
                    && !(explicit_version && version_ctx.explicit_channel_arg.is_none())
            }
            _ => is_channel_switch,
        };

        let (needs, matched) = if app_same_commit {
            (force, true)
        } else {
            match super::parse_semver(&current_version).ok() {
                Some(installed_ver)
                    if !explicit_version
                        && version_ctx.manifest_channel == Some(super::ReleaseChannel::Beta)
                        && !target_ver.pre.is_empty()
                        && installed_ver.pre.is_empty()
                        && (target_ver.major, target_ver.minor, target_ver.patch)
                            == (
                                installed_ver.major,
                                installed_ver.minor,
                                installed_ver.patch,
                            ) =>
                {
                    match classify_channel_neutral_beta_app(
                        info,
                        app_commit,
                        manifest_commit,
                        &target_ver,
                        version_ctx.selected_channel,
                        app_is_channel_switch,
                    ) {
                        ChannelNeutralBetaRelation::Upgrade => (true, false),
                        ChannelNeutralBetaRelation::SameBuild => (force, true),
                        ChannelNeutralBetaRelation::Downgrade => {
                            if explicit_app || is_enclosing {
                                bail!(
                                    "refusing to downgrade `Alan.app` from `{current_version}` to `{manifest_version}` (pass both `--version {manifest_version}` and `--force` to allow downgrade)"
                                );
                            }
                            (false, false)
                        }
                    }
                }
                Some(installed_ver) if target_ver < installed_ver => {
                    if app_is_channel_switch || (explicit_version && force) {
                        (true, false)
                    } else if explicit_app || explicit_version || is_enclosing {
                        bail!(
                            "refusing to downgrade `Alan.app` from `{current_version}` to `{manifest_version}` (pass both `--version {manifest_version}` and `--force` to allow downgrade)"
                        );
                    } else {
                        (false, false)
                    }
                }
                Some(installed_ver) if target_ver == installed_ver => {
                    let receiptless_commit_mismatch = app_receipt_ver.is_none()
                        && version_ctx.manifest_channel == Some(super::ReleaseChannel::Stable)
                        && target_ver.pre.is_empty()
                        && app_commit.is_some_and(super::receipt::is_git_commit_hex)
                        && manifest_commit.is_some_and(super::receipt::is_git_commit_hex)
                        && !app_commit
                            .zip(manifest_commit)
                            .is_some_and(|(ac, mc)| super::receipt::commits_match(ac, mc));
                    if receiptless_commit_mismatch {
                        (true, false)
                    } else {
                        (force || app_is_channel_switch, true)
                    }
                }
                Some(_) | None => (true, false),
            }
        };
        (Some(current_version), needs, matched)
    } else {
        (installed.map(|info| info.version), true, false)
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
        matches_candidate,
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
    let bundle_version = props
        .get("CFBundleVersion")
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());
    let build_commit = props
        .get("AlanBuildCommit")
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());
    Ok(Some(InstalledAppInfo {
        path: app_path.to_path_buf(),
        version,
        bundle_version,
        build_commit,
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
        props
            .get("CFBundleShortVersionString")
            .is_some_and(|actual| app_bundle_version_matches(actual, expected_version)),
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
#[path = "app_bundle_tests.rs"]
mod tests;
