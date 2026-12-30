use super::*;

#[test]
fn deterministic_nested_assets_all_targets_and_sorted_checksums() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    let mut sums = Vec::new();
    let mut records = json!({});
    for target in TARGETS {
        let nested = dir.join(target);
        let path = package(&nested, "alan", STABLE, target);
        let apple = target.ends_with("-apple-darwin");
        if apple {
            proof(&nested, "", target);
        }
        let name = path.file_name().unwrap().to_str().unwrap();
        let digest = hash(&path);
        sums.push((name.to_owned(), digest.clone()));
        records[target] = json!({
            "asset":name,
            "url":format!("https://github.com/thinksmart-systems/alan/releases/download/{TAG}/{name}"),
            "sha256":digest,"size":path.metadata().unwrap().len(),"signed":apple,"notarized":apple
        });
    }
    let release = format!("https://github.com/thinksmart-systems/alan/releases/tag/{TAG}");
    let expected = json!({"schema_version":1,"product":"alan","channel":"stable","version":STABLE,
        "tag":TAG,"published_at":TIMESTAMP,"release_url":release,"notes_url":release,
        "installer_url":"https://alanworks.app/install.sh","targets":records});
    sums.sort();
    let expected_sums = sums
        .iter()
        .map(|(name, d)| format!("{d}  {name}\n"))
        .collect::<String>();
    for _ in 0..2 {
        run(manifest(dir, STABLE).args([
            "--tag",
            TAG,
            "--published-at",
            TIMESTAMP,
            "--verify-archives",
            "--require-apple-notarized",
            "--output-manifest",
            "out/latest.json",
            "--output-checksums",
            "out/checksums.txt",
        ]));
        assert_eq!(
            fs::read_to_string(dir.join("out/latest.json")).unwrap(),
            serde_json::to_string_pretty(&expected).unwrap() + "\n"
        );
        assert_eq!(
            fs::read_to_string(dir.join("out/checksums.txt")).unwrap(),
            expected_sums
        );
    }
}

#[test]
fn missing_duplicate_targets_and_malformed_or_mismatched_sidecars() {
    let tmp = tempdir().unwrap();
    let d = tmp.path();
    fails(&mut manifest(d, STABLE), "Missing release archives");
    let name = format!("alan-{STABLE}-{MAC}.tar.gz");
    let nested = d.join("nested");
    let archive = package(&nested, "alan", STABLE, MAC);
    package(&d.join("dup"), "alan", STABLE, MAC);
    fails(&mut manifest(d, STABLE), "Ambiguous duplicate");
    fs::remove_dir_all(d.join("dup")).unwrap();
    let digest = hash(&archive);
    for (body, msg) in [
        (format!("{}  {name}", "0".repeat(64)), "SHA-256 mismatch"),
        (format!("{digest}  other"), "references"),
        (format!("{digest}\n{digest}"), "one checksum line"),
        (String::from("bad"), "Malformed SHA-256"),
    ] {
        fs::write(nested.join(format!("{name}.sha256")), body).unwrap();
        fails(&mut manifest(d, STABLE), msg);
    }
}

#[test]
fn version_tag_commit_and_time_validation() {
    let tmp = tempdir().unwrap();
    let d = tmp.path();
    let target_sha = "c33f4bb0".repeat(5);
    for (v, extra, reason) in [
        (TAG, vec![], "must not start with 'v'"),
        (STABLE, vec!["--tag", "v0.1.16"], "does not match version"),
        (
            STABLE,
            vec!["--published-at", "2026-11-20 00:00:00"],
            "published_at",
        ),
        (
            STABLE,
            vec!["--published-at", "2026-02-30T00:00:00Z"],
            "published_at",
        ),
        (STABLE, vec!["--channel", "nightly"], "Invalid channel"),
        (STABLE, vec!["--channel", "beta"], "pre-release suffix"),
        (BETA, vec!["--tag", TAG], "must be 'beta' or"),
        (
            BETA,
            vec!["--target-sha", &target_sha, "--commit", "abcdef0"],
            "does not start with commit",
        ),
        (BETA, vec!["--promoted-from", BETA], "only valid for stable"),
        (
            STABLE,
            vec!["--promoted-from", "0.1.16-beta.2"],
            "matching base version",
        ),
        (
            STABLE,
            vec!["--targets", MAC, "--signed-targets", LINUX],
            "Unknown target",
        ),
        (BETA, vec!["--targets", INTEL], "Unknown target"),
        (
            STABLE,
            vec!["--require-host-targets", INTEL],
            "Unknown target",
        ),
    ] {
        fails(manifest(d, v).args(extra), reason);
    }
}

#[test]
fn beta_accepts_rolling_and_versioned_tags() {
    let tmp = tempdir().unwrap();
    let d = tmp.path();
    populate(d, BETA);
    let explicit = format!("v{BETA}");
    run(manifest(d, BETA).args(["--tag", &explicit]));
    let doc = read(d.join("latest.json"));
    assert_eq!(doc["tag"], explicit);
    assert!(doc.get("commit").is_none());
    let target_sha = "c33f4bb0".repeat(5);
    run(manifest(d, BETA).args([
        "--verify-archives",
        "--commit",
        "c33f4bb",
        "--target-sha",
        &target_sha,
    ]));
    let doc = read(d.join("latest.json"));
    assert_eq!(doc["tag"], "beta");
    assert_eq!(doc["version"], BETA);
    assert_eq!(doc["channel"], "beta");
    assert_eq!(doc["commit"], "c33f4bb");
    assert_eq!(doc["target_sha"], target_sha);
    assert!(doc.get("promoted_from").is_none());
    for target in TARGETS {
        let asset = format!("alan-{BETA}-{target}.tar.gz");
        let path = d.join(&asset);
        let record = &doc["targets"][target];
        assert_eq!(
            record["url"],
            format!("https://github.com/thinksmart-systems/alan/releases/download/beta/{asset}")
        );
        assert_eq!(record["sha256"], hash(&path));
        assert_eq!(record["size"], path.metadata().unwrap().len());
    }
}

#[test]
fn signed_notarized_overrides_proof_conflicts_and_raw_codesign() {
    let tmp = tempdir().unwrap();
    let d = tmp.path();
    populate(d, STABLE);
    package(d, "alan-host", STABLE, MAC);
    run(manifest(d, STABLE).args([
        "--signed-targets",
        MAC,
        "--notarized-targets",
        MAC,
        "--require-apple-notarized",
    ]));
    let doc = read(d.join("latest.json"));
    assert_eq!(doc["targets"][MAC]["signed"], true);
    assert_eq!(doc["host_bundles"][MAC]["notarized"], true);
    assert_eq!(doc["targets"][LINUX]["signed"], false);
    proof(d, "", MAC);
    fs::write(
        d.join(format!("signing-proof-{MAC}.txt")),
        "Authority=Developer ID Application: Test\nsatisfies its Designated Requirement\n",
    )
    .unwrap();
    fs::write(
        d.join(format!("signing-proof-host-{MAC}.txt")),
        "Signature=adhoc\nsigned=false\n",
    )
    .unwrap();
    run(&mut manifest(d, STABLE));
    let doc = read(d.join("latest.json"));
    for field in ["signed", "notarized"] {
        assert_eq!(doc["targets"][MAC][field], true);
        assert_eq!(doc["host_bundles"][MAC][field], false);
    }
    fails(
        manifest(d, STABLE).arg("--require-apple-notarized"),
        "must be signed and notarized",
    );
    fails(
        manifest(d, STABLE).args(["--signed-targets", MAC]),
        "unsigned/ad-hoc",
    );
    fs::write(
        d.join(format!("notary-{MAC}.json")),
        r#"{"status":"Invalid"}"#,
    )
    .unwrap();
    fails(&mut manifest(d, STABLE), "expected 'Accepted'");
}

#[test]
fn malformed_tars_rejected_before_any_metadata_write() {
    let tmp = tempdir().unwrap();
    let d = tmp.path();
    let archive = package(d, "alan", STABLE, LINUX);
    let check = |msg: &str| {
        fails(
            manifest(d, STABLE).args(["--verify-archives", "--targets", LINUX]),
            msg,
        )
    };
    let bin = ("./alan", &b"binary"[..]);
    let meta = ("./manifest.json", &b"{}"[..]);
    for (entries, msg) in [
        (
            vec![bin, meta, ("./alan-os-host", b"legacy")],
            "forbidden legacy executable",
        ),
        (
            vec![bin, meta, ("../outside", b"extra")],
            "Unsafe archive entry",
        ),
        (vec![bin, meta], "binaries="),
        (vec![bin, bin, meta], "Duplicate ./alan"),
        (vec![bin], "missing ./manifest.json"),
        (vec![meta], "missing ./alan"),
    ] {
        tarball(&archive, &entries);
        check(msg);
    }
    let bad =
        json!({"binaries":["alan"],"target":LINUX,"version":STABLE,"binary_sha256":"f".repeat(64)});
    tarball(
        &archive,
        &[bin, ("./manifest.json", bad.to_string().as_bytes())],
    );
    check("binary_sha256");
    assert!(!d.join("latest.json").exists());
}

#[test]
fn required_host_bundle() {
    let tmp = tempdir().unwrap();
    let d = tmp.path();
    populate(d, STABLE);
    let host = package(d, "alan-host", STABLE, MAC);
    let mut cmd = manifest(d, STABLE);
    cmd.args(["--verify-archives", "--require-host-targets", MAC]);
    run(&mut cmd);
    let record = &read(d.join("latest.json"))["host_bundles"][MAC];
    assert_eq!(record["asset"], host.file_name().unwrap().to_str().unwrap());
    assert_eq!(record["sha256"], hash(&host));
    assert!(
        fs::read_to_string(d.join("checksums.txt"))
            .unwrap()
            .contains(&hash(&host))
    );
    fs::remove_file(host).unwrap();
    fails(&mut cmd, "Missing required host bundle");
}

#[test]
fn app_bundle_checksums_and_required_proofs() {
    let tmp = tempdir().unwrap();
    let d = tmp.path();
    populate(d, BETA);
    proof(d, "", MAC);
    proof(d, "-app", MAC);
    let path = App {
        short: BETA,
        nsh: BETA,
        ..Default::default()
    }
    .write(d);
    let mut cmd = manifest(d, BETA);
    cmd.args([
        "--require-app-targets",
        MAC,
        "--require-apple-notarized",
        "--verify-archives",
    ]);
    run(&mut cmd);
    let doc = read(d.join("latest.json"));
    let entry = &doc["apps"][MAC];
    let name = path.file_name().unwrap().to_str().unwrap();
    assert_eq!(entry["asset"], name);
    assert_eq!(
        entry["url"],
        format!("https://github.com/thinksmart-systems/alan/releases/download/beta/{name}")
    );
    assert_eq!(entry["size"], path.metadata().unwrap().len());
    assert_eq!(entry["sha256"], hash(&path));
    assert_eq!(entry["signed"], true);
    assert_eq!(entry["notarized"], true);
    assert!(doc["apps"].get(INTEL).is_none());
    assert!(
        fs::read_to_string(d.join("checksums.txt"))
            .unwrap()
            .contains(&format!("{}  {name}\n", hash(&path)))
    );
    fs::remove_file(d.join(format!("notary-app-{MAC}.json"))).unwrap();
    fs::remove_file(d.join(format!("signing-proof-app-{MAC}.txt"))).unwrap();
    fails(&mut cmd, "must be signed and notarized");
    fs::remove_file(path).unwrap();
    fails(&mut cmd, "Missing required app bundle");
}

#[test]
fn app_accepts_appledouble_and_rejects_unsafe_paths_missing_files_and_version_drift() {
    let tmp = tempdir().unwrap();
    let d = tmp.path();
    package(d, "alan", BETA, MAC);
    let mut cmd = manifest(d, BETA);
    cmd.args(["--verify-archives", "--targets", MAC]);
    App {
        binary_plist: true,
        extra: &[
            "__MACOSX/",
            "__MACOSX/._Alan.app",
            "__MACOSX/Alan.app/Contents/._Info.plist",
        ],
        symlink: Some(("Alan.app/Contents/MacOS/link", "../Resources/bin/alan")),
        ..Default::default()
    }
    .write(d);
    run(&mut cmd);
    assert!(read(d.join("latest.json"))["apps"][MAC].is_object());
    for (app, msg) in [
        (
            App {
                extra: &["../escape"],
                ..Default::default()
            },
            "Unsafe archive entry",
        ),
        (
            App {
                extra: &["__MACOSX/Other.app/._foo"],
                ..Default::default()
            },
            "outside Alan.app",
        ),
        (
            App {
                symlink: Some(("Alan.app/Contents/MacOS/link", "../../../etc/passwd")),
                ..Default::default()
            },
            "escapes Alan.app",
        ),
        (
            App {
                symlink: Some(("__MACOSX/Alan.app/._link", "Alan.app/Contents/Info.plist")),
                ..Default::default()
            },
            "symlink inside __MACOSX",
        ),
        (
            App {
                omit: GUI,
                ..Default::default()
            },
            "missing required entry",
        ),
        (
            App {
                omit: ICON,
                ..Default::default()
            },
            "AppIcon.icns",
        ),
        (
            App {
                bundle: "other.app",
                ..Default::default()
            },
            "CFBundleIdentifier",
        ),
        (
            App {
                short: "9.9.9",
                ..Default::default()
            },
            "CFBundleShortVersionString",
        ),
    ] {
        app.write(d);
        fails(&mut cmd, msg);
    }
}
