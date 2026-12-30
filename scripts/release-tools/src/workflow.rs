//! Local transformations for GitHub Actions. Uploads and deletions remain
//! explicit steps in the workflows; this binary accepts API responses on stdin.
use super::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    process::Command,
};

const LEGACY_MAC: &str = "x86_64-apple-darwin";

pub(super) fn prepare(channel: &str) -> Result<()> {
    let mut version = workspace_version(&fs::read_to_string("Cargo.toml")?)?;
    let sha = env::var("GITHUB_SHA")?;
    let sha = sha.trim();
    ensure!(hex(sha, 40), "Invalid GITHUB_SHA");
    let event = env::var("EVENT_NAME")?;
    let flag = |key: &str, default: bool| {
        env::var(key)
            .map(|s| s.eq_ignore_ascii_case("true"))
            .unwrap_or(default)
    };
    let publish = match event.as_str() {
        "push" => true,
        "schedule" => {
            ensure!(
                channel == "beta",
                "Unsupported event for {channel}: {event}"
            );
            true
        }
        "workflow_dispatch" => !flag("INPUT_DRY_RUN", true),
        _ => anyhow::bail!("Unsupported event: {event}"),
    };
    let sign = publish || flag("INPUT_SIGN_MACOS", false);
    let expected = format!("v{version}");
    let tag = match channel {
        "beta" => {
            let mut base = semver::Version::parse(&version)?;
            loop {
                let candidate_tag = format!("refs/tags/v{base}");
                let tag = Command::new("git")
                    .args(["rev-parse", "-q", "--verify", &candidate_tag])
                    .output()?;
                ensure!(
                    matches!(tag.status.code(), Some(0 | 1)),
                    "Failed to inspect tag v{base}"
                );
                if !tag.status.success() {
                    break;
                }
                base.patch = base.patch.checked_add(1).context("Invalid patch")?;
            }
            version = base.to_string();
            let run = env::var("RUN_NUMBER")?.trim().parse::<u64>()?;
            ensure!(run > 0, "Invalid run number");
            version = format!(
                "{version}-beta.{}.{run}",
                time::OffsetDateTime::now_utc()
                    .date()
                    .to_string()
                    .replace('-', "")
            );
            "beta".to_owned()
        }
        "stable" => {
            let ref_name = env::var("REF_NAME")?;
            let is_tag = env::var("REF")?.starts_with("refs/tags/v");
            ensure!(event != "push" || is_tag, "Expected stable tag push");
            let input = env::var("INPUT_TAG").unwrap_or_default();
            let tag = if event == "workflow_dispatch" && !input.trim().is_empty() {
                input.trim()
            } else if is_tag {
                &ref_name
            } else {
                &expected
            };
            ensure!(tag == expected, "Version/tag mismatch: {tag} != {expected}");
            tag.to_owned()
        }
        _ => anyhow::bail!("Unsupported channel {channel}"),
    };
    let mut out = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(env::var("GITHUB_OUTPUT")?)?;
    writeln!(
        out,
        "version={version}\ntag={tag}\ncommit_sha={}\ntarget_sha={sha}\nshould_publish={publish}\nshould_sign_macos={sign}",
        &sha[..7]
    )?;
    println!(
        "Resolved {channel} version={version} tag={tag} target_sha={sha} publish={publish} sign={sign}"
    );
    Ok(())
}

pub(super) fn verify_payload(
    doc: Value,
    promotion: bool,
    published_tag: Option<&str>,
    paths: &[PathBuf],
) -> Result<()> {
    let assets = promote::assets(&doc)?;
    // A resumed Stable draft can retain older uploads. Rolling Beta intentionally
    // keeps the previous version, including its historical Intel archives.
    ensure!(
        !promotion || !assets.keys().any(|name| name.contains(LEGACY_MAC)),
        "Stable promotion contains retired Intel Mac assets"
    );
    let mut expected = BTreeSet::from(["latest.json", "checksums.txt"]);
    let mut archives = 0;
    for path in paths {
        let name = path
            .file_name()
            .and_then(|p| p.to_str())
            .context("Invalid payload path")?;
        ensure!(
            !name.contains(LEGACY_MAC),
            "Retired Intel Mac asset: {name}"
        );
        ensure!(expected.insert(name), "Duplicate asset {name}");
        if name.ends_with(".zip") || name.ends_with(".tar.gz") {
            archives += 1;
            let remote = assets
                .get(name)
                .with_context(|| format!("Missing release asset {name}"))?;
            ensure!(
                remote["state"] == "uploaded"
                    && remote["digest"] == format!("sha256:{}", file_sha(path)?),
                "Published archive digest mismatch: {name}"
            );
        }
    }
    ensure!(
        archives > 0 && (!promotion || archives == TARGETS.len() * 2 + 1),
        "Unexpected release archive count: {archives}"
    );
    if let Some(tag) = published_tag {
        ensure!(
            doc["draft"] == false && doc["prerelease"] == false && doc["tag_name"] == tag,
            "Published state or tag mismatch"
        );
        ensure!(
            assets.keys().copied().eq(expected),
            "Published asset set mismatch"
        );
    }
    Ok(())
}

fn beta_version(name: &str) -> Option<semver::Version> {
    let name = name.strip_suffix(".sha256").unwrap_or(name);
    let payload = if let Some(name) = name.strip_prefix("Alan-") {
        name.strip_suffix(".zip")?
    } else {
        name.strip_prefix("alan-host-")
            .or_else(|| name.strip_prefix("alan-"))?
            .strip_suffix(".tar.gz")?
    };
    let version = TARGETS
        .into_iter()
        .chain([LEGACY_MAC])
        .find_map(|target| payload.strip_suffix(target)?.strip_suffix('-'))?;
    semver::Version::parse(version).ok()
}

pub(super) fn old_assets(doc: Value, current: &str) -> Result<()> {
    let current = semver::Version::parse(current)?;
    ensure!(!current.pre.is_empty(), "Expected current beta version");
    let mut previous = BTreeMap::<_, Vec<_>>::new();
    for name in promote::assets(&doc)?.into_keys() {
        if let Some(version) = beta_version(name)
            && version != current
        {
            previous.entry(version).or_default().push(name);
        }
    }
    previous.pop_last();
    for name in previous.into_values().flatten() {
        println!("{name}");
    }
    Ok(())
}

pub(super) fn summary(doc: &Value) -> Result<()> {
    let mode = if env::var("DRY_RUN")? == "true" {
        "dry-run (not published)"
    } else {
        "published"
    };
    let string = |k: &str| doc[k].as_str().with_context(|| format!("Missing {k}"));
    println!("### Alan Zero-Rebuild Stable Promotion\n");
    println!("- **Mode**: `{mode}`");
    println!(
        "- **Stable Release**: `{}` (`{}`)",
        string("tag")?,
        string("version")?
    );
    println!("- **Promoted From Beta**: `{}`", string("promoted_from")?);
    println!("- **Commit**: `{}`\n", string("target_sha")?);
    println!("| Variant | Target | Archive | Untouched Binary / App SHA-256 |");
    println!("| --- | --- | --- | --- |");
    for (section, label, key) in [
        ("targets", "alan", "binary_sha256"),
        ("host_bundles", "alan-host", "binary_sha256"),
        ("apps", "Alan.app", "archive_sha256"),
    ] {
        for (target, entry) in doc[section].as_object().context("Invalid summary")? {
            println!(
                "| `{label}` | `{target}` | `{}` | `{}` |",
                entry["archive"].as_str().context("Missing archive")?,
                entry[key].as_str().context("Missing digest")?
            );
        }
    }
    Ok(())
}
