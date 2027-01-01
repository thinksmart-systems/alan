//! macOS refuses to apply the compiler profile inside a confined Tool.
//! The owner opens an empty, short-lived build directory explicitly.
//! Neither side interprets an argument as a command or an artifact path.
use super::{
    program::{LIMIT, sha256},
    requests,
};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{Error, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::Path,
    time::{Duration, Instant},
};

fn read(name: &str) -> std::io::Result<Vec<u8>> {
    let f = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(name)?;
    let m = f.metadata()?;
    if !m.is_file() || m.nlink() != 1 {
        return Err(Error::other("Need one regular file"));
    }
    let mut v = vec![];
    f.take(LIMIT as u64 + 1).read_to_end(&mut v)?;
    if v.len() > LIMIT {
        return Err(Error::other("Too large"));
    }
    Ok(v)
}

fn publish(name: &str, bytes: &[u8]) -> std::io::Result<()> {
    let mut f = tempfile::NamedTempFile::new_in(".")?;
    f.write_all(bytes)?;
    f.persist_noclobber(name)?;
    Ok(())
}

pub fn serve(dir: &Path) -> std::io::Result<()> {
    fs::DirBuilder::new().mode(0o700).create(dir)?;
    std::env::set_current_dir(dir)?;
    // A stale directory cannot start another build or replay an old response.
    let mut lease = tempfile::NamedTempFile::new_in(".")?;
    lease
        .as_file()
        .try_lock()
        .map_err(|_| Error::other("Could not lock workshop"))?;
    lease.write_all(b"rust-json/1")?;
    let _lease = lease.persist_noclobber("ready")?;
    let start = Instant::now();
    let mut seen = std::collections::BTreeSet::new();
    while start.elapsed() < Duration::from_secs(600) && seen.len() < 16 {
        for entry in fs::read_dir(".")?.take(256) {
            let name = entry?.file_name();
            let Some(id) = name.to_str().and_then(|n| n.strip_prefix("try-")) else {
                continue;
            };
            if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) || seen.contains(id) {
                continue;
            }
            let Ok(bytes) = read(&format!("try-{id}")) else {
                continue;
            };
            if sha256(&bytes) != id || !trial(&bytes) {
                continue;
            }
            seen.insert(id.to_owned());
            let reply = requests::methods(&bytes);
            publish(&format!("reply-{id}"), reply.to_string().as_bytes())?;
            break;
        }
        std::thread::sleep(Duration::from_millis(60));
    }
    Ok(())
}

fn trial(bytes: &[u8]) -> bool {
    bytes.len() <= LIMIT
        && serde_json::from_slice::<Value>(bytes).is_ok_and(|v| {
            matches!(
                v["op"].as_str(),
                Some("build" | "inspect" | "evaluate" | "propose")
            )
        })
}

pub fn print(reply: Value) -> std::process::ExitCode {
    use std::process::ExitCode;
    if writeln!(std::io::stdout().lock(), "{reply}").is_err() || reply.get("error_code").is_some() {
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn open_workshop() -> bool {
    let Ok(f) = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open("ready")
    else {
        return false;
    };
    matches!(f.try_lock_shared(), Err(std::fs::TryLockError::WouldBlock))
        && read("ready").is_ok_and(|v| v == b"rust-json/1")
}

// The full, local CLI can evaluate without a workshop. Its build
// requests still require the owner's explicitly opened directory.
pub fn call(bytes: &[u8]) -> Value {
    if bytes.len() <= LIMIT
        && serde_json::from_slice::<Value>(bytes).is_ok_and(|v| v["op"] == "build")
    {
        relay(bytes)
    } else {
        requests::methods(bytes)
    }
}

// Keep discovery local. Every operation that can execute a definition
// goes through the same bounded channel as a Rust build.
pub fn relay(bytes: &[u8]) -> Value {
    if !trial(bytes) {
        if bytes.len() <= LIMIT
            && serde_json::from_slice::<Value>(bytes).is_ok_and(|v| v == json!({"op":"discover"}))
        {
            return requests::discover();
        }
        return json!({"error_code":"format"});
    }
    let error = || json!({"error_code":"workshop","remediation":"Ask the owner to open a fresh method workshop and use its directory."});
    if !open_workshop() {
        return error();
    }
    let id = sha256(bytes);
    let file = format!("try-{id}");
    if publish(&file, bytes).is_err() && !read(&file).is_ok_and(|v| v == bytes) {
        return error();
    }
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(52) {
        if let Ok(data) = read(&format!("reply-{id}")) {
            // A workspace result is advice. Desktop admission always builds
            // again from source and checks examples and observations locally.
            return serde_json::from_slice(&data).unwrap_or_else(|_| error());
        }
        if !open_workshop() {
            break;
        }
        std::thread::sleep(Duration::from_millis(60));
    }
    error()
}
