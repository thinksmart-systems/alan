//! Exercise the real release CLI with generated archives, local Git refs and
//! recorded-shaped API responses. No provider or GitHub credentials required.
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};
use tempfile::{TempDir, tempdir};
use zip::{ZipWriter, write::SimpleFileOptions};

#[path = "cases/manifest.rs"]
mod manifest;
#[path = "cases/promotion.rs"]
mod promotion;
#[path = "cases/workflow.rs"]
mod workflow;

const MAC: &str = "aarch64-apple-darwin";
const INTEL: &str = "x86_64-apple-darwin";
const LINUX: &str = "x86_64-unknown-linux-gnu";
const TARGETS: [&str; 4] = [MAC, INTEL, LINUX, "aarch64-unknown-linux-gnu"];
const STABLE: &str = "0.1.15";
const TAG: &str = "v0.1.15";
const BETA: &str = "0.1.15-beta.20261226.400";
const TIMESTAMP: &str = "2026-11-20T00:00:00Z";
const GUI: &str = "Alan.app/Contents/MacOS/Alan";
const CLI: &str = "Alan.app/Contents/Resources/bin/alan";
const ICON: &str = "Alan.app/Contents/Resources/AppIcon.icns";
const SEAL: &str = "Alan.app/Contents/_CodeSignature/CodeResources";
const TICKET: &str = "Alan.app/Contents/CodeResources";

fn run(cmd: &mut Command) -> String {
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "{cmd:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn fails(cmd: &mut Command, message: &str) {
    let out = cmd.output().unwrap();
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success() && error.contains(message),
        "{cmd:?}: wanted {message:?}, got {error:?}"
    );
}

fn local(program: &str, dir: &Path) -> Command {
    let mut cmd = Command::new(program);
    cmd.current_dir(dir)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ALLOW_PROTOCOL", "file");
    cmd
}

fn command(dir: &Path, sub: &str) -> Command {
    let mut cmd = local(env!("CARGO_BIN_EXE_alan-release"), dir);
    cmd.arg(sub);
    cmd
}

fn stdin(cmd: &mut Command, doc: &Value) -> Output {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(doc.to_string().as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn read(path: impl AsRef<Path>) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}
fn sha(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}
fn hash(file: &Path) -> String {
    sha(&fs::read(file).unwrap())
}
fn sidecar(path: &Path) {
    let name = path.file_name().unwrap().to_str().unwrap();
    fs::write(
        path.with_file_name(format!("{name}.sha256")),
        format!("{}  {name}\n", hash(path)),
    )
    .unwrap();
}

fn binary(prefix: &str, target: &str) -> Vec<u8> {
    format!("\0{prefix}:{target}\n").into_bytes()
}

fn tarball(path: &Path, entries: &[(&str, &[u8])]) {
    let mut tar = tar::Builder::new(GzEncoder::new(
        File::create(path).unwrap(),
        Compression::fast(),
    ));
    for &(name, content) in entries {
        let mut header = tar::Header::new_gnu();
        // Use raw names to cover traversal rejection and preserve the leading "./".
        header.as_mut_bytes()[..name.len()].copy_from_slice(name.as_bytes());
        header.set_size(content.len() as u64);
        header.set_entry_type(if name == "./" {
            tar::EntryType::Directory
        } else {
            tar::EntryType::Regular
        });
        header.set_mode(if name == "./manifest.json" {
            0o644
        } else {
            0o755
        });
        header.set_mtime(1700000000);
        header.set_cksum();
        tar.append(&header, content).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap();
    sidecar(path);
}

fn package(dir: &Path, prefix: &str, version: &str, target: &str) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    let product = if prefix == "alan" {
        "alan-cli"
    } else {
        "alan-host"
    };
    let channel = if version.contains('-') {
        "beta"
    } else {
        "stable"
    };
    let path = dir.join(format!("{prefix}-{version}-{target}.tar.gz"));
    let bytes = binary(prefix, target);
    let metadata = json!({"binaries":["alan"],"product":product,"channel":channel,"version":version,
        "target":target,"binary_sha256":sha(&bytes)});
    tarball(
        &path,
        &[
            ("./", b""),
            ("./alan", &bytes),
            ("./manifest.json", metadata.to_string().as_bytes()),
        ],
    );
    path
}

fn proof(dir: &Path, suffix: &str, target: &str) {
    let hash = sha(&binary(&format!("alan{suffix}"), target));
    let text = format!(
        "signed=true\nnotarized=true\nnotary_id=id-1\nnotary_status=Accepted\nAuthority=Developer ID Application: Test\nsatisfies its Designated Requirement\nsha256={hash}\napp=Alan.app\nbundle_id=systems.thinksmart.alan\ntarget={target}\nversion={STABLE}\nsource=Notarized Developer ID\nThe validate action worked!\n"
    );
    fs::write(
        dir.join(format!("signing-proof{suffix}-{target}.txt")),
        text,
    )
    .unwrap();
    fs::write(
        dir.join(format!("notary{suffix}-{target}.json")),
        "Preamble\n{\"status\":\"Accepted\",\"id\":\"id-1\"}\n",
    )
    .unwrap();
}

struct App<'a> {
    short: &'a str,
    build: &'a str,
    nsh: &'a str,
    omit: &'a str,
    symlink: Option<(&'a str, &'a str)>,
    extra: &'a [&'a str],
    binary_plist: bool,
    bundle: &'a str,
}

impl Default for App<'_> {
    fn default() -> Self {
        Self {
            short: STABLE,
            build: "400",
            nsh: STABLE,
            omit: "",
            symlink: None,
            extra: &[],
            binary_plist: false,
            bundle: "systems.thinksmart.alan",
        }
    }
}

impl App<'_> {
    fn write(&self, dir: &Path) -> PathBuf {
        let path = dir.join(format!("Alan-{BETA}-{MAC}.zip"));
        let mut zip = ZipWriter::new(File::create(&path).unwrap());
        let mut plist = plist::Dictionary::new();
        for (k, v) in [
            ("CFBundleIdentifier", self.bundle),
            ("CFBundleShortVersionString", self.short),
            ("CFBundleVersion", self.build),
        ] {
            plist.insert(k.into(), v.into());
        }
        let plist = plist::Value::Dictionary(plist);
        let mut data = Vec::new();
        if self.binary_plist {
            plist.to_writer_binary(&mut data).unwrap();
        } else {
            plist.to_writer_xml(&mut data).unwrap();
        }
        let app = json!({"version":self.nsh,"build":400}).to_string();
        for (name, content) in [
            (GUI, &b"gui bytes"[..]),
            (CLI, b"cli bytes"),
            (ICON, b"icns"),
            (SEAL, b"signature"),
            (TICKET, b"ticket"),
            ("Alan.app/Contents/Info.plist", &data),
            ("Alan.app/Contents/Resources/nsh/app.json", app.as_bytes()),
        ] {
            if self.omit != name {
                zip.start_file(name, SimpleFileOptions::default()).unwrap();
                zip.write_all(content).unwrap();
            }
        }
        for &name in self.extra {
            if name.ends_with('/') {
                zip.add_directory(name, SimpleFileOptions::default())
                    .unwrap();
            } else {
                zip.start_file(name, SimpleFileOptions::default()).unwrap();
                zip.write_all(b"extra").unwrap();
            }
        }
        if let Some((name, dest)) = self.symlink {
            zip.add_symlink(name, dest, SimpleFileOptions::default())
                .unwrap();
        }
        zip.finish().unwrap();
        sidecar(&path);
        path
    }
}

fn manifest(dir: &Path, version: &str) -> Command {
    let mut cmd = command(dir, "manifest");
    cmd.args(["--assets-dir", ".", "--version", version]);
    if version == BETA {
        cmd.args(["--channel", "beta"]);
    }
    cmd
}

fn populate(dir: &Path, version: &str) {
    for t in TARGETS {
        package(dir, "alan", version, t);
    }
}

fn git(repo: &Path, args: &[&str]) -> String {
    run(local("git", repo).args(args))
}

fn repo(dir: &Path) -> String {
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.email", "test@example.invalid"]);
    git(dir, &["config", "user.name", "Alan Release Test"]);
    fs::write(
        dir.join("Cargo.toml"),
        format!("[workspace.package]\nversion = \"{STABLE}\"\n"),
    )
    .unwrap();
    git(dir, &["add", "Cargo.toml"]);
    git(dir, &["commit", "-m", "fixture"]);
    git(dir, &["rev-parse", "HEAD"])
}
