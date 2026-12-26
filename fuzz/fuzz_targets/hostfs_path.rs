#![no_main]

use std::path::PathBuf;
use std::sync::OnceLock;

use alan_ap::{Fid, FileServer};
use alan_hostfs::{HostDirAccess, HostDirFs, HostDirPolicy};
use libfuzzer_sys::fuzz_target;

fn shared_runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("build fuzz tokio runtime")
    })
}

fn shared_root() -> &'static tempfile::TempDir {
    static ROOT: OnceLock<tempfile::TempDir> = OnceLock::new();
    ROOT.get_or_init(|| tempfile::TempDir::new().expect("create fuzz tempdir"))
}

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };

    // Split arbitrary UTF-8 fuzz input on `\n` into walk path segments.
    let segments: Vec<String> = text.split('\n').map(str::to_string).collect();
    if segments.len() > 32 {
        return;
    }

    let root = shared_root().path();
    let deny_path = root.join(PathBuf::from(text));
    let policy = HostDirPolicy::for_host_mount(root, &[deny_path], &[".git", ".env"]);
    let Ok(fs) = HostDirFs::new(root, HostDirAccess::ReadOnly) else {
        return;
    };
    let fs = fs.with_policy(policy);

    let has_forbidden_segment = segments
        .iter()
        .any(|s| s.is_empty() || s == "." || s == ".." || s.contains('/') || s.contains('\0'));

    let result = shared_runtime().block_on(fs.walk(Fid::ROOT, Fid::new(1), &segments));
    if has_forbidden_segment {
        assert!(
            result.is_err(),
            "HostDirFs::walk accepted forbidden path segments: {segments:?}"
        );
    }
});
