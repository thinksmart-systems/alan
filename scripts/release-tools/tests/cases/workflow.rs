use super::*;

#[test]
fn prepare_rolls_patch_only_after_stable_tag_and_guards_publication() {
    let dir = tempdir().unwrap();
    let d = dir.path();
    let sha = repo(d);
    let output = d.join("output");
    let fresh = |channel: &str| {
        let mut cmd = command(d, "prepare");
        cmd.arg(channel)
            .env("GITHUB_SHA", &sha)
            .env("GITHUB_OUTPUT", &output)
            .env("EVENT_NAME", "workflow_dispatch")
            .env("RUN_NUMBER", "42")
            .env("REF", "refs/heads/main")
            .env("REF_NAME", "main");
        cmd
    };
    let resolve = |cmd: &mut Command| {
        fs::write(&output, "").unwrap();
        run(cmd);
        fs::read_to_string(&output).unwrap()
    };
    let dry = resolve(&mut fresh("stable"));
    assert_eq!(
        dry,
        format!(
            "version={STABLE}\ntag={TAG}\ncommit_sha={}\ntarget_sha={sha}\nshould_publish=false\nshould_sign_macos=false\n",
            &sha[..7]
        )
    );
    let sign = resolve(fresh("stable").env("INPUT_SIGN_MACOS", "true"));
    assert!(sign.contains("should_publish=false\nshould_sign_macos=true"));
    let push = resolve(
        fresh("stable")
            .env("EVENT_NAME", "push")
            .env("REF", format!("refs/tags/{TAG}"))
            .env("REF_NAME", TAG),
    );
    assert!(push.contains("should_publish=true\nshould_sign_macos=true"));
    fails(
        fresh("stable").env("INPUT_TAG", "v9.9.9"),
        "Version/tag mismatch",
    );
    fails(
        fresh("stable").env("EVENT_NAME", "push"),
        "Expected stable tag",
    );
    let beta = resolve(fresh("beta").env("EVENT_NAME", "push"));
    assert!(beta.starts_with("version=0.1.15-beta.") && beta.contains(".42\ntag=beta\n"));
    assert!(beta.contains("should_publish=true\nshould_sign_macos=true"));
    git(d, &["tag", TAG]);
    let next = resolve(&mut fresh("beta"));
    assert!(next.starts_with("version=0.1.16-beta."));
    assert!(next.contains("should_publish=false\nshould_sign_macos=false"));
    let scheduled = resolve(fresh("beta").env("EVENT_NAME", "schedule"));
    assert!(scheduled.starts_with("version=0.1.16-beta."));
    assert!(scheduled.contains("should_publish=true\nshould_sign_macos=true"));
    git(d, &["tag", "v0.1.16"]);
    let rolled_twice = resolve(fresh("beta").env("EVENT_NAME", "schedule"));
    assert!(rolled_twice.starts_with("version=0.1.17-beta."));
    assert!(rolled_twice.contains("should_publish=true\nshould_sign_macos=true"));
    fails(
        fresh("stable").env("EVENT_NAME", "schedule"),
        "Unsupported event for stable: schedule",
    );
    fails(fresh("beta").env("RUN_NUMBER", "0"), "Invalid run number");
}

#[test]
fn prune_retains_current_and_highest_previous_across_all_variants() {
    let tmp = tempdir().unwrap();
    let mut assets = Vec::new();
    for run in [2, 9, 10, 400] {
        for (prefix, ext) in [("Alan", "zip"), ("alan-host", "tar.gz"), ("alan", "tar.gz")] {
            let target = if run < 400 && prefix != "Alan" {
                INTEL
            } else {
                MAC
            };
            let name = format!("{prefix}-{STABLE}-beta.20261226.{run}-{target}.{ext}");
            assets.push(json!({"name":name}));
            assets.push(json!({"name":format!("{name}.sha256")}));
        }
    }
    assets.push(json!({"name":"latest.json"}));
    assets.push(json!({"name":"unknown.zip"}));
    let output = stdin(
        command(tmp.path(), "old-beta-assets").arg(BETA),
        &json!({"assets":assets}),
    );
    assert!(output.status.success());
    let names = String::from_utf8(output.stdout).unwrap();
    assert_eq!(names.lines().count(), 12);
    assert!(
        names
            .lines()
            .all(|name| name.contains(".2-") || name.contains(".9-"))
    );
}

#[test]
fn release_verification_checks_digests_count_and_published_set() {
    let dir = tempdir().unwrap();
    let d = dir.path();
    let mut assets = Vec::new();
    let mut files = Vec::new();
    for i in 0..7 {
        let name = format!("{i}.{}", if i == 6 { "zip" } else { "tar.gz" });
        fs::write(d.join(&name), name.as_bytes()).unwrap();
        assets.push(json!({"name":name,"state":"uploaded","digest":format!("sha256:{}",sha(name.as_bytes()))}));
        files.push(name);
    }
    assets.push(json!({"name":"latest.json"}));
    assets.push(json!({"name":"checksums.txt"}));
    let doc = json!({"assets":assets,"draft":false,"prerelease":false,"tag_name":TAG});
    let verify = |extra: &[&str], files: &[String], data: &Value| {
        stdin(command(d, "verify-payload").args(extra).args(files), data)
            .status
            .success()
    };
    let full = ["--promotion", "--published-tag", TAG];
    assert!(verify(&full, &files, &doc));
    assert!(verify(&[], &files[..1], &doc));
    assert!(!verify(&["--promotion"], &files[..6], &doc));
    let mut rolling = doc.clone();
    let legacy = format!("alan-{BETA}-{INTEL}.tar.gz");
    rolling["assets"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":legacy}));
    assert!(verify(&[], &files, &rolling));
    assert!(!verify(&["--promotion"], &files, &rolling));
    let mut stale = files.clone();
    stale.push(format!("signing-proof-{INTEL}.txt"));
    assert!(!verify(&[], &stale, &rolling));
    for (key, value) in [
        ("tag_name", json!("v9.0.0")),
        ("draft", json!(true)),
        ("prerelease", json!(true)),
    ] {
        let mut wrong = doc.clone();
        wrong[key] = value;
        assert!(!verify(&full, &files, &wrong));
    }
    let mut extra = doc.clone();
    extra["assets"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"other"}));
    assert!(!verify(&full, &files, &extra));
    let mut missing = doc.clone();
    missing["assets"].as_array_mut().unwrap().pop();
    assert!(!verify(&full, &files, &missing));
    fs::write(d.join(&files[0]), b"tampered").unwrap();
    assert!(!verify(&[], &files, &doc));
}
