//! Build the public release index from verified assets, in configured target order.
use super::*;
use serde_json::json;
use std::collections::BTreeMap;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

#[derive(clap::Args, Default)]
pub(super) struct Options {
    #[arg(long)]
    pub assets_dir: PathBuf,
    #[arg(long)]
    pub version: String,
    #[arg(long)]
    pub tag: Option<String>,
    #[arg(long, default_value = "stable")]
    pub channel: String,
    #[arg(long)]
    pub commit: Option<String>,
    #[arg(long)]
    pub target_sha: Option<String>,
    #[arg(long)]
    pub promoted_from: Option<String>,
    #[arg(long,default_value=REPO)]
    pub repo: String,
    #[arg(long)]
    pub published_at: Option<String>,
    #[arg(long)]
    pub installer_url: Option<String>,
    #[arg(long)]
    pub release_url: Option<String>,
    #[arg(long)]
    pub notes_url: Option<String>,
    #[arg(long)]
    pub download_base_url: Option<String>,
    #[arg(long)]
    pub targets: Option<String>,
    #[arg(long)]
    pub signed_targets: Option<String>,
    #[arg(long)]
    pub notarized_targets: Option<String>,
    #[arg(long)]
    pub require_app_targets: Option<String>,
    #[arg(long)]
    pub require_host_targets: Option<String>,
    #[arg(long)]
    pub require_apple_notarized: bool,
    #[arg(long)]
    pub verify_archives: bool,
    #[arg(long, alias = "latest-json")]
    pub output_manifest: Option<PathBuf>,
    #[arg(long, alias = "checksums")]
    pub output_checksums: Option<PathBuf>,
}

fn unique(dir: &Path, name: &str) -> Result<Option<PathBuf>> {
    let mut found = None;
    for item in fs::read_dir(dir)? {
        let item = item?;
        let candidate = if item.file_name() == name {
            regular(&item.path())?;
            Some(item.path())
        } else if item.file_type()?.is_dir() {
            unique(&item.path(), name)?
        } else {
            None
        };
        if let Some(path) = candidate {
            ensure!(
                found.replace(path).is_none(),
                "Ambiguous duplicate files named {name}"
            );
        }
    }
    Ok(found)
}

fn signing(
    dir: &Path,
    target: &str,
    suffix: &str,
    signed_override: bool,
    notarized_override: bool,
) -> Result<(bool, bool)> {
    let mut signed = None;
    let mut notarized = None;
    if let Some(path) = unique(dir, &format!("signing-proof{suffix}-{target}.txt"))? {
        let text = fs::read_to_string(path)?;
        for line in text.lines().map(str::trim) {
            match line {
                "signed=true" => signed = Some(true),
                "signed=false" => signed = Some(false),
                "notarized=true" | "notary_status=Accepted" => notarized = Some(true),
                "notarized=false" if notarized.is_none() => notarized = Some(false),
                _ => {}
            }
        }
        if text.contains("Signature=adhoc") {
            signed = Some(false);
        } else if signed.is_none()
            && text.contains("Authority=Developer ID Application:")
            && text.contains("satisfies its Designated Requirement")
        {
            signed = Some(true);
        }
    }
    if let Some(path) = unique(dir, &format!("notary{suffix}-{target}.json"))? {
        notary(&path)?;
        notarized = Some(true);
    }
    ensure!(
        !signed_override || signed != Some(false),
        "Proof for {target} records unsigned/ad-hoc"
    );
    ensure!(
        !notarized_override || notarized != Some(false),
        "Proof for {target} records unnotarized"
    );
    Ok((
        signed.unwrap_or(signed_override),
        notarized.unwrap_or(notarized_override),
    ))
}

fn optional(s: &Option<String>) -> Option<&str> {
    s.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

pub(super) fn generate(args: Options) -> Result<Value> {
    let dir = &args.assets_dir;
    ensure!(dir.is_dir(), "Missing assets directory: {}", dir.display());
    let version = args.version.trim();
    ensure!(
        !version.starts_with(['v', 'V']),
        "version must not start with 'v'"
    );
    ensure!(
        !version.is_empty()
            && !version.contains(char::is_whitespace)
            && !version.contains(['/', '\\']),
        "Invalid release version"
    );
    let channel = args.channel.as_str();
    let expected = format!("v{version}");
    let tag = args
        .tag
        .as_deref()
        .map(str::trim)
        .unwrap_or(if channel == "beta" { "beta" } else { &expected });
    match channel {
        "stable" => ensure!(
            tag == expected,
            "Tag {tag} does not match version {version}"
        ),
        "beta" => {
            ensure!(
                version
                    .split_once('-')
                    .is_some_and(|(_, pre)| !pre.is_empty()),
                "Beta version needs pre-release suffix"
            );
            ensure!(
                tag == "beta" || tag == expected,
                "Beta tag must be 'beta' or '{expected}'"
            );
        }
        _ => anyhow::bail!("Invalid channel: {channel}"),
    }
    let commit = optional(&args.commit);
    ensure!(
        commit.is_none_or(|c| !c.contains(char::is_whitespace)),
        "commit contains whitespace"
    );
    let target_sha = optional(&args.target_sha).map(str::to_ascii_lowercase);
    if let Some(sha) = &target_sha {
        ensure!(hex(sha, 40), "target_sha must be a 40-char hex Git SHA");
        ensure!(
            commit.is_none_or(|c| sha.starts_with(&c.to_lowercase())),
            "target_sha does not start with commit"
        );
    }
    let promoted = optional(&args.promoted_from);
    if let Some(source) = promoted {
        ensure!(
            channel == "stable",
            "promoted_from is only valid for stable releases"
        );
        let pre = semver::Version::parse(source).context("Invalid promoted_from")?;
        ensure!(
            !pre.pre.is_empty()
                && pre.build.is_empty()
                && source.split('-').next() == Some(version),
            "promoted_from requires prerelease with matching base version"
        );
    }
    let published_at = match args.published_at {
        Some(s) => s.trim().to_owned(),
        None => OffsetDateTime::now_utc()
            .replace_nanosecond(0)?
            .format(&Rfc3339)?,
    };
    ensure!(
        published_at.ends_with('Z')
            && published_at.as_bytes().get(10) == Some(&b'T')
            && OffsetDateTime::parse(&published_at, &Rfc3339).is_ok(),
        "Invalid published_at, expected RFC3339 UTC"
    );
    let targets = csv(args.targets.as_deref(), &TARGETS)?;
    ensure!(!targets.is_empty(), "At least one target is required");
    let subset = |raw: Option<&str>| -> Result<Vec<String>> {
        let subset = csv(raw, &[])?;
        ensure!(
            subset.iter().all(|t| targets.contains(t)),
            "Unknown target in {raw:?}"
        );
        Ok(subset)
    };
    let signed_targets = subset(args.signed_targets.as_deref())?;
    let notarized_targets = subset(args.notarized_targets.as_deref())?;
    let apps = subset(args.require_app_targets.as_deref())?;
    let hosts = subset(args.require_host_targets.as_deref())?;
    let repo_url = format!(
        "https://github.com/{}/releases",
        args.repo.trim_matches('/')
    );
    let release = args
        .release_url
        .unwrap_or_else(|| format!("{repo_url}/tag/{tag}"));
    let notes = args.notes_url.as_deref().unwrap_or(&release);
    let download = args
        .download_base_url
        .unwrap_or_else(|| format!("{repo_url}/download/{tag}"));
    let installer = args
        .installer_url
        .as_deref()
        .unwrap_or("https://alanworks.app/install.sh");
    let mut doc = json!({
        "schema_version":1,"product":"alan","channel":channel,"version":version,
        "tag":tag,"published_at":published_at,"release_url":release,"notes_url":notes,
        "installer_url":installer
    });
    if let Some(c) = commit {
        doc["commit"] = json!(c);
    }
    if let Some(sha) = &target_sha {
        doc["target_sha"] = json!(sha);
    }
    if let Some(source) = promoted {
        doc["promoted_from"] = json!(source);
    }
    let mut checksums = BTreeMap::new();
    for (section, prefix, suffix, extension) in [
        ("targets", "alan", "", "tar.gz"),
        ("host_bundles", "alan-host", "-host", "tar.gz"),
        ("apps", "Alan", "-app", "zip"),
    ] {
        let mut records = json!({});
        for target in &targets {
            let apple = target.ends_with("-apple-darwin");
            let app = section == "apps";
            if app && !apple && !apps.contains(target) {
                continue;
            }
            let asset = format!("{prefix}-{version}-{target}.{extension}");
            let Some(path) = unique(dir, &asset)? else {
                ensure!(
                    section != "targets",
                    "Missing release archives for target {target}"
                );
                ensure!(
                    !app || !apps.contains(target),
                    "Missing required app bundle: {asset}"
                );
                ensure!(
                    app || !hosts.contains(target),
                    "Missing required host bundle: {asset}"
                );
                continue;
            };
            let size = regular(&path)?.len();
            ensure!(size > 0, "Archive {asset} is empty");
            let sha = file_sha(&path)?;
            if let Some(side) = unique(dir, &format!("{asset}.sha256"))? {
                sidecar(&side, &asset, &sha)?;
            }
            if args.verify_archives {
                if app {
                    archive::verify_app(&path, version, channel, false)?;
                } else {
                    archive::verify_tar(&path, version, target, channel, promoted)?;
                }
            }
            let (signed, notarized) = signing(
                dir,
                target,
                suffix,
                signed_targets.contains(target),
                notarized_targets.contains(target),
            )?;
            if args.require_apple_notarized && (app || apple) {
                ensure!(signed && notarized, "{asset} must be signed and notarized");
            }
            records[target] = json!({
                "asset":asset,"url":format!("{}/{asset}",download.trim_end_matches('/')),
                "sha256":sha,"size":size,"signed":signed,"notarized":notarized
            });
            checksums.insert(asset, sha);
        }
        if records.as_object().is_some_and(|r| !r.is_empty()) {
            doc[section] = records;
        }
    }
    let latest = args
        .output_manifest
        .unwrap_or_else(|| dir.join("latest.json"));
    let sums = args
        .output_checksums
        .unwrap_or_else(|| dir.join("checksums.txt"));
    atomic(&sums, |f| {
        for (name, hash) in checksums {
            writeln!(f, "{hash}  {name}")?;
        }
        Ok(())
    })?;
    write_json(&latest, &doc)?;
    println!(
        "Wrote {} and {} ({} targets)",
        latest.display(),
        sums.display(),
        targets.len()
    );
    Ok(doc)
}
