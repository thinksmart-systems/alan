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
fn promotes_three_cli_three_host_one_app_preserving_bytes_and_modes() {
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
        assert_eq!(doc["targets"].as_object().unwrap().len(), 3);
        assert_eq!(doc["host_bundles"].as_object().unwrap().len(), 3);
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
    assert_eq!(sums.lines().count(), 7);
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
fn four_target_beta_promotes_without_downloading_or_republishing_intel() {
    let beta = Beta::new();
    let latest = beta.assets.join("latest.json");
    let checksums = beta.assets.join("checksums.txt");
    let mut doc = read(&latest);
    let mut sums = fs::read_to_string(&checksums).unwrap();
    // The workflow only downloads the three supported targets from a legacy Beta.
    for (section, prefix) in [("targets", "alan"), ("host_bundles", "alan-host")] {
        let path = package(beta.root.path(), prefix, BETA, INTEL);
        let name = path.file_name().unwrap().to_str().unwrap();
        let digest = hash(&path);
        sums.push_str(&format!("{digest}  {name}\n"));
        doc[section][INTEL] = json!({"asset":name,"sha256":digest,
            "size":path.metadata().unwrap().len(),"signed":true,"notarized":true});
    }
    fs::write(&latest, doc.to_string()).unwrap();
    fs::write(checksums, sums).unwrap();
    beta.refresh();
    fails(beta.checked().args(["--targets", INTEL]), "Unknown target");
    run(&mut beta.checked());
    assert_eq!(read(latest), doc);
    let out = beta.stable();
    let stable = read(out.join("latest.json"));
    for section in ["targets", "host_bundles"] {
        assert_eq!(stable[section].as_object().unwrap().len(), 3);
        assert!(stable[section].get(INTEL).is_none());
    }
    assert!(
        !fs::read_to_string(out.join("checksums.txt"))
            .unwrap()
            .contains(INTEL)
    );
    for asset in fs::read_dir(out).unwrap() {
        assert!(!asset.unwrap().file_name().to_string_lossy().contains(INTEL));
    }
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
            format!("notary-host-{MAC}.json"),
            "Accepted",
            "Invalid",
            "expected 'Accepted'",
        ),
        (
            format!("notary-{MAC}.json"),
            "Accepted",
            "Invalid",
            "expected 'Accepted'",
        ),
        (
            format!("signing-proof-host-{MAC}.txt"),
            "sha256=",
            "sha256=f",
            "binary sha256",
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

#[test]
fn promotes_auto_incremented_patch_only_when_prior_patch_tags_exist() {
    let root = tempdir().unwrap();
    let d = root.path();
    let sha = repo(d);
    git(d, &["init", "--bare", "origin.git"]);
    git(d, &["remote", "add", "origin", "./origin.git"]);
    git(d, &["push", "origin", "main"]);

    let next_stable = "0.1.16";
    let next_beta = "0.1.16-beta.20261229.401";
    let assets = d.join("beta-assets");
    for (prefix, suffix) in [("alan", ""), ("alan-host", "-host")] {
        for target in TARGETS {
            package(&assets, prefix, next_beta, target);
            if target.ends_with("-apple-darwin") {
                proof(&assets, suffix, target);
            }
        }
    }
    let app_path = assets.join(format!("Alan-{next_beta}-{MAC}.zip"));
    {
        let mut zip = ZipWriter::new(File::create(&app_path).unwrap());
        let mut plist = plist::Dictionary::new();
        for (k, v) in [
            ("CFBundleIdentifier", "systems.thinksmart.alan"),
            ("CFBundleShortVersionString", next_stable),
            ("CFBundleVersion", "401"),
        ] {
            plist.insert(k.into(), v.into());
        }
        let mut data = Vec::new();
        plist::Value::Dictionary(plist)
            .to_writer_xml(&mut data)
            .unwrap();
        let app_json = json!({"version": next_stable, "build": 401}).to_string();
        for (name, content) in [
            (GUI, &b"gui bytes"[..]),
            (CLI, b"cli bytes"),
            (ICON, b"icns"),
            (SEAL, b"signature"),
            (TICKET, b"ticket"),
            ("Alan.app/Contents/Info.plist", &data),
            (
                "Alan.app/Contents/Resources/nsh/app.json",
                app_json.as_bytes(),
            ),
        ] {
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
            zip.write_all(content).unwrap();
        }
        zip.finish().unwrap();
        sidecar(&app_path);
    }
    let app_proof_text = format!(
        "signed=true\nnotarized=true\nnotary_id=id-1\nnotary_status=Accepted\nAuthority=Developer ID Application: Test\nsatisfies its Designated Requirement\napp=Alan.app\nbundle_id=systems.thinksmart.alan\ntarget={MAC}\nversion={next_stable}\nsource=Notarized Developer ID\nThe validate action worked!\n"
    );
    fs::write(
        assets.join(format!("signing-proof-app-{MAC}.txt")),
        app_proof_text,
    )
    .unwrap();
    fs::write(
        assets.join(format!("notary-app-{MAC}.json")),
        "{\"status\":\"Accepted\",\"id\":\"id-1\"}\n",
    )
    .unwrap();
    run(command(&assets, "manifest").args([
        "--assets-dir",
        ".",
        "--version",
        next_beta,
        "--channel",
        "beta",
        "--target-sha",
        &sha,
        "--commit",
        &sha[..7],
        "--require-apple-notarized",
        "--verify-archives",
    ]));

    // Without prior v0.1.15 tag, promoting 0.1.16 fails closed.
    fails(
        command(d, "promote").args([
            "--beta-dir",
            "beta-assets",
            "--output-dir",
            "release-assets",
            "--version",
            next_stable,
            "--source-beta-version",
            next_beta,
        ]),
        "skips missing tag refs/tags/v0.1.15",
    );

    // Once v0.1.15 exists, promoting auto-incremented patch 0.1.16 succeeds cleanly.
    git(d, &["tag", TAG, &sha]);
    run(command(d, "promote").args([
        "--beta-dir",
        "beta-assets",
        "--output-dir",
        "release-assets",
        "--version",
        next_stable,
        "--source-beta-version",
        next_beta,
        "--summary-out",
        "summary.json",
        "--published-at",
        TIMESTAMP,
    ]));
    let summary = read(d.join("summary.json"));
    assert_eq!(summary["version"], next_stable);
    assert_eq!(summary["tag"], "v0.1.16");
    assert_eq!(summary["promoted_from"], next_beta);
}
