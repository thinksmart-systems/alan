//! One fixed rustup toolchain. No Cargo, host build scripts, shell or project access.
use std::{
    fs::{self, File},
    io::{Read, Write},
    os::unix::process::CommandExt,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub(super) fn compile(source: super::Source<'_>) -> Result<(Vec<u8>, String), String> {
    run(source).map_err(|e| e.to_string())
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
    let mut input = File::create(scratch.join("lib.rs"))?;
    if source.typed {
        writeln!(
            input,
            "mod wire {{\n{}\n}}\n{}",
            include_str!("wire.rs"),
            include_str!("typed.rs.in")
        )?;
    } else {
        writeln!(input, "{}", include_str!("guest.rs.in"))?;
    }
    writeln!(input, "{}", source.code)?;
    cmd.args([
        "lib.rs",
        "--crate-name",
        "method",
        "--edition=2024",
        "--target",
        "wasm32-unknown-unknown",
        "--crate-type=cdylib",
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
            .take(1024)
            .read_to_end(&mut errors)?;
        return Err(Error::other(format!(
            "Build failed: {}",
            String::from_utf8_lossy(&errors)
        )));
    }
    let bytes = fs::read(scratch.join("method.wasm"))?;
    if bytes.len() > 128 * 1024 {
        return Err(Error::other("Artifact too large"));
    }
    Ok((bytes, version))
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
