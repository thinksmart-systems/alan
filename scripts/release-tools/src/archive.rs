//! Inspect archives without extracting untrusted entries onto the host.
use super::*;
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use serde_json::json;
use std::collections::BTreeSet;
use std::io::{BufReader, Cursor};
use tar::{Archive, Builder, Header};
use zip::ZipArchive;

struct Payload {
    header: Header,
    bytes: Vec<u8>,
    manifest_header: Header,
    manifest: Value,
    root: Option<Header>,
    sha: String,
}

fn safe_path(raw: &str) -> Result<&str> {
    let name = raw.strip_prefix("./").unwrap_or(raw).trim_end_matches('/');
    ensure!(
        !raw.starts_with('/')
            && !raw.contains('\\')
            && !raw.chars().any(char::is_control)
            && name.as_bytes().get(1) != Some(&b':')
            && !name
                .split('/')
                .any(|p| p == ".." || p == "." || p.is_empty()),
        "Unsafe archive entry path: {raw:?}"
    );
    Ok(name)
}

fn tar_payload(
    path: &Path,
    version: &str,
    target: &str,
    channel: &str,
    promoted: Option<&str>,
) -> Result<Payload> {
    let mut tar = Archive::new(GzDecoder::new(BufReader::new(File::open(path)?)));
    let mut root = None;
    let mut binary = None;
    let mut metadata = None;
    for entry in tar.entries()? {
        let mut entry = entry?;
        let name = entry
            .path()?
            .to_str()
            .context("Invalid archive filename")?
            .to_owned();
        if name == "." || name == "./" {
            ensure!(
                entry.header().entry_type().is_dir() && root.is_none(),
                "Expected single archive root directory"
            );
            root = Some(entry.header().clone());
            continue;
        }
        let name = safe_path(&name)?;
        ensure!(
            !matches!(
                name.rsplit('/').next(),
                Some("alan-dev" | "alan-os-host" | "alan-os-host-dev")
            ),
            "forbidden legacy executable: {name}"
        );
        ensure!(
            entry.header().entry_type().is_file() && entry.size() > 0,
            "Expected non-empty regular entry: {name}"
        );
        match name {
            "alan" => {
                ensure!(binary.is_none(), "Duplicate ./alan");
                let mut bytes = Vec::new();
                entry.read_to_end(&mut bytes)?;
                ensure!(entry.size() == bytes.len() as u64, "Truncated ./alan");
                binary = Some((entry.header().clone(), bytes));
            }
            "manifest.json" => {
                ensure!(metadata.is_none(), "Duplicate ./manifest.json");
                let manifest: Value =
                    serde_json::from_reader(&mut entry).context("Invalid manifest.json")?;
                metadata = Some((entry.header().clone(), manifest));
            }
            _ => anyhow::bail!("Unexpected archive entry: {name}"),
        }
    }
    // Finish the gzip stream so checksum errors cannot be hidden after the tar trailer.
    std::io::copy(&mut tar.into_inner(), &mut std::io::sink())?;
    let (header, bytes) = binary.context("Archive missing ./alan")?;
    let (manifest_header, manifest) = metadata.context("Archive missing ./manifest.json")?;
    ensure!(
        manifest["binaries"] == json!(["alan"]),
        "Expected binaries=['alan']"
    );
    ensure!(manifest["target"] == target, "Unexpected manifest target");
    ensure!(
        manifest["version"] == version,
        "Unexpected manifest version"
    );
    ensure!(
        manifest["channel"].is_null() || manifest["channel"] == channel,
        "Unexpected manifest channel"
    );
    let sha = digest(bytes.as_slice())?;
    if !manifest["binary_sha256"].is_null() {
        ensure!(
            manifest["binary_sha256"]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case(&sha)),
            "manifest binary_sha256 mismatch"
        );
    }
    if let Some(source) = promoted {
        ensure!(
            manifest["channel"] == "stable" && manifest["promoted_from"] == source,
            "Promoted archive missing stable channel or promoted_from"
        );
    }
    Ok(Payload {
        header,
        bytes,
        manifest_header,
        manifest,
        root,
        sha,
    })
}

pub(super) fn verify_tar(
    path: &Path,
    version: &str,
    target: &str,
    channel: &str,
    promoted: Option<&str>,
) -> Result<()> {
    tar_payload(path, version, target, channel, promoted).map(|_| ())
}

pub(super) struct Promotion<'a> {
    pub beta: &'a str,
    pub stable: &'a str,
    pub commit: &'a str,
    pub target_sha: &'a str,
}

impl Promotion<'_> {
    pub fn repack(&self, src: &Path, dst: &Path, target: &str, product: &str) -> Result<String> {
        let Payload {
            header,
            bytes,
            mut manifest_header,
            manifest,
            root,
            sha,
        } = tar_payload(src, self.beta, target, "beta", None)?;
        ensure!(
            manifest["product"] == product,
            "Unexpected product, expected {product}"
        );
        if !manifest["commit"].is_null() {
            let c = manifest["commit"]
                .as_str()
                .context("Invalid manifest commit")?
                .trim()
                .to_lowercase();
            ensure!(
                !c.is_empty() && self.target_sha.starts_with(&c),
                "Manifest commit does not match target_sha"
            );
        }
        let new = json!({"product":product,"version":self.stable,"channel":"stable","commit":self.commit,"target":target,"binaries":["alan"],"binary_sha256":sha,"promoted_from":self.beta});
        // The distribution smoke test expects a single-line binary list.
        let text = serde_json::to_string_pretty(&new)?
            .replace("[\n    \"alan\"\n  ]", "[\"alan\"]")
            + "\n";
        manifest_header.set_size(text.len() as u64);
        manifest_header.set_mode(0o644);
        manifest_header.set_cksum();
        atomic(dst, |file| {
            let mut out = Builder::new(GzEncoder::new(file, Compression::default()));
            if let Some(dir) = root {
                out.append(&dir, std::io::empty())?;
            }
            out.append(&header, bytes.as_slice())?;
            out.append(&manifest_header, text.as_bytes())?;
            out.into_inner()?.finish()?;
            Ok(())
        })?;
        let copied = tar_payload(dst, self.stable, target, "stable", Some(self.beta))?;
        ensure!(
            copied.bytes == bytes
                && copied.header.mode()? == header.mode()?
                && copied.manifest == new,
            "Byte-for-byte, permissions or manifest readback failed for {}",
            dst.display()
        );
        Ok(sha)
    }
}

const GUI: &str = "Alan.app/Contents/MacOS/Alan";
const CLI: &str = "Alan.app/Contents/Resources/bin/alan";
const PLIST: &str = "Alan.app/Contents/Info.plist";
const ICON: &str = "Alan.app/Contents/Resources/AppIcon.icns";
const NSH: &str = "Alan.app/Contents/Resources/nsh/app.json";
const SEAL: &str = "Alan.app/Contents/_CodeSignature/CodeResources";
const TICKET: &str = "Alan.app/Contents/CodeResources";

fn check_link(name: &str, link: &str) -> Result<()> {
    ensure!(
        !link.is_empty()
            && !link.starts_with('/')
            && !link.contains('\\')
            && link.as_bytes().get(1) != Some(&b':')
            && !link.chars().any(char::is_control),
        "Unsafe symlink in {name}"
    );
    let mut depth = name.split('/').count() - 1;
    for part in link.split('/') {
        match part {
            "." | "" => {}
            ".." => {
                ensure!(depth > 1, "Symlink {name} escapes Alan.app/");
                depth -= 1;
            }
            _ => depth += 1,
        }
    }
    Ok(())
}

/// Returns the two executable digests; the original signed ZIP stays untouched.
pub(super) fn verify_app(
    path: &Path,
    version: &str,
    channel: &str,
    promotion: bool,
) -> Result<(String, String)> {
    let mut zip = ZipArchive::new(BufReader::new(File::open(path)?))?;
    let mut required = BTreeSet::from([GUI, CLI, PLIST, ICON]);
    if promotion {
        required.extend([NSH, SEAL, TICKET]);
    }
    let mut plist = None;
    let mut app_json = None;
    let mut gui_sha = String::new();
    let mut cli_sha = String::new();
    let mut seen = BTreeSet::new();
    for i in 0..zip.len() {
        let mut file = zip.by_index(i)?;
        let raw = file.name()?.into_owned();
        if raw == "." || raw == "./" {
            continue;
        }
        let name = safe_path(&raw)?;
        ensure!(seen.insert(name.to_owned()), "Duplicate app entry: {name}");
        let metadata = matches!(
            name,
            "__MACOSX" | "__MACOSX/._Alan.app" | "__MACOSX/Alan.app"
        ) || name.starts_with("__MACOSX/Alan.app/");
        ensure!(
            metadata || name == "Alan.app" || name.starts_with("Alan.app/"),
            "Entry outside Alan.app/: {name}"
        );
        if file.is_symlink() {
            ensure!(!metadata, "symlink inside __MACOSX metadata: {name}");
            let mut link = String::new();
            file.read_to_string(&mut link)?;
            check_link(name, &link)?;
            continue;
        }
        if file.is_dir() {
            continue;
        }
        if required.remove(name) {
            ensure!(file.size() > 0, "Empty required entry: {name}");
        }
        match name {
            GUI => gui_sha = digest(file)?,
            CLI => cli_sha = digest(file)?,
            PLIST => {
                let mut data = Vec::new();
                file.read_to_end(&mut data)?;
                plist = Some(
                    plist::Value::from_reader(Cursor::new(data)).context("Invalid Info.plist")?,
                );
            }
            NSH => {
                app_json = Some(
                    serde_json::from_reader::<_, Value>(file).context("Invalid nsh/app.json")?,
                )
            }
            _ => {}
        }
    }
    ensure!(
        required.is_empty(),
        "App archive missing required entry: {required:?}"
    );
    let plist = plist.context("Missing Info.plist")?;
    let dict = plist
        .as_dictionary()
        .context("Expected Info.plist dictionary")?;
    let field = |name: &str| dict.get(name).and_then(plist::Value::as_string);
    ensure!(
        field("CFBundleIdentifier") == Some(BUNDLE_ID),
        "Unexpected CFBundleIdentifier"
    );
    let short =
        field("CFBundleShortVersionString").context("Missing CFBundleShortVersionString")?;
    let base = version.split(['-', '+']).next().unwrap_or_default();
    ensure!(
        short == version || (channel == "beta" && short == base),
        "CFBundleShortVersionString {short} does not match {version} (not channel-neutral)"
    );
    if promotion {
        let build = field("CFBundleVersion").context("Missing CFBundleVersion")?;
        ensure!(
            build.split('.').count() <= 3
                && build
                    .split('.')
                    .all(|part| !part.is_empty() && part.bytes().all(|c| c.is_ascii_digit())),
            "non-neutral CFBundleVersion"
        );
    }
    if let Some(doc) = app_json {
        ensure!(doc["version"] == short, "nsh/app.json version mismatch");
    }
    Ok((gui_sha, cli_sha))
}
