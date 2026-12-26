use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use alan_service_manager::{PackageSnapshot, PackageSnapshotEntry};

use super::proxy::{OriginPinnedProxy, PinnedOrigin};
use super::{ConfinedFetchLimits, ConfinedRemoteFetcher};

struct TestHttpServer {
    port: u16,
    hits: Arc<AtomicUsize>,
    shutdown: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl TestHttpServer {
    fn start(routes: HashMap<String, Vec<u8>>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test HTTP server");
        let port = listener.local_addr().unwrap().port();
        let routes = Arc::new(routes);
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_clone = Arc::clone(&shutdown);

        let handle = thread::spawn(move || {
            for incoming in listener.incoming() {
                if shutdown_clone.load(Ordering::Acquire) {
                    break;
                }
                let Ok(mut stream) = incoming else {
                    break;
                };
                if shutdown_clone.load(Ordering::Acquire) {
                    break;
                }
                let routes = Arc::clone(&routes);
                let hits_clone = Arc::clone(&hits_clone);
                thread::spawn(move || {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    let mut buf = [0u8; 4096];
                    let Ok(n) = stream.read(&mut buf) else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    hits_clone.fetch_add(1, Ordering::Relaxed);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let raw_path = req
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let path = raw_path.split('?').next().unwrap_or(raw_path);
                    if let Some(body) = routes.get(path) {
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(header.as_bytes());
                        let _ = stream.write_all(body);
                    } else {
                        let _ = stream.write_all(
                            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    }
                });
            }
        });

        Self {
            port,
            hits,
            shutdown,
            handle: Some(handle),
        }
    }

    fn start_dir(root: &Path) -> Self {
        let mut routes = HashMap::new();
        collect_routes(root, root, &mut routes);
        Self::start(routes)
    }

    fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn hit_count(&self) -> usize {
        self.hits.load(Ordering::Relaxed)
    }
}

fn collect_routes(root: &Path, dir: &Path, out: &mut HashMap<String, Vec<u8>>) {
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if path.is_dir() {
            collect_routes(root, &path, out);
        } else if path.is_file() {
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            out.insert(format!("/{rel}"), fs::read(&path).unwrap());
        }
    }
}

impl Drop for TestHttpServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        let _ = std::net::TcpStream::connect(("127.0.0.1", self.port));
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[test]
fn origin_validation_rejects_non_https_non_loopback_credentials_and_cross_origin() {
    assert!(PinnedOrigin::parse("https://taps.example.com").is_ok());
    assert!(PinnedOrigin::parse("http://127.0.0.1:8080").is_ok());
    assert!(PinnedOrigin::parse("http://localhost:8080").is_ok());
    assert!(PinnedOrigin::parse("http://taps.example.com").is_err());
    assert!(PinnedOrigin::parse("file:///etc/passwd").is_err());
    assert!(PinnedOrigin::parse("ssh://git@github.com/org/repo").is_err());
    assert!(PinnedOrigin::parse("https://user:secret@taps.example.com").is_err());

    let origin = PinnedOrigin::parse("https://taps.example.com").unwrap();
    assert!(
        origin
            .validate_target_url("https://taps.example.com/root.json")
            .is_ok()
    );
    assert!(
        origin
            .validate_target_url("https://evil.example.com/root.json")
            .is_err()
    );
    assert!(
        origin
            .validate_target_url("https://taps.example.com:8443/root.json")
            .is_err()
    );
    assert!(
        origin
            .validate_target_url("http://taps.example.com/root.json")
            .is_err()
    );
}

#[test]
fn confined_fetcher_fetches_pinned_origin_and_blocks_cross_origin_and_oversized_payloads() {
    let mut routes = HashMap::new();
    routes.insert("/root.json".to_string(), br#"{"ok":true}"#.to_vec());
    routes.insert("/huge.bin".to_string(), vec![b'x'; 2048]);
    let allowed_server = TestHttpServer::start(routes);

    let mut other_routes = HashMap::new();
    other_routes.insert("/secret.txt".to_string(), b"do-not-reach".to_vec());
    let forbidden_server = TestHttpServer::start(other_routes);

    let fetcher = ConfinedRemoteFetcher::new();
    let limits = ConfinedFetchLimits {
        max_bytes: 512,
        max_files: 8,
        timeout_secs: 15,
    };

    // Allowed origin fetch succeeds.
    let bytes = fetcher
        .fetch_bytes_confined(
            &format!("{}/root.json", allowed_server.origin()),
            &allowed_server.origin(),
            &limits,
        )
        .expect("pinned origin fetch should succeed");
    assert_eq!(bytes, br#"{"ok":true}"#);

    // Cross-origin URL is rejected fail-closed without ever contacting forbidden server.
    let err = fetcher
        .fetch_bytes_confined(
            &format!("{}/secret.txt", forbidden_server.origin()),
            &allowed_server.origin(),
            &limits,
        )
        .expect_err("cross-origin fetch must fail closed");
    assert!(err.to_string().contains("port") || err.to_string().contains("origin"));
    assert_eq!(forbidden_server.hit_count(), 0);

    // Oversized payload is rejected fail-closed.
    let size_err = fetcher
        .fetch_bytes_confined(
            &format!("{}/huge.bin", allowed_server.origin()),
            &allowed_server.origin(),
            &limits,
        )
        .expect_err("oversized payload must be rejected");
    assert!(!size_err.to_string().is_empty());

    // Even if a confined subprocess tries to ask the proxy directly for the forbidden origin,
    // the proxy MUST return 403 Forbidden and never contact forbidden_server.
    let proxy = OriginPinnedProxy::start(
        PinnedOrigin::parse(&allowed_server.origin()).unwrap(),
        512,
        Duration::from_secs(10),
    )
    .unwrap();
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", proxy.port())).unwrap();
    let req = format!(
        "GET {}/secret.txt HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
        forbidden_server.origin(),
        forbidden_server.port
    );
    stream.write_all(req.as_bytes()).unwrap();
    let mut resp = String::new();
    stream.read_to_string(&mut resp).unwrap();
    assert!(
        resp.contains("403 Forbidden"),
        "unexpected response: {resp}"
    );
    assert_eq!(forbidden_server.hit_count(), 0);
}

#[test]
fn confined_fetcher_blocks_host_secret_reads_and_direct_non_proxy_network() {
    // Prepare a synthetic Host Store secret file and an unrelated local server.
    let host_secret_dir = tempfile::tempdir().unwrap();
    let secret_file = host_secret_dir.path().join("openai.key");
    fs::write(&secret_file, "sk-top-secret-credential").unwrap();

    let mut routes = HashMap::new();
    routes.insert("/ok".to_string(), b"ok".to_vec());
    let direct_server = TestHttpServer::start(routes);

    let fetcher =
        ConfinedRemoteFetcher::new().with_denied_read_paths([host_secret_dir.path().to_path_buf()]);
    let proxy = OriginPinnedProxy::start(
        PinnedOrigin::parse("https://taps.example.com").unwrap(),
        1024,
        Duration::from_secs(10),
    )
    .unwrap();
    let staging = tempfile::tempdir().unwrap();

    // 1. Subprocess cannot read denied Host Store secret file.
    let cat_out = fetcher
        .run_confined_subprocess(
            Path::new("/bin/cat"),
            &[secret_file.to_string_lossy().into_owned()],
            staging.path(),
            proxy.port(),
            Duration::from_secs(10),
        )
        .expect("confined subprocess invocation should execute");
    assert!(
        !cat_out.status.success(),
        "confined fetcher must not read Host Store secret file"
    );
    assert!(
        !String::from_utf8_lossy(&cat_out.stdout).contains("sk-top-secret-credential"),
        "secret contents leaked into stdout"
    );

    // 2. Subprocess cannot bypass the proxy to hit another TCP port directly (Seatbelt/Landlock blocks it).
    let bypass_out = fetcher
        .run_confined_subprocess(
            Path::new("/usr/bin/curl"),
            &[
                "--fail".to_string(),
                "--silent".to_string(),
                "--noproxy".to_string(),
                "*".to_string(),
                "--max-time".to_string(),
                "3".to_string(),
                format!("{}/ok", direct_server.origin()),
            ],
            staging.path(),
            proxy.port(),
            Duration::from_secs(10),
        )
        .expect("confined curl invocation should execute");
    assert!(
        !bypass_out.status.success(),
        "confined fetcher must not reach non-proxy network endpoints directly"
    );
    assert_eq!(direct_server.hit_count(), 0);

    // 3. Subprocess environment carries zero Host credentials.
    let env_out = fetcher
        .run_confined_subprocess(
            Path::new("/usr/bin/env"),
            &[],
            staging.path(),
            proxy.port(),
            Duration::from_secs(10),
        )
        .expect("confined env invocation should execute");
    assert!(env_out.status.success());
    let env_text = String::from_utf8_lossy(&env_out.stdout);
    assert!(!env_text.contains("OPENAI_API_KEY="));
    assert!(!env_text.contains("OPENROUTER_API_KEY="));
    assert!(!env_text.contains("GITHUB_TOKEN="));
    assert!(!env_text.contains("SSH_AUTH_SOCK="));
}

#[test]
fn confined_fetcher_fetches_json_and_pinned_git_snapshots_with_zero_postinstall() {
    // 1. JSON PackageSnapshot bundle fetch.
    let sample_snapshot = PackageSnapshot {
        source_name: "hello-pkg".to_string(),
        entries: vec![PackageSnapshotEntry {
            path: "man/hello.md".to_string(),
            bytes: b"# Hello\n".to_vec(),
            executable: false,
        }],
    };
    let mut json_routes = HashMap::new();
    json_routes.insert(
        "/hello-pkg.json".to_string(),
        serde_json::to_vec(&sample_snapshot).unwrap(),
    );
    let json_server = TestHttpServer::start(json_routes);
    let fetcher = ConfinedRemoteFetcher::new();
    let limits = ConfinedFetchLimits::default();

    let fetched_json = fetcher
        .fetch_package_snapshot_confined(
            &format!("{}/hello-pkg.json", json_server.origin()),
            &json_server.origin(),
            None,
            &limits,
        )
        .expect("JSON PackageSnapshot fetch should succeed");
    assert_eq!(fetched_json, sample_snapshot);

    // 2. Pinned-commit Git repo served over dumb HTTP with a trap `postinstall.sh`.
    let git_fixture = tempfile::tempdir().unwrap();
    let work_repo = git_fixture.path().join("work");
    let bare_repo = git_fixture.path().join("serve").join("sample-pkg.git");
    fs::create_dir_all(&work_repo).unwrap();
    fs::create_dir_all(bare_repo.parent().unwrap()).unwrap();

    let marker_file = git_fixture.path().join("postinstall-ran.marker");
    fs::write(
        work_repo.join("alan-package.toml"),
        "id = \"sample-pkg\"\nversion = \"1.0.0\"\ndescription = \"Sample\"\n",
    )
    .unwrap();
    fs::create_dir_all(work_repo.join("man")).unwrap();
    fs::write(work_repo.join("man/sample.md"), "# Sample manual\n").unwrap();
    let trap_script = work_repo.join("postinstall.sh");
    fs::write(
        &trap_script,
        format!("#!/bin/sh\ntouch {}\n", marker_file.display()),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&trap_script, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let run_git = |cwd: &Path, args: &[&str]| {
        let out = Command::new("/usr/bin/git")
            .current_dir(cwd)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .expect("run git fixture command");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    run_git(&work_repo, &["init", "-b", "main"]);
    run_git(&work_repo, &["add", "."]);
    run_git(&work_repo, &["commit", "-m", "initial"]);
    let commit_sha = run_git(&work_repo, &["rev-parse", "HEAD"]);

    run_git(
        git_fixture.path(),
        &[
            "clone",
            "--bare",
            work_repo.to_str().unwrap(),
            bare_repo.to_str().unwrap(),
        ],
    );
    run_git(&bare_repo, &["update-server-info"]);

    let git_server = TestHttpServer::start_dir(bare_repo.parent().unwrap());
    let git_url = format!("{}/sample-pkg.git", git_server.origin());

    let snapshot = fetcher
        .fetch_package_snapshot_confined(&git_url, &git_server.origin(), Some(&commit_sha), &limits)
        .expect("confined pinned-commit git fetch should succeed");

    assert_eq!(snapshot.source_name, "sample-pkg");
    assert!(
        snapshot.entries.iter().any(|e| e.path == "man/sample.md"),
        "expected manual entry in snapshot"
    );
    assert!(
        !snapshot.entries.iter().any(|e| e.path.starts_with(".git")),
        ".git metadata must be stripped from snapshot"
    );
    assert!(
        !marker_file.exists(),
        "postinstall.sh must NEVER be executed during fetch"
    );

    // Mismatched pinned commit fails closed.
    let bad_commit = "0000000000000000000000000000000000000000";
    assert!(
        fetcher
            .fetch_package_snapshot_confined(
                &git_url,
                &git_server.origin(),
                Some(bad_commit),
                &limits,
            )
            .is_err(),
        "mismatched pinned commit must fail closed"
    );
}
