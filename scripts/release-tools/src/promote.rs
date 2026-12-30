//! The stable payload is derived solely from checked beta assets. The only
//! changed file inside the CLI and Host archives is release metadata.
use super::*;
use serde_json::json;
use std::collections::BTreeMap;
use std::process::{Command, Output};

#[derive(clap::Args)]
pub(super) struct Options {
    #[arg(long)]
    beta_dir: PathBuf,
    #[arg(long)]
    output_dir: PathBuf,
    #[arg(long, default_value = ".")]
    repo_root: PathBuf,
    #[arg(long)]
    version: Option<String>,
    #[arg(long)]
    source_beta_version: Option<String>,
    #[arg(long, default_value = "origin/main")]
    main_ref: String,
    #[arg(long)]
    check_remote_tags: bool,
    #[arg(long)]
    beta_release_json: Option<PathBuf>,
    #[arg(long)]
    require_release_digest: bool,
    #[arg(long,default_value=REPO)]
    repo: String,
    #[arg(long)]
    targets: Option<String>,
    #[arg(long)]
    host_targets: Option<String>,
    #[arg(long)]
    app_targets: Option<String>,
    #[arg(long)]
    published_at: Option<String>,
    #[arg(long)]
    summary_out: Option<PathBuf>,
}

fn git(repo: &Path, args: &[&str]) -> Result<Output> {
    let mut cmd = Command::new("git");
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_PREFIX",
    ] {
        cmd.env_remove(key);
    }
    Ok(cmd.current_dir(repo).args(args).output()?)
}

fn git_stdout(repo: &Path, args: &[&str]) -> Result<String> {
    let out = git(repo, args)?;
    ensure!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8(out.stdout)?)
}

pub(super) fn assets(doc: &Value) -> Result<BTreeMap<&str, &Value>> {
    let mut map = BTreeMap::new();
    for item in doc["assets"]
        .as_array()
        .context("Missing release API assets list")?
    {
        let name = item["name"]
            .as_str()
            .context("Invalid release asset name")?;
        ensure!(
            map.insert(name, item).is_none(),
            "Duplicate release asset: {name}"
        );
    }
    Ok(map)
}

struct Beta<'a> {
    root: &'a Path,
    api: Option<BTreeMap<&'a str, &'a Value>>,
    require_digest: bool,
}

impl Beta<'_> {
    fn verified(&self, name: &str) -> Result<(PathBuf, String)> {
        let path = self.root.join(name);
        let sha = file_sha(&path)?;
        if let Some(assets) = &self.api {
            let remote = assets
                .get(name)
                .with_context(|| format!("Missing beta release asset {name}"))?;
            ensure!(
                remote["state"].is_null() || remote["state"] == "uploaded",
                "Invalid upload state for {name}"
            );
            if remote["digest"].is_null() || remote["digest"] == "" {
                ensure!(!self.require_digest, "Missing API digest for {name}");
            } else {
                let digest = remote["digest"]
                    .as_str()
                    .context("Invalid release digest")?
                    .trim();
                ensure!(
                    digest.eq_ignore_ascii_case(&format!("sha256:{sha}")),
                    "GitHub Release API digest mismatch for {name}"
                );
            }
        }
        Ok((path, sha))
    }

    fn checksums(&self) -> Result<BTreeMap<String, String>> {
        let (path, _) = self.verified("checksums.txt")?;
        let mut entries = BTreeMap::new();
        for line in fs::read_to_string(path)?
            .lines()
            .filter(|line| !line.trim().is_empty())
        {
            let (hash, name) = checksum(line)?;
            let name = name.context("Missing checksum asset name")?;
            ensure!(
                !name.is_empty() && entries.insert(name.to_owned(), hash).is_none(),
                "Missing or duplicate checksum filename {name}"
            );
        }
        ensure!(!entries.is_empty(), "Empty checksums file");
        Ok(entries)
    }

    fn archive(
        &self,
        name: &str,
        entry: &Value,
        sums: &BTreeMap<String, String>,
        apple: bool,
    ) -> Result<(PathBuf, String)> {
        ensure!(
            entry["asset"] == name,
            "Beta latest.json missing or wrong asset {name}"
        );
        if apple {
            ensure!(
                entry["signed"] == true && entry["notarized"] == true,
                "Missing signed+notarized status: {name}"
            );
        }
        let (path, sha) = self.verified(name)?;
        let size = regular(&path)?.len();
        ensure!(
            size > 0 && entry["size"].as_u64() == Some(size),
            "Size mismatch for {name}"
        );
        ensure!(
            entry["sha256"]
                .as_str()
                .is_some_and(|h| h.eq_ignore_ascii_case(&sha)),
            "SHA-256 mismatch in latest.json for {name}"
        );
        ensure!(
            sums.get(name) == Some(&sha),
            "SHA-256 mismatch in checksums.txt for {name}"
        );
        sidecar(&self.root.join(format!("{name}.sha256")), name, &sha)?;
        Ok((path, sha))
    }

    fn proofs(
        &self,
        target: &str,
        suffix: &str,
        output: &Path,
        stable: &str,
        binary_sha: Option<&str>,
    ) -> Result<()> {
        let proof = format!("signing-proof{suffix}-{target}.txt");
        let receipt = format!("notary{suffix}-{target}.json");
        let (p, proof_sha) = self.verified(&proof)?;
        let (n, receipt_sha) = self.verified(&receipt)?;
        let data = notary(&n)?;
        let id = data["id"].as_str().context("Missing notary id")?.trim();
        ensure!(!id.is_empty(), "Empty notary id");
        let text = fs::read_to_string(&p)?;
        ensure!(
            !text.contains("Signature=adhoc"),
            "Ad-hoc signature in {proof}"
        );
        let mut kv = BTreeMap::new();
        for line in text.lines().map(str::trim).filter(|l| !l.ends_with(':')) {
            if let Some((key, value)) = line.split_once('=') {
                kv.entry(key.trim()).or_insert(value.trim());
            }
        }
        for (key, value) in [
            ("signed", "true"),
            ("notarized", "true"),
            ("notary_status", "Accepted"),
        ] {
            ensure!(
                kv.get(key) == Some(&value),
                "{proof} does not record {key}={value}"
            );
        }
        ensure!(
            kv.get("notary_id").is_none_or(|v| v.is_empty() || *v == id),
            "Mismatched notary_id in {proof}"
        );
        for evidence in [
            "Authority=Developer ID Application:",
            "satisfies its Designated Requirement",
        ] {
            ensure!(text.contains(evidence), "{proof} lacks {evidence}");
        }
        if let Some(hash) = binary_sha {
            ensure!(
                kv.get("sha256")
                    .is_some_and(|v| v.eq_ignore_ascii_case(hash)),
                "Mismatched binary sha256 in {proof}"
            );
        } else {
            ensure!(
                kv.get("app") == Some(&"Alan.app") && kv.get("bundle_id") == Some(&BUNDLE_ID),
                "Incorrect app or bundle_id in {proof}"
            );
            ensure!(
                kv.get("target")
                    .is_none_or(|v| v.is_empty() || *v == target),
                "Wrong target in {proof}"
            );
            ensure!(
                kv.get("version")
                    .is_none_or(|v| v.is_empty() || *v == stable),
                "App proof version is not channel-neutral"
            );
            for evidence in [
                "source=Notarized Developer ID",
                "The validate action worked!",
            ] {
                ensure!(text.contains(evidence), "{proof} lacks {evidence}");
            }
        }
        copy_verified(&p, &output.join(&proof), &proof_sha)?;
        copy_verified(&n, &output.join(&receipt), &receipt_sha)
    }
}

fn copy_verified(src: &Path, dst: &Path, sha: &str) -> Result<()> {
    atomic(dst, |f| {
        std::io::copy(&mut File::open(src)?, f)?;
        Ok(())
    })?;
    ensure!(
        file_sha(dst)? == sha,
        "Copy integrity check failed: {}",
        dst.display()
    );
    Ok(())
}

fn check_version(
    options: &Options,
    doc: &Value,
    api: Option<&Value>,
) -> Result<(String, String, String, String)> {
    ensure!(
        doc["schema_version"] == 1 && doc["product"] == "alan" && doc["channel"] == "beta",
        "Expected Alan beta manifest v1"
    );
    let beta = doc["version"].as_str().context("Missing beta version")?;
    let pre = semver::Version::parse(beta).context("Invalid beta version")?;
    ensure!(
        !pre.pre.is_empty() && pre.build.is_empty(),
        "Expected prerelease version"
    );
    if let Some(expected) = &options.source_beta_version {
        ensure!(
            expected.trim().is_empty() || expected.trim() == beta,
            "Beta version differs from --source-beta-version"
        );
    }
    ensure!(
        doc["tag"] == "beta" || doc["tag"] == format!("v{beta}"),
        "Unexpected beta tag"
    );
    let sha = doc["target_sha"]
        .as_str()
        .context("Missing target_sha")?
        .trim()
        .to_lowercase();
    ensure!(hex(&sha, 40), "Invalid target_sha");
    let commit = if doc["commit"].is_null() {
        sha[..7].to_owned()
    } else {
        doc["commit"]
            .as_str()
            .context("Invalid commit")?
            .trim()
            .to_lowercase()
    };
    ensure!(
        commit.len() >= 7 && sha.starts_with(&commit),
        "Invalid commit for target_sha"
    );
    if let Some(api) = api {
        for key in ["target_commitish", "targetCommitish"] {
            if let Some(s) = api[key].as_str().map(str::trim).filter(|v| hex(v, 40)) {
                ensure!(
                    s.eq_ignore_ascii_case(&sha),
                    "Beta API {key} mismatch with target_sha"
                );
            }
        }
    }
    let repo = &options.repo_root;
    git_stdout(repo, &["cat-file", "-e", &format!("{sha}^{{commit}}")])?;
    ensure!(
        git(
            repo,
            &["merge-base", "--is-ancestor", &sha, &options.main_ref]
        )?
        .status
        .success(),
        "Beta commit {sha} is not an ancestor of {}",
        options.main_ref
    );
    let cargo_version =
        workspace_version(&git_stdout(repo, &["show", &format!("{sha}:Cargo.toml")])?)?;
    let beta_base = beta
        .split('-')
        .next()
        .context("Missing beta base version")?;
    let cargo_semver = semver::Version::parse(&cargo_version)?;
    let beta_semver = semver::Version::parse(beta_base)?;
    ensure!(
        beta_semver.pre.is_empty() && beta_semver.build.is_empty(),
        "Expected strict X.Y.Z beta base version"
    );
    let version = if beta_base == cargo_version {
        cargo_version.clone()
    } else {
        ensure!(
            beta_semver.major == cargo_semver.major
                && beta_semver.minor == cargo_semver.minor
                && beta_semver.patch > cargo_semver.patch,
            "Beta base differs from Cargo.toml workspace.package.version"
        );
        for prior_patch in cargo_semver.patch..beta_semver.patch {
            let prior_tag = format!(
                "refs/tags/v{}.{}.{}",
                cargo_semver.major, cargo_semver.minor, prior_patch
            );
            let prior_local = git(repo, &["rev-parse", "-q", "--verify", &prior_tag])?;
            ensure!(
                matches!(prior_local.status.code(), Some(0 | 1)),
                "Failed to check local tag {prior_tag}"
            );
            let exists_remote = !prior_local.status.success()
                && options.check_remote_tags
                && !git_stdout(repo, &["ls-remote", "--tags", "origin", &prior_tag])?
                    .trim()
                    .is_empty();
            ensure!(
                prior_local.status.success() || exists_remote,
                "Beta base {beta_base} skips missing tag {prior_tag} (Cargo.toml workspace.package.version is {cargo_version})"
            );
        }
        beta_base.to_owned()
    };
    if let Some(expected) = &options.version {
        let expected = expected.trim();
        if !expected.is_empty() {
            ensure!(
                expected == version,
                "Requested version {expected} differs from resolved version {version} (Cargo.toml workspace.package.version is {cargo_version})"
            );
        }
    }
    let tag = format!("refs/tags/v{version}");
    let lookup = git(repo, &["rev-parse", "-q", "--verify", &tag])?;
    ensure!(!lookup.status.success(), "{tag} already exists locally");
    ensure!(
        lookup.status.code() == Some(1),
        "Failed to check local tags"
    );
    if options.check_remote_tags {
        ensure!(
            git_stdout(repo, &["ls-remote", "--tags", "origin", &tag])?
                .trim()
                .is_empty(),
            "{tag} already exists on origin"
        );
    }
    Ok((beta.to_owned(), version, sha, commit))
}

pub(super) fn run(args: Options) -> Result<()> {
    let targets = csv(args.targets.as_deref(), &TARGETS)?;
    ensure!(!targets.is_empty(), "At least one CLI target is required");
    let hosts = match args.host_targets.as_deref() {
        Some(values) => csv(Some(values), &[])?,
        None => targets.clone(),
    };
    let apps = csv(args.app_targets.as_deref(), &[TARGETS[0]])?;
    ensure!(
        hosts.iter().chain(&apps).all(|t| targets.contains(t)),
        "Bundle targets must also have a CLI target"
    );

    let api = args.beta_release_json.as_deref().map(load).transpose()?;
    ensure!(
        !args.require_release_digest || api.is_some(),
        "--require-release-digest requires --beta-release-json"
    );
    let source = Beta {
        root: &args.beta_dir,
        api: api.as_ref().map(assets).transpose()?,
        require_digest: args.require_release_digest,
    };
    let doc = load(&source.verified("latest.json")?.0)?;
    let sums = source.checksums()?;
    let (beta, version, sha, commit) = check_version(&args, &doc, api.as_ref())?;
    let promo = archive::Promotion {
        beta: &beta,
        stable: &version,
        commit: &commit,
        target_sha: &sha,
    };
    let tag = format!("v{version}");
    let mut summary = json!({
        "schema_version":1,"product":"alan","channel":"stable","version":version,"tag":tag,
        "promoted_from":beta,"target_sha":sha,"commit":commit,"targets":{},"host_bundles":{},"apps":{}
    });
    let out = &args.output_dir;
    fs::create_dir_all(out)?;
    for (section, prefix, suffix, required) in [
        ("targets", "alan", "", &targets),
        ("host_bundles", "alan-host", "-host", &hosts),
        ("apps", "Alan", "-app", &apps),
    ] {
        let app = section == "apps";
        let extension = if app { "zip" } else { "tar.gz" };
        for target in required {
            let apple = app || target.ends_with("-apple-darwin");
            let original = format!("{prefix}-{beta}-{target}.{extension}");
            let name = format!("{prefix}-{version}-{target}.{extension}");
            let (src, source_sha) =
                source.archive(&original, &doc[section][target], &sums, apple)?;
            let dst = out.join(&name);
            let mut row = json!({"archive":name,"source_archive":original});
            if app {
                source.proofs(target, suffix, out, &version, None)?;
                let (gui, cli) = archive::verify_app(&src, &version, "stable", true)?;
                copy_verified(&src, &dst, &source_sha)?;
                row["gui_binary_sha256"] = json!(gui);
                row["bundled_cli_sha256"] = json!(cli);
            } else {
                let binary = promo.repack(
                    &src,
                    &dst,
                    target,
                    if suffix.is_empty() {
                        "alan-cli"
                    } else {
                        "alan-host"
                    },
                )?;
                if apple {
                    source.proofs(target, suffix, out, &version, Some(&binary))?;
                }
                row["binary_sha256"] = json!(binary);
            }
            let hash = file_sha(&dst)?;
            atomic(&out.join(format!("{name}.sha256")), |f| {
                writeln!(f, "{hash}  {name}")?;
                Ok(())
            })?;
            row["archive_sha256"] = json!(hash);
            row["archive_size"] = json!(regular(&dst)?.len());
            summary[section][target] = row;
        }
    }
    manifest::generate(manifest::Options {
        assets_dir: out.clone(),
        version: version.clone(),
        tag: Some(tag.clone()),
        channel: "stable".to_owned(),
        commit: Some(commit),
        target_sha: Some(sha.clone()),
        promoted_from: Some(beta.clone()),
        repo: args.repo,
        targets: Some(targets.join(",")),
        require_app_targets: Some(apps.join(",")),
        require_host_targets: Some(hosts.join(",")),
        require_apple_notarized: true,
        verify_archives: true,
        published_at: args.published_at,
        ..Default::default()
    })?;
    let generated = load(&out.join("latest.json"))?;
    regular(&out.join("checksums.txt"))?;
    for key in ["channel", "version", "tag", "target_sha", "promoted_from"] {
        ensure!(
            generated[key] == summary[key],
            "Generated stable latest.json mismatch: {key}"
        );
    }
    if let Some(path) = args.summary_out {
        write_json(&path, &summary)?;
    }
    println!("Promoted {beta} -> {tag}");
    Ok(())
}
