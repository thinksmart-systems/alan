//! Offline release metadata, package verification and zero-rebuild promotion.
mod archive;
mod manifest;
mod promote;
mod workflow;

use anyhow::{Context, Result, ensure};
use clap::Parser;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

const TARGETS: [&str; 4] = [
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
];
const REPO: &str = "thinksmart-systems/alan";
const BUNDLE_ID: &str = "systems.thinksmart.alan";

#[derive(Parser)]
enum Release {
    /// Generate and verify latest.json and checksums.txt.
    Manifest(Box<manifest::Options>),
    /// Verify provenance and promote a beta bundle without rebuilding.
    Promote(Box<promote::Options>),
    /// Resolve a release's version, commit and publication policy.
    Prepare { channel: String },
    /// Check uploaded assets against a release API response on stdin.
    VerifyPayload {
        #[arg(long)]
        promotion: bool,
        #[arg(long, requires = "promotion")]
        published_tag: Option<String>,
        #[arg(required = true)]
        paths: Vec<PathBuf>,
    },
    /// Print old beta assets, keeping current and most recent other version.
    OldBetaAssets { current: String },
    /// Render a verified promotion summary.
    Summary { path: PathBuf },
}

fn main() -> Result<()> {
    match Release::parse() {
        Release::Manifest(options) => {
            manifest::generate(*options)?;
        }
        Release::Promote(options) => promote::run(*options)?,
        Release::Prepare { channel } => workflow::prepare(&channel)?,
        Release::VerifyPayload {
            promotion,
            published_tag,
            paths,
        } => workflow::verify_payload(
            serde_json::from_reader(std::io::stdin().lock())?,
            promotion,
            published_tag.as_deref(),
            &paths,
        )?,
        Release::OldBetaAssets { current } => {
            workflow::old_assets(serde_json::from_reader(std::io::stdin().lock())?, &current)?
        }
        Release::Summary { path } => workflow::summary(&load(&path)?)?,
    }
    Ok(())
}

fn regular(path: &Path) -> Result<fs::Metadata> {
    let metadata = path
        .symlink_metadata()
        .with_context(|| format!("Missing {}", path.display()))?;
    ensure!(
        metadata.is_file(),
        "Expected regular file at {}",
        path.display()
    );
    Ok(metadata)
}

fn load(path: &Path) -> Result<Value> {
    regular(path)?;
    serde_json::from_slice(&fs::read(path)?)
        .with_context(|| format!("Invalid JSON in {}", path.display()))
}

fn digest(mut src: impl Read) -> Result<String> {
    let mut sha = Sha256::new();
    let mut buf = [0; 65536];
    loop {
        let n = src.read(&mut buf)?;
        if n == 0 {
            break;
        }
        sha.update(&buf[..n]);
    }
    Ok(hex::encode(sha.finalize()))
}

fn file_sha(path: &Path) -> Result<String> {
    regular(path)?;
    digest(File::open(path)?)
}

fn hex(s: &str, n: usize) -> bool {
    s.len() == n && s.bytes().all(|c| c.is_ascii_hexdigit())
}

fn atomic(path: &Path, write: impl FnOnce(&mut File) -> Result<()>) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let mut temp = NamedTempFile::new_in(parent)?;
    write(temp.as_file_mut())?;
    temp.persist(path)?;
    Ok(())
}

fn write_json(path: &Path, value: &Value) -> Result<()> {
    atomic(path, |f| {
        serde_json::to_writer_pretty(&mut *f, value)?;
        writeln!(f)?;
        Ok(())
    })
}

fn csv(input: Option<&str>, defaults: &[&str]) -> Result<Vec<String>> {
    let Some(input) = input else {
        return Ok(defaults.iter().map(|s| s.to_string()).collect());
    };
    let mut out = Vec::new();
    for item in input.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        ensure!(TARGETS.contains(&item), "Unknown target: {item}");
        ensure!(!out.iter().any(|s| s == item), "Duplicate target: {item}");
        out.push(item.to_owned());
    }
    Ok(out)
}

fn checksum(line: &str) -> Result<(String, Option<&str>)> {
    let (hash, name) = line
        .trim()
        .split_once([' ', '\t'])
        .map_or((line.trim(), None), |(hash, tail)| {
            (hash, Some(tail.trim().trim_start_matches('*').trim()))
        });
    ensure!(hex(hash, 64), "Malformed SHA-256 checksum");
    Ok((
        hash.to_lowercase(),
        name.map(|s| s.rsplit('/').next().unwrap_or_default()),
    ))
}

fn sidecar(path: &Path, asset: &str, actual: &str) -> Result<()> {
    regular(path)?;
    let text = fs::read_to_string(path)?;
    let mut rows = text.lines().filter(|s| !s.trim().is_empty());
    let (expected, name) = checksum(rows.next().context("Missing checksum")?)?;
    ensure!(
        rows.next().is_none(),
        "Expected one checksum line for {asset}"
    );
    ensure!(
        name.is_none_or(|n| n == asset),
        "Sidecar references {name:?}, expected {asset}"
    );
    ensure!(expected == actual, "SHA-256 mismatch for {asset}");
    Ok(())
}

fn notary(path: &Path) -> Result<Value> {
    regular(path)?;
    let text = fs::read_to_string(path)?;
    let start = text.find('{').context("Notary metadata missing JSON")?;
    let data: Value = serde_json::from_str(&text[start..])?;
    ensure!(
        data["status"] == "Accepted",
        "Notarization status in {} is {}, expected 'Accepted'",
        path.display(),
        data["status"]
    );
    Ok(data)
}

fn workspace_version(toml: &str) -> Result<String> {
    let doc: toml::Table = toml.parse()?;
    let version = doc
        .get("workspace")
        .and_then(|v| v.get("package"))
        .and_then(|v| v.get("version"))
        .and_then(toml::Value::as_str)
        .context("Missing Cargo.toml workspace.package.version")?
        .trim();
    let v = semver::Version::parse(version)?;
    ensure!(
        v.pre.is_empty() && v.build.is_empty(),
        "Cargo.toml workspace.package.version must be strict X.Y.Z"
    );
    Ok(version.to_string())
}
