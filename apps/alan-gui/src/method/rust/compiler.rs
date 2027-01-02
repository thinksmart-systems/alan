//! One fixed rustup toolchain. No Cargo, host build scripts, shell or project access.
use std::{
    fs::{self, File},
    io::{Read, Write},
    os::unix::process::CommandExt,
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub(super) fn compile(source: super::Source<'_>) -> Result<(Vec<u8>, String), String> {
    run(source).map_err(|e| strip_host_paths(&e.to_string(), &[]))
}

fn run(source: super::Source<'_>) -> std::io::Result<(Vec<u8>, String)> {
    use std::io::Error;
    let host = format!("{}-apple-darwin", std::env::consts::ARCH);
    // Packaged tools have a scratch HOME. Their operator fixes the toolchain
    // at package build time. Source and invocation arguments cannot select it.
    let toolchain = if let Some(tc) = option_env!("ALAN_METHOD_RUST_SYSROOT") {
        std::path::PathBuf::from(tc)
    } else {
        std::env::home_dir()
            .ok_or(Error::other("No home"))?
            .join(".rustup/toolchains")
            .join(format!("stable-{host}"))
    }
    .canonicalize()?;
    if !toolchain
        .join("lib/rustlib/wasm32-unknown-unknown/lib")
        .is_dir()
    {
        return Err(Error::other(
            "Install the wasm32-unknown-unknown target for the Rust toolchain",
        ));
    }
    let rustc = toolchain.join("bin/rustc");
    let lld = toolchain.join(format!("lib/rustlib/{host}/bin/rust-lld"));
    let dir = tempfile::tempdir_in("/private/tmp")?;
    let scratch = dir.path().canonicalize()?;
    let path = |p: &std::path::Path| {
        p.to_str()
            .map(str::to_owned)
            .ok_or(Error::other("Need UTF-8 paths"))
    };
    let mut cmd = Command::new("/usr/bin/sandbox-exec");
    cmd.env_clear()
        .env("TMPDIR", &scratch)
        .current_dir(&scratch);
    for (name, p) in [
        ("RUSTC", &rustc),
        ("LLD", &lld),
        ("OUT", &scratch),
        ("TC", &toolchain),
    ] {
        cmd.arg("-D").arg(format!("{name}={}", path(p)?));
    }
    cmd.args(["-p", include_str!("compiler.sb")]).arg(rustc);
    let version = fs::read_to_string(toolchain.join("lib/rustlib/multirust-channel-manifest.toml"))
        .ok()
        .and_then(|s| {
            s.split_once("[pkg.rustc]")?
                .1
                .lines()
                .find(|s| s.starts_with("version = "))
                .and_then(|s| s.split('"').nth(1))
                .map(str::to_owned)
        })
        .ok_or(Error::other(
            "Need stable rustup with wasm32-unknown-unknown",
        ))?;
    let preamble = if source.typed {
        format!(
            "mod wire {{\n{}\n}}\n{}\n",
            include_str!("wire.rs"),
            include_str!("typed.rs.in")
        )
    } else {
        format!("{}\n", include_str!("guest.rs.in"))
    };
    let preamble_lines = preamble.bytes().filter(|&b| b == b'\n').count();
    let mut input = File::create(scratch.join("lib.rs"))?;
    input.write_all(preamble.as_bytes())?;
    writeln!(input, "{}", source.code)?;
    cmd.args([
        "lib.rs",
        "--crate-name",
        "method",
        "--edition=2024",
        "--target",
        "wasm32-unknown-unknown",
        "--crate-type=cdylib",
        "--error-format=json",
        "-Copt-level=s",
        "-Cstrip=symbols",
        "-Cpanic=abort",
        "-o",
        "method.wasm",
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(File::create(scratch.join("diagnostics"))?)
    .process_group(0);
    // SAFETY: only async-signal-safe system calls between fork and exec.
    unsafe {
        cmd.pre_exec(|| {
            for (resource, max) in [(libc::RLIMIT_CPU, 8), (libc::RLIMIT_FSIZE, 8 * 1024 * 1024)] {
                if libc::setrlimit(
                    resource,
                    &libc::rlimit {
                        rlim_cur: max,
                        rlim_max: max,
                    },
                ) != 0
                {
                    return Err(Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    let start = Instant::now();
    let mut child = cmd.spawn()?;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() > Duration::from_secs(12) {
            // SAFETY: child is the unreaped group leader created above, including rust-lld.
            unsafe {
                libc::killpg(child.id() as i32, libc::SIGKILL);
            }
            child.wait()?;
            return Err(Error::other("Build timed out"));
        }
        std::thread::sleep(Duration::from_millis(15));
    };
    if !status.success() {
        let mut errors = Vec::new();
        File::open(scratch.join("diagnostics"))?
            .take(128 * 1024)
            .read_to_end(&mut errors)?;
        let raw = String::from_utf8_lossy(&errors);
        let paths = [scratch.as_path(), toolchain.as_path()];
        return Err(Error::other(sanitize_rustc(
            &raw,
            preamble_lines,
            source.typed,
            &paths,
        )));
    }
    let bytes = fs::read(scratch.join("method.wasm"))?;
    if bytes.len() > 128 * 1024 {
        return Err(Error::other("Artifact too large"));
    }
    Ok((bytes, version))
}

const ROOTS: &[&str] = &[
    "/tmp", "/var", "/etc", "/usr", "/opt", "/mnt", "/home", "/Users", "/private", "/System",
    "/Library", "/Volumes",
];

fn sanitize_rustc(raw: &str, preamble: usize, typed: bool, paths: &[&Path]) -> String {
    let mut out = Vec::new();
    for line in raw.lines() {
        let Ok(d) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let is_err = d["level"]
            .as_str()
            .is_some_and(|l| l == "error" || l.starts_with("error:"));
        let Some(m) = is_err.then(|| d["message"].as_str()).flatten() else {
            continue;
        };
        if out.len() >= 2 || m.starts_with("aborting due to ") || m.starts_with("For more ") {
            continue;
        }
        let code = d["code"]["code"].as_str().filter(|c| {
            !c.is_empty() && c.len() <= 16 && c.bytes().all(|b| b.is_ascii_alphanumeric())
        });
        let sp = d["spans"]
            .as_array()
            .and_then(|s| s.iter().find(|x| x["is_primary"] == true).or(s.first()));
        let (mut pos, mut harness, mut label) = (None, false, None);
        if let Some(sp) = sp {
            let f = sp["file_name"].as_str().unwrap_or_default();
            let ln = sp["line_start"].as_u64().unwrap_or(0) as usize;
            if (f == "lib.rs" || f.ends_with("/lib.rs")) && ln > 0 {
                if ln > preamble {
                    pos = Some((
                        (ln - preamble) as u32,
                        sp["column_start"].as_u64().unwrap_or(1) as u32,
                    ));
                } else {
                    harness = true;
                }
            }
            label = sp["label"].as_str().map(|l| strip_host_paths(l, paths));
        }
        let msg = strip_host_paths(m, paths);
        let detail = match label.as_deref().filter(|l| !l.is_empty()) {
            Some(l)
                if !msg.contains(l)
                    && !(l == "not found in this scope" && msg.ends_with("in this scope")) =>
            {
                format!("{msg}: {l}")
            }
            _ => msg.clone(),
        };
        let pfx = code.map_or_else(|| "error".into(), |c| format!("error[{c}]"));
        let entry =
            if harness && (code == Some("E0425") || msg.contains("cannot find function `apply`")) {
                let sig = if typed {
                    "fn apply(x: T) -> R"
                } else {
                    "fn apply(input: &str) -> String"
                };
                format!("{pfx}: missing entry function `fn apply` (define `{sig}`)")
            } else if harness {
                format!("{pfx}: `fn apply` signature mismatch: {detail}")
            } else {
                match pos {
                    Some((l, c)) => format!("{pfx} at line {l}, column {c}: {detail}"),
                    None => format!("{pfx}: {detail}"),
                }
            };
        if !out.contains(&entry) {
            out.push(entry);
        }
    }
    let summary = if out.is_empty() {
        let non_json: String = raw
            .lines()
            .filter(|l| !l.trim_start().starts_with('{'))
            .collect::<Vec<_>>()
            .join(" ");
        let fb = strip_host_paths(&non_json, paths);
        if fb.is_empty() {
            "Rust build failed".into()
        } else {
            format!("Rust build failed: {fb}")
        }
    } else {
        out.join("; ")
    };
    summary[..summary.floor_char_boundary(800)].to_owned()
}

fn strip_host_paths(text: &str, paths: &[&Path]) -> String {
    let delim = |c: char| c.is_whitespace() || "`'\"()[]{}:;,=".contains(c);
    let mut s: String = text
        .split_inclusive(delim)
        .map(|seg| {
            let (tok, tail) = seg.split_at(seg.trim_end_matches(delim).len());
            let rest = tok.trim_start_matches('/');
            let unix = tok.starts_with('/')
                && rest
                    .as_bytes()
                    .first()
                    .is_some_and(|b| b.is_ascii_alphanumeric() || b"._-".contains(b))
                && (rest.contains('/') || ROOTS.iter().any(|r| r.strip_prefix('/') == Some(rest)));
            let win = tok.starts_with('\\') && tok[1..].contains('\\');
            if unix || win {
                format!("<path>{tail}")
            } else {
                seg.to_owned()
            }
        })
        .collect();
    for p in paths
        .iter()
        .copied()
        .filter_map(Path::to_str)
        .filter(|p| p.len() > 1)
    {
        s = s.replace(p.trim_end_matches('/'), "<path>");
        if let Some(rest) = p.strip_prefix("/private") {
            s = s.replace(rest.trim_end_matches('/'), "<path>");
        }
    }
    let clean: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let out = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    out[..out.floor_char_boundary(800)].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sanitizes_apply_errors_guest_locations_secrets_and_host_paths() {
        let diag = |c, m, f, l: u64, col: u64| -> String {
            json!({"level":"error","code":{"code":c},"message":m,"spans":[{"file_name":f,"line_start":l,"column_start":col,"is_primary":true,"text":[{"text":"PRIVATE_STRING"}]}],"rendered":"PRIVATE_STRING"}).to_string()
        };
        let s = sanitize_rustc(
            &diag("E0425", "cannot find function `apply`", "lib.rs", 140, 5),
            144,
            true,
            &[],
        );
        assert!(
            s.contains("error[E0425]")
                && s.contains("missing entry function `fn apply`")
                && !s.contains("140")
        );
        let s = sanitize_rustc(
            &diag("E0061", "takes 2 arguments", "lib.rs", 140, 5),
            144,
            true,
            &[],
        );
        assert!(s.contains("`fn apply` signature mismatch"));
        let sc = Path::new("/private/tmp/.tmpSecret");
        let s = sanitize_rustc(
            &diag(
                "E0425",
                "cannot find value `x`",
                "/private/tmp/.tmpSecret/lib.rs",
                147,
                9,
            ),
            144,
            true,
            &[sc],
        );
        assert_eq!(s, "error[E0425] at line 3, column 9: cannot find value `x`");
        let s = sanitize_rustc(
            &diag(
                "",
                "couldn't read `/private/tmp/.tmpSecret/a`: Operation not permitted",
                "lib.rs",
                145,
                30,
            ),
            144,
            true,
            &[sc],
        );
        assert!(
            s.contains("Operation not permitted")
                && s.contains("line 1, column 30")
                && !s.contains("/private/tmp")
        );
        let note = json!({"level":"failure-note","message":"see source","spans":[{"text":[{"text":"PRIVATE_STRING"}]}],"rendered":"PRIVATE_STRING"}).to_string();
        assert_eq!(sanitize_rustc(&note, 144, true, &[]), "Rust build failed");
        let ice = json!({"level":"error: internal compiler error","message":"ice at file:///Users/bob/secret.rs","spans":[{"text":[{"text":"PRIVATE_STRING"}]}],"rendered":"PRIVATE_STRING"}).to_string();
        let s = sanitize_rustc(&ice, 144, true, &[]);
        assert!(
            s.contains("ice at file:<path>")
                && !s.contains("PRIVATE_STRING")
                && !s.contains("bob")
                && !s.contains("secret.rs"),
            "{s}"
        );
    }
}

#[test]
#[ignore = "needs rustup stable with wasm32-unknown-unknown and a real macOS sandbox"]
fn compiler_reports_the_os_denial_locally() {
    let outside = tempfile::NamedTempFile::new().unwrap();
    let code = format!(
        "fn apply(_:&str)->String{{include_str!({:?}).to_owned()}}",
        outside.path()
    );
    let detail = compile(super::Source {
        code: &code,
        typed: false,
    })
    .unwrap_err();
    assert!(detail.contains("Operation not permitted"), "{detail}");
}
