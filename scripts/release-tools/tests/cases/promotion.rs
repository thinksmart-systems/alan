use super::*;

struct Beta {
    root: TempDir,
    assets: PathBuf,
    sha: String,
}

impl Beta {
    fn new() -> Self {
        let root = tempdir().unwrap();
        let d = root.path();
        let sha = repo(d);
        git(d, &["init", "--bare", "origin.git"]);
        git(d, &["remote", "add", "origin", "./origin.git"]);
        git(d, &["push", "origin", "main"]);
        let assets = d.join("beta-assets");
        for (prefix, suffix) in [("alan", ""), ("alan-host", "-host")] {
            for target in TARGETS {
                package(&assets, prefix, BETA, target);
                if target.ends_with("-apple-darwin") {
                    proof(&assets, suffix, target);
                }
            }
        }
        App::default().write(&assets);
        proof(&assets, "-app", MAC);
        run(manifest(&assets, BETA).args([
            "--target-sha",
            &sha,
            "--commit",
            &sha[..7],
            "--require-apple-notarized",
            "--verify-archives",
        ]));
        let beta = Self { root, assets, sha };
        beta.refresh();
        beta
    }

    fn api(&self) -> PathBuf {
        self.root.path().join("release.json")
    }
    fn stable(&self) -> PathBuf {
        self.root.path().join("release-assets")
    }
    fn refresh(&self) {
        let items:Vec<_>=fs::read_dir(&self.assets).unwrap().map(|f|{
            let path=f.unwrap().path();
            json!({"name":path.file_name().unwrap().to_str().unwrap(),"state":"uploaded","digest":format!("sha256:{}",hash(&path))})
        }).collect();
        fs::write(
            self.api(),
            json!({"target_commitish":self.sha,"assets":items}).to_string(),
        )
        .unwrap();
    }
    fn cmd(&self) -> Command {
        let mut cmd = command(self.root.path(), "promote");
        cmd.args([
            "--beta-dir",
            "beta-assets",
            "--output-dir",
            "release-assets",
            "--summary-out",
            "summary.json",
        ]);
        cmd
    }
    fn checked(&self) -> Command {
        let mut cmd = self.cmd();
        cmd.args([
            "--require-release-digest",
            "--beta-release-json",
            "release.json",
        ]);
        cmd
    }

    fn replace_app(&self, app: App<'_>) {
        // Keep outer digests consistent so invalid app metadata is reached.
        let path = app.write(&self.assets);
        let asset = path.file_name().unwrap().to_str().unwrap();
        let latest = self.assets.join("latest.json");
        let mut doc = read(&latest);
        let old = doc["apps"][MAC]["sha256"].as_str().unwrap().to_owned();
        let sha = hash(&path);
        doc["apps"][MAC]["sha256"] = json!(sha);
        doc["apps"][MAC]["size"] = json!(path.metadata().unwrap().len());
        fs::write(latest, doc.to_string()).unwrap();
        let sums = self.assets.join("checksums.txt");
        let text = fs::read_to_string(&sums).unwrap();
        assert!(text.contains(asset));
        fs::write(sums, text.replace(&old, &sha)).unwrap();
        self.refresh();
    }
}

#[test]
fn promotes_four_cli_four_host_one_app_preserving_bytes_and_modes() {
    let beta = Beta::new();
    run(beta.checked().args([
        "--version",
        STABLE,
        "--source-beta-version",
        BETA,
        "--check-remote-tags",
        "--published-at",
        TIMESTAMP,
    ]));
    let stable = beta.stable();
    let summary = read(beta.root.path().join("summary.json"));
    let latest = read(stable.join("latest.json"));
    for doc in [&summary, &latest] {
        assert_eq!(doc["version"], STABLE);
        assert_eq!(doc["tag"], TAG);
        assert_eq!(doc["promoted_from"], BETA);
        assert_eq!(doc["target_sha"], beta.sha);
        assert_eq!(doc["commit"], &beta.sha[..7]);
        assert_eq!(doc["channel"], "stable");
        assert_eq!(doc["targets"].as_object().unwrap().len(), 4);
        assert_eq!(doc["host_bundles"].as_object().unwrap().len(), 4);
        assert_eq!(doc["apps"].as_object().unwrap().len(), 1);
    }
    assert_eq!(latest["published_at"], TIMESTAMP);
    assert_eq!(latest["apps"][MAC]["notarized"], true);
    for (prefix, product, section) in [
        ("alan", "alan-cli", "targets"),
        ("alan-host", "alan-host", "host_bundles"),
    ] {
        for target in TARGETS {
            let name = format!("{prefix}-{STABLE}-{target}.tar.gz");
            let digest = hash(&stable.join(&name));
            assert_eq!(
                fs::read_to_string(stable.join(format!("{name}.sha256"))).unwrap(),
                format!("{digest}  {name}\n")
            );
            let mut tar =
                tar::Archive::new(GzDecoder::new(File::open(stable.join(&name)).unwrap()));
            let expected = binary(prefix, target);
            let mut files = 0;
            for entry in tar.entries().unwrap() {
                let mut entry = entry.unwrap();
                let mut bytes = Vec::new();
                entry.read_to_end(&mut bytes).unwrap();
                match entry.path().unwrap().to_str().unwrap() {
                    "." | "./" => continue,
                    "./alan" => {
                        assert_eq!(entry.header().mode().unwrap(), 0o755);
                        assert_eq!(bytes, expected);
                        assert_eq!(summary[section][target]["binary_sha256"], sha(&bytes));
                    }
                    "./manifest.json" => {
                        let text = String::from_utf8(bytes).unwrap();
                        assert!(text.contains(r#""binaries": ["alan"]"#));
                        let meta: Value = serde_json::from_str(&text).unwrap();
                        assert_eq!(meta["product"], product);
                        assert_eq!(meta["version"], STABLE);
                        assert_eq!(meta["channel"], "stable");
                        assert_eq!(meta["promoted_from"], BETA);
                        assert_eq!(meta["binary_sha256"], sha(&expected));
                    }
                    name => panic!("unexpected entry {name}"),
                }
                files += 1;
            }
            assert_eq!(files, 2);
        }
    }
    let stable_zip = stable.join(format!("Alan-{STABLE}-{MAC}.zip"));
    let beta_zip = beta.assets.join(format!("Alan-{BETA}-{MAC}.zip"));
    assert_eq!(fs::read(stable_zip).unwrap(), fs::read(beta_zip).unwrap());
    assert_eq!(summary["apps"][MAC]["gui_binary_sha256"], sha(b"gui bytes"));
    assert_eq!(
        summary["apps"][MAC]["bundled_cli_sha256"],
        sha(b"cli bytes")
    );
    let sums = fs::read_to_string(stable.join("checksums.txt")).unwrap();
    assert_eq!(sums.lines().count(), 9);
    for line in sums.lines() {
        let (expected, name) = line.split_once("  ").unwrap();
        assert_eq!(hash(&stable.join(name)), expected);
    }
    let rendered = run(command(beta.root.path(), "summary")
        .arg("summary.json")
        .env("DRY_RUN", "true"));
    assert!(rendered.contains("dry-run") && rendered.contains(TAG) && rendered.contains(BETA));
    assert_eq!(rendered.matches("Alan.app").count(), 1);
}

#[test]
fn mismatched_artifacts_release_api_and_sidecars_are_refused() {
    let beta = Beta::new();
    let name = format!("alan-{BETA}-{LINUX}.tar.gz");
    let path = beta.assets.join(&name);
    let original = fs::read(&path).unwrap();
    fs::write(&path, b"tampered").unwrap();
    fails(&mut beta.cmd(), "Size mismatch");
    fs::write(&path, &original).unwrap();
    let mut api = read(beta.api());
    let index = api["assets"]
        .as_array()
        .unwrap()
        .iter()
        .position(|a| a["name"] == name)
        .unwrap();
    for (field, value, message) in [
        (
            "digest",
            json!(format!("sha256:{}", "0".repeat(64))),
            "API digest mismatch",
        ),
        ("digest", Value::Null, "Missing API digest"),
        ("state", json!("pending"), "Invalid upload state"),
    ] {
        let old = api["assets"][index][field].take();
        api["assets"][index][field] = value;
        fs::write(beta.api(), api.to_string()).unwrap();
        fails(&mut beta.checked(), message);
        api["assets"][index][field] = old;
    }
    beta.refresh();
    fs::write(beta.assets.join(format!("{name}.sha256")), "f".repeat(64)).unwrap();
    fails(&mut beta.checked(), "SHA-256 mismatch");
    sidecar(&path);
    let checksums = beta.assets.join("checksums.txt");
    fs::write(
        &checksums,
        format!("{}  {name}\n", "f".repeat(64)).repeat(2),
    )
    .unwrap();
    fails(&mut beta.cmd(), "duplicate checksum");
}

#[test]
fn missing_notarization_gatekeeper_and_signing_proof_mismatches_refused() {
    let beta = Beta::new();
    for (name, before, after, msg) in [
        (
            format!("notary-host-{INTEL}.json"),
            "Accepted",
            "Invalid",
            "expected 'Accepted'",
        ),
        (
            format!("signing-proof-app-{MAC}.txt"),
            "source=Notarized Developer ID",
            "",
            "Notarized Developer ID",
        ),
        (
            format!("signing-proof-app-{MAC}.txt"),
            "version=0.1.15",
            "version=0.1.15-beta.1",
            "channel-neutral",
        ),
        (
            format!("signing-proof-{MAC}.txt"),
            "sha256=",
            "sha256=f",
            "binary sha256",
        ),
        (
            format!("signing-proof-{MAC}.txt"),
            "notary_id=id-1",
            "notary_id=other",
            "notary_id",
        ),
        (
            format!("signing-proof-app-{MAC}.txt"),
            "The validate action worked!",
            "",
            "validate action",
        ),
    ] {
        let path = beta.assets.join(name);
        let original = fs::read_to_string(&path).unwrap();
        fs::write(&path, original.replace(before, after)).unwrap();
        beta.refresh();
        fails(&mut beta.checked(), msg);
        fs::write(path, original).unwrap();
    }
}

#[test]
fn non_neutral_and_unstapled_app_rejected() {
    let beta = Beta::new();
    for (app, msg) in [
        (
            App {
                short: BETA,
                ..Default::default()
            },
            "not channel-neutral",
        ),
        (
            App {
                nsh: BETA,
                ..Default::default()
            },
            "nsh/app.json",
        ),
        (
            App {
                build: BETA,
                ..Default::default()
            },
            "non-neutral CFBundleVersion",
        ),
        (
            App {
                omit: TICKET,
                ..Default::default()
            },
            "Contents/CodeResources",
        ),
        (
            App {
                omit: SEAL,
                ..Default::default()
            },
            "_CodeSignature/CodeResources",
        ),
    ] {
        beta.replace_app(app);
        fails(&mut beta.checked(), msg);
    }
}

#[test]
fn local_and_remote_tags_missing_ancestry_and_version_drift_refused() {
    let beta = Beta::new();
    let d = beta.root.path();
    fails(
        beta.cmd().args(["--source-beta-version", "0.1.15-beta.1"]),
        "--source-beta-version",
    );
    fails(
        beta.cmd().args(["--version", "0.1.16"]),
        "Cargo.toml workspace.package.version",
    );
    git(d, &["checkout", "-b", "unmerged"]);
    git(d, &["commit", "--allow-empty", "-m", "unmerged"]);
    let unmerged = git(d, &["rev-parse", "HEAD"]);
    let latest = beta.assets.join("latest.json");
    let mut doc = read(&latest);
    doc["target_sha"] = json!(unmerged);
    doc["commit"] = json!(&unmerged[..7]);
    fs::write(&latest, doc.to_string()).unwrap();
    fails(&mut beta.cmd(), "not an ancestor");
    doc["target_sha"] = json!(beta.sha);
    doc["commit"] = json!(&beta.sha[..7]);
    fs::write(&latest, doc.to_string()).unwrap();
    git(d, &["tag", TAG, &beta.sha]);
    fails(&mut beta.cmd(), "already exists locally");
    git(d, &["push", "origin", TAG]);
    git(d, &["tag", "-d", TAG]);
    fails(
        beta.cmd().arg("--check-remote-tags"),
        "already exists on origin",
    );
}
