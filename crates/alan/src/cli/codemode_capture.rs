//! Offline manifest inspection and sanitized `Example` capture helpers for `alan codemode`.

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::future::Future;
use std::io::Read as _;
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;

use alan_agent_engine::RolloutItem;
use alan_os_host::LocalAttachment;
use alan_shell::Shell;
use alan_tools::codemode::{
    CaptureExampleRequest, CodemodeErrorCode, CodemodeEvaluationManifest, CodemodeExample,
    CodemodeLimits, ExampleExpectation, ExampleInputReader, ExampleOrigin, ExampleReadResult,
    capture_example, capture_example_from_namespace,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::codemode::{CaptureArgs, CliError, InspectArgs};
use super::workflow::{atomic_write_file, ensure_real_dir, reject_if_symlink};

/// One discovered `codemode` Action carrying an evaluation manifest.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ActionManifestRecord {
    pub(crate) action_id: String,
    pub(crate) agent_path: String,
    pub(crate) action_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) timestamp: Option<String>,
    pub(crate) manifest: CodemodeEvaluationManifest,
}

/// Compact summary row emitted when enumerating `codemode` Actions.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ActionManifestSummary {
    pub(crate) action_id: String,
    pub(crate) agent_path: String,
    pub(crate) action_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) status: Option<String>,
    pub(crate) mode: String,
    pub(crate) script_sha256: String,
    pub(crate) success: bool,
    pub(crate) tainted: bool,
    pub(crate) observed_input_count: usize,
    pub(crate) proposal_count: usize,
}

impl ActionManifestRecord {
    pub(crate) fn summary(&self) -> ActionManifestSummary {
        ActionManifestSummary {
            action_id: self.action_id.clone(),
            agent_path: self.agent_path.clone(),
            action_ref: self.action_ref.clone(),
            status: self.status.clone(),
            mode: serde_json::to_value(self.manifest.mode)
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_else(|| "async_ap".to_string()),
            script_sha256: self.manifest.script_sha256.clone(),
            success: self.manifest.success,
            tainted: self.manifest.tainted,
            observed_input_count: self.manifest.observed_inputs.len(),
            proposal_count: self.manifest.proposal_digests.len(),
        }
    }
}

/// Result of `alan codemode inspect`.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum InspectOutput {
    Manifest { record: Box<ActionManifestRecord> },
    List { actions: Vec<ActionManifestSummary> },
}

/// Result of `alan codemode capture`.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct CaptureOutput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) output_path: Option<String>,
    pub(crate) input_count: usize,
    pub(crate) gap_count: usize,
    pub(crate) redaction_count: usize,
    pub(crate) supplied_by: String,
    pub(crate) example: CodemodeExample,
}

pub(crate) async fn execute_inspect(args: &InspectArgs) -> Result<InspectOutput, CliError> {
    if let Some(file) = &args.file {
        let manifest = load_manifest_from_file(file)?;
        return Ok(InspectOutput::Manifest {
            record: Box::new(ActionManifestRecord {
                action_id: file
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("file")
                    .to_string(),
                agent_path: String::new(),
                action_ref: file_action_ref(file),
                status: Some(if manifest.success {
                    "completed".to_string()
                } else {
                    "failed".to_string()
                }),
                timestamp: None,
                manifest,
            }),
        });
    }

    if let Some(rollout_path) = &args.rollout {
        let records = load_rollout_codemode_manifests(rollout_path)?;
        return match &args.action {
            Some(action_ref) => {
                let record = select_action_record(records, action_ref)?;
                Ok(InspectOutput::Manifest {
                    record: Box::new(record),
                })
            }
            None => Ok(InspectOutput::List {
                actions: records.iter().map(ActionManifestRecord::summary).collect(),
            }),
        };
    }

    let paths = super::attach::resolve_runtime_paths(args.runtime_dir.as_deref()).map_err(|e| {
        CliError::new(
            "CODEMODE_SOURCE_REQUIRED",
            format!("no live Alan instance selected: {e}"),
            Some(
                "Pass `--rollout <PATH>`, `--file <PATH>`, or `--runtime-dir <DIR>` (or set ALAN_INSTANCE_RUNTIME_DIR).",
            ),
        )
    })?;
    let attached = LocalAttachment::new(paths)
        .connect()
        .await
        .map_err(|e| CliError::io(format!("connect to live Alan instance: {e}")))?;
    let shell = Shell::new(attached.root);
    let target = normalize_target(&args.target);

    match &args.action {
        Some(action_ref) => {
            let record = load_live_action_manifest(&shell, &target, action_ref).await?;
            Ok(InspectOutput::Manifest {
                record: Box::new(record),
            })
        }
        None => {
            let records = list_live_codemode_manifests(&shell, &target).await?;
            Ok(InspectOutput::List {
                actions: records.iter().map(ActionManifestRecord::summary).collect(),
            })
        }
    }
}

pub(crate) async fn execute_capture(args: &CaptureArgs) -> Result<CaptureOutput, CliError> {
    let expectation = build_expectation(args)?;
    let (manifest_record, live_transport) = resolve_capture_origin(args).await?;

    let cwd = args
        .cwd
        .clone()
        .or_else(|| manifest_record.as_ref().map(|r| r.manifest.cwd.clone()))
        .unwrap_or_else(|| "/mnt/project".to_string());

    let mut candidate_paths: Vec<String> = Vec::new();
    if let Some(record) = &manifest_record {
        for input in &record.manifest.observed_inputs {
            if input.kind != "directory" {
                candidate_paths.push(input.path.clone());
            }
        }
    }
    for explicit in &args.paths {
        candidate_paths.push(explicit.clone());
    }

    let local_reader = if live_transport.is_none() {
        let reader = LocalMountInputReader::parse(&args.mounts, &args.inputs)?;
        for path in reader.direct_input_paths() {
            if !candidate_paths.iter().any(|existing| existing == path) {
                candidate_paths.push(path.clone());
            }
        }
        Some(reader)
    } else {
        None
    };

    if candidate_paths.is_empty() && args.mounts.is_empty() && args.inputs.is_empty() {
        return Err(CliError::invalid_args(
            "no candidate input paths to capture",
            Some(
                "Pass `--action <ID>` with `--runtime-dir`/`--rollout`, `--manifest <PATH>`, `--path <AP_PATH>`, or `--input <AP_PATH=HOST_FILE>`.",
            ),
        ));
    }

    let origin = manifest_record.map(|record| ExampleOrigin {
        action_ref: Some(record.action_ref),
        script_sha256: Some(record.manifest.script_sha256),
        tainted: record.manifest.tainted,
    });

    let request = CaptureExampleRequest {
        name: args.name.clone(),
        cwd: &cwd,
        candidate_paths: &candidate_paths,
        origin,
        expectation,
        limits: CodemodeLimits::default(),
    };

    let example = if let Some(transport) = live_transport {
        capture_example_from_namespace(transport, request, None)
            .await
            .map_err(|e| CliError::invalid_args(e.to_string(), None))?
    } else if let Some(reader) = local_reader {
        let projector = reader.host_path_projector();
        capture_example(&reader, request, Some(&projector))
            .await
            .map_err(|e| CliError::invalid_args(e.to_string(), None))?
    } else {
        return Err(CliError::invalid_args(
            "capture requires either a live Alan instance or local `--mount`/`--input` sources",
            None,
        ));
    };

    let output_path = if let Some(dest) = &args.output {
        if let Some(parent) = dest.parent()
            && !parent.as_os_str().is_empty()
        {
            ensure_real_dir(parent)
                .map_err(|e| CliError::io(format!("create output directory: {e}")))?;
        }
        reject_if_symlink(dest).map_err(|e| {
            CliError::io(format!("refuse symlink output `{}`: {e}", dest.display()))
        })?;
        let bytes = serde_json::to_vec_pretty(&example)
            .map_err(|e| CliError::io(format!("serialize example fixture: {e}")))?;
        atomic_write_file(dest, &bytes)
            .map_err(|e| CliError::io(format!("write example `{}`: {e}", dest.display())))?;
        Some(dest.display().to_string())
    } else {
        None
    };

    Ok(CaptureOutput {
        output_path,
        input_count: example.inputs.len(),
        gap_count: example.gaps.len(),
        redaction_count: example.redactions.len(),
        supplied_by: example.expectation.supplied_by.clone(),
        example,
    })
}

async fn resolve_capture_origin(
    args: &CaptureArgs,
) -> Result<
    (
        Option<ActionManifestRecord>,
        Option<alan_ap::InProcessTransport>,
    ),
    CliError,
> {
    if let Some(manifest_file) = &args.manifest {
        let manifest = load_manifest_from_file(manifest_file)?;
        return Ok((
            Some(ActionManifestRecord {
                action_id: manifest_file
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("manifest")
                    .to_string(),
                agent_path: String::new(),
                action_ref: file_action_ref(manifest_file),
                status: None,
                timestamp: None,
                manifest,
            }),
            None,
        ));
    }

    if let Some(rollout_path) = &args.rollout {
        let action_ref = args.action.as_deref().ok_or_else(|| {
            CliError::invalid_args(
                "`--rollout` capture requires `--action <ACTION_ID>`",
                Some("Run `alan codemode inspect --rollout <PATH> --json` to list available action IDs."),
            )
        })?;
        let records = load_rollout_codemode_manifests(rollout_path)?;
        let record = select_action_record(records, action_ref)?;
        return Ok((Some(record), None));
    }

    let wants_live = args.runtime_dir.is_some()
        || (args.action.is_some() && args.mounts.is_empty() && args.inputs.is_empty());
    if wants_live {
        let paths = super::attach::resolve_runtime_paths(args.runtime_dir.as_deref())
            .map_err(|e| CliError::io(format!("resolve live Alan instance: {e}")))?;
        let attached = LocalAttachment::new(paths)
            .connect()
            .await
            .map_err(|e| CliError::io(format!("connect to live Alan instance: {e}")))?;
        let transport = attached.root.clone();
        let record = if let Some(action_ref) = &args.action {
            let shell = Shell::new(attached.root);
            let target = normalize_target(&args.target);
            Some(load_live_action_manifest(&shell, &target, action_ref).await?)
        } else {
            None
        };
        return Ok((record, Some(transport)));
    }

    Ok((None, None))
}

fn build_expectation(args: &CaptureArgs) -> Result<ExampleExpectation, CliError> {
    if let Some(raw_expectation) = &args.expectation {
        let mut parsed: ExampleExpectation =
            serde_json::from_value(parse_json_or_at_file(raw_expectation, "--expectation")?)
                .map_err(|e| {
                    CliError::invalid_args(
                        format!("invalid `--expectation` JSON: {e}"),
                        Some(
                            "Provide `{ supplied_by, expect_success, value?, proposals?, error_code?, notes? }`.",
                        ),
                    )
                })?;
        if let Some(supplied) = &args.supplied_by {
            parsed.supplied_by = supplied.clone();
        }
        if let Some(notes) = &args.notes {
            parsed.notes = Some(notes.clone());
        }
        parsed.validate().map_err(|e| {
            CliError::invalid_args(
                e.to_string(),
                Some("Provide non-empty `--supplied-by <ATTRIBUTION>` and an explicit expected value, proposals, or error_code."),
            )
        })?;
        return Ok(parsed);
    }

    let supplied_by = args
        .supplied_by
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            CliError::invalid_args(
                "`--supplied-by <ATTRIBUTION>` is required when capturing an offline Example",
                Some(
                    "Per ADR-0077, a recorded output alone cannot silently define correctness. Pass `--supplied-by <WHO>` together with `--expect-value`, `--expect-proposals`, or `--expect-error-code`.",
                ),
            )
        })?
        .to_string();

    let value = args
        .expect_value
        .as_deref()
        .map(|raw| parse_json_or_at_file(raw, "--expect-value"))
        .transpose()?;
    let proposals = match &args.expect_proposals {
        Some(raw) => {
            let parsed = parse_json_or_at_file(raw, "--expect-proposals")?;
            let list = parsed.as_array().cloned().ok_or_else(|| {
                CliError::invalid_args(
                    "`--expect-proposals` must be a JSON array",
                    Some(
                        "Pass a JSON array of expected proposals, e.g. `[]` or `@proposals.json`.",
                    ),
                )
            })?;
            Some(list)
        }
        None => None,
    };

    let (expect_success, error_code) = match &args.expect_error_code {
        Some(code) => {
            let trimmed = code.trim();
            if CodemodeErrorCode::from_code_str(trimmed).is_none() {
                return Err(CliError::invalid_args(
                    format!("unknown `--expect-error-code`: `{trimmed}`"),
                    Some("Use a valid CODEMODE_* error code such as `CODEMODE_TYPE_ERROR`."),
                ));
            }
            (false, Some(trimmed.to_string()))
        }
        None => (true, None),
    };

    let expectation = ExampleExpectation {
        supplied_by,
        expect_success,
        value,
        proposals,
        error_code,
        notes: args.notes.clone(),
    };
    expectation.validate().map_err(|e| {
        CliError::invalid_args(
            e.to_string(),
            Some(
                "Supply `--expect-value <JSON|@FILE>`, `--expect-proposals <JSON|@FILE>`, or `--expect-error-code <CODE>`.",
            ),
        )
    })?;
    Ok(expectation)
}

pub(crate) fn parse_json_or_at_file(raw: &str, flag: &str) -> Result<Value, CliError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CliError::invalid_args(
            format!("`{flag}` must not be empty"),
            None,
        ));
    }
    let text = if let Some(path_str) = trimmed.strip_prefix('@') {
        let path = Path::new(path_str.trim());
        std::fs::read_to_string(path)
            .map_err(|e| CliError::io(format!("read `{flag}` file `{}`: {e}", path.display())))?
    } else {
        trimmed.to_string()
    };
    serde_json::from_str(&text)
        .map_err(|e| CliError::invalid_args(format!("parse `{flag}` JSON: {e}"), None))
}

pub(crate) fn load_manifest_from_file(path: &Path) -> Result<CodemodeEvaluationManifest, CliError> {
    let raw = std::fs::read_to_string(path)
        .map_err(|e| CliError::io(format!("read `{}`: {e}", path.display())))?;
    let val: Value = serde_json::from_str(&raw).map_err(|e| {
        CliError::invalid_args(format!("parse `{}` JSON: {e}", path.display()), None)
    })?;
    extract_manifest_from_json(&val).ok_or_else(|| {
        CliError::new(
            "CODEMODE_MANIFEST_NOT_FOUND",
            format!("`{}` does not contain a valid codemode `evaluation_manifest`", path.display()),
            Some("Pass an Action `result` JSON file or a standalone `CodemodeEvaluationManifest` JSON file."),
        )
    })
}

fn extract_manifest_from_json(value: &Value) -> Option<CodemodeEvaluationManifest> {
    if let Some(inner) = value.get("evaluation_manifest")
        && let Ok(manifest) = serde_json::from_value::<CodemodeEvaluationManifest>(inner.clone())
    {
        return Some(manifest);
    }
    serde_json::from_value::<CodemodeEvaluationManifest>(value.clone()).ok()
}

pub(crate) fn load_rollout_codemode_manifests(
    path: &Path,
) -> Result<Vec<ActionManifestRecord>, CliError> {
    let raw = std::fs::read_to_string(path)
        .map_err(|e| CliError::io(format!("read rollout `{}`: {e}", path.display())))?;
    let mut records = Vec::new();
    for line in raw.lines().filter(|line| !line.trim().is_empty()) {
        let Ok(RolloutItem::Event(event)) = serde_json::from_str::<RolloutItem>(line) else {
            continue;
        };
        if event.event_type != "agent_action_v1" {
            continue;
        }
        let Some(record) = event.payload.get("record") else {
            continue;
        };
        if record.get("name").and_then(Value::as_str) != Some("codemode") {
            continue;
        }
        let Some(result_str) = record.get("result").and_then(Value::as_str) else {
            continue;
        };
        let Ok(result_json) = serde_json::from_str::<Value>(result_str) else {
            continue;
        };
        let Some(manifest) = extract_manifest_from_json(&result_json) else {
            continue;
        };
        let action_id = event
            .payload
            .get("action_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let agent_path = event
            .payload
            .get("agent_path")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let action_ref = if !agent_path.is_empty() && !action_id.is_empty() {
            format!("{agent_path}/actions/{action_id}")
        } else {
            action_id.clone()
        };
        records.push(ActionManifestRecord {
            action_id,
            agent_path,
            action_ref,
            status: record
                .get("status")
                .and_then(Value::as_str)
                .map(str::to_string),
            timestamp: Some(event.timestamp),
            manifest,
        });
    }
    Ok(records)
}

fn select_action_record(
    records: Vec<ActionManifestRecord>,
    action_ref: &str,
) -> Result<ActionManifestRecord, CliError> {
    let trimmed = action_ref.trim().trim_end_matches("/result");
    records
        .into_iter()
        .rev()
        .find(|r| r.action_id == trimmed || r.action_ref == trimmed)
        .ok_or_else(|| {
            CliError::new(
                "CODEMODE_ACTION_NOT_FOUND",
                format!("no codemode Action `{action_ref}` with an evaluation_manifest was found"),
                Some("Omit `--action` to enumerate all codemode Actions in this rollout."),
            )
        })
}

fn normalize_target(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        "/agent/root".to_string()
    } else {
        trimmed.to_string()
    }
}

async fn load_live_action_manifest(
    shell: &Shell,
    target: &str,
    action_ref: &str,
) -> Result<ActionManifestRecord, CliError> {
    let trimmed = action_ref.trim().trim_end_matches('/');
    let action_path = if let Some(base) = trimmed.strip_suffix("/result") {
        base.to_string()
    } else if trimmed.starts_with('/') {
        trimmed.to_string()
    } else {
        format!("{target}/actions/{trimmed}")
    };
    let result_path = format!("{action_path}/result");
    let bytes = shell.cat(&result_path).await.map_err(|e| {
        CliError::new(
            "CODEMODE_ACTION_NOT_FOUND",
            format!("failed reading `{result_path}`: {e}"),
            Some("Verify the Action path or omit `--action` to list available codemode Actions."),
        )
    })?;
    let parsed: Value = serde_json::from_slice(&bytes)
        .map_err(|e| CliError::invalid_args(format!("parse `{result_path}` JSON: {e}"), None))?;
    let manifest = extract_manifest_from_json(&parsed).ok_or_else(|| {
        CliError::new(
            "CODEMODE_MANIFEST_NOT_FOUND",
            format!("`{result_path}` does not contain a codemode `evaluation_manifest`"),
            None,
        )
    })?;
    let status = shell
        .cat(&format!("{action_path}/status"))
        .await
        .ok()
        .and_then(|b| String::from_utf8(b).ok())
        .map(|s| s.trim().to_string());
    let (agent_path, action_id) = action_path
        .rsplit_once("/actions/")
        .map(|(a, id)| (a.to_string(), id.to_string()))
        .unwrap_or_else(|| (target.to_string(), action_path.clone()));
    Ok(ActionManifestRecord {
        action_id,
        agent_path,
        action_ref: action_path,
        status,
        timestamp: None,
        manifest,
    })
}

async fn list_live_codemode_manifests(
    shell: &Shell,
    target: &str,
) -> Result<Vec<ActionManifestRecord>, CliError> {
    let dir_path = format!("{target}/actions");
    let entries = shell
        .ls(&dir_path)
        .await
        .map_err(|e| CliError::io(format!("list `{dir_path}`: {e}")))?;
    let mut out = Vec::new();
    for name in entries {
        if name == "clone" || name.is_empty() {
            continue;
        }
        let action_path = format!("{dir_path}/{name}");
        let Ok(name_bytes) = shell.cat(&format!("{action_path}/name")).await else {
            continue;
        };
        if String::from_utf8_lossy(&name_bytes).trim() != "codemode" {
            continue;
        }
        if let Ok(record) = load_live_action_manifest(shell, target, &action_path).await {
            out.push(record);
        }
    }
    Ok(out)
}

struct LocalMountInputReader {
    mounts: Vec<(String, PathBuf, PathBuf)>,
    direct_inputs: BTreeMap<String, PathBuf>,
}

impl LocalMountInputReader {
    fn parse(raw_mounts: &[String], raw_inputs: &[String]) -> Result<Self, CliError> {
        let mut mounts = Vec::new();
        for spec in raw_mounts {
            let (ap_prefix, host_dir) = parse_key_path_pair(spec, "--mount")?;
            let canonical_dir = std::fs::canonicalize(&host_dir).map_err(|e| {
                CliError::io(format!(
                    "resolve `--mount` directory `{}`: {e}",
                    host_dir.display()
                ))
            })?;
            if !canonical_dir.is_dir() {
                return Err(CliError::invalid_args(
                    format!(
                        "`--mount` target `{}` is not a directory",
                        host_dir.display()
                    ),
                    None,
                ));
            }
            mounts.push((ap_prefix, canonical_dir, host_dir));
        }
        // Longest namespace prefix first for deterministic most-specific matching.
        mounts.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));

        let mut direct_inputs = BTreeMap::new();
        for spec in raw_inputs {
            let (ap_path, host_file) = parse_key_path_pair(spec, "--input")?;
            direct_inputs.insert(ap_path, host_file);
        }
        Ok(Self {
            mounts,
            direct_inputs,
        })
    }

    fn direct_input_paths(&self) -> impl Iterator<Item = &String> {
        self.direct_inputs.keys()
    }

    fn host_path_projector(&self) -> impl Fn(&str) -> String + Send + Sync + use<> {
        let mut pairs: Vec<(String, String)> = Vec::new();
        for (ap, canonical, raw) in &self.mounts {
            pairs.push((canonical.to_string_lossy().into_owned(), ap.clone()));
            let raw_str = raw.to_string_lossy().into_owned();
            if raw_str != canonical.to_string_lossy() {
                pairs.push((raw_str, ap.clone()));
            }
        }
        for (ap, host) in &self.direct_inputs {
            let resolved = std::fs::canonicalize(host).unwrap_or_else(|_| host.clone());
            pairs.push((resolved.to_string_lossy().into_owned(), ap.clone()));
            pairs.push((host.to_string_lossy().into_owned(), ap.clone()));
        }
        pairs.sort_by_key(|a| std::cmp::Reverse(a.0.len()));
        move |text: &str| {
            let mut out = text.to_string();
            for (host, ap) in &pairs {
                if !host.is_empty() {
                    out = out.replace(host, ap);
                }
            }
            out
        }
    }

    fn resolve_host_file(&self, canonical_path: &str) -> Option<(PathBuf, Option<PathBuf>)> {
        if let Some(host_file) = self.direct_inputs.get(canonical_path) {
            return Some((host_file.clone(), None));
        }
        for (prefix, host_root, _) in &self.mounts {
            let rel = if canonical_path == prefix {
                ""
            } else if let Some(rest) = canonical_path
                .strip_prefix(prefix)
                .and_then(|r| r.strip_prefix('/'))
            {
                rest
            } else {
                continue;
            };
            let candidate = if rel.is_empty() {
                host_root.clone()
            } else {
                host_root.join(rel)
            };
            return Some((candidate, Some(host_root.clone())));
        }
        None
    }
}

impl ExampleInputReader for LocalMountInputReader {
    fn read_input<'a>(
        &'a self,
        canonical_path: &'a str,
        max_file_bytes: usize,
    ) -> Pin<Box<dyn Future<Output = ExampleReadResult> + Send + 'a>> {
        Box::pin(async move {
            let Some((candidate, confined_root)) = self.resolve_host_file(canonical_path) else {
                return ExampleReadResult::Gap {
                    reason: "not_found".to_string(),
                    detail: format!("no source mount or input mapping covers '{canonical_path}'"),
                };
            };

            #[cfg(not(unix))]
            {
                let symlink_meta = match std::fs::symlink_metadata(&candidate) {
                    Ok(meta) => meta,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                        return ExampleReadResult::Gap {
                            reason: "not_found".to_string(),
                            detail: format!("'{canonical_path}' does not exist"),
                        };
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                        return ExampleReadResult::Gap {
                            reason: "no_access".to_string(),
                            detail: format!("permission denied reading '{canonical_path}'"),
                        };
                    }
                    Err(err) => {
                        return ExampleReadResult::Gap {
                            reason: "read_error".to_string(),
                            detail: format!("failed inspecting '{canonical_path}': {err}"),
                        };
                    }
                };
                if symlink_meta.file_type().is_symlink() {
                    return ExampleReadResult::Gap {
                        reason: "no_access".to_string(),
                        detail: format!("refused symlink at '{canonical_path}' during capture"),
                    };
                }
            }

            let mut open_opts = OpenOptions::new();
            open_opts.read(true);
            #[cfg(unix)]
            open_opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
            let file = match open_opts.open(&candidate) {
                Ok(file) => file,
                #[cfg(unix)]
                Err(err) if err.raw_os_error() == Some(libc::ELOOP) => {
                    return ExampleReadResult::Gap {
                        reason: "no_access".to_string(),
                        detail: format!("refused symlink at '{canonical_path}' during capture"),
                    };
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    return ExampleReadResult::Gap {
                        reason: "not_found".to_string(),
                        detail: format!("'{canonical_path}' does not exist"),
                    };
                }
                Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                    return ExampleReadResult::Gap {
                        reason: "no_access".to_string(),
                        detail: format!("permission denied reading '{canonical_path}'"),
                    };
                }
                Err(err) => {
                    return ExampleReadResult::Gap {
                        reason: "read_error".to_string(),
                        detail: format!("failed opening '{canonical_path}': {err}"),
                    };
                }
            };

            let meta = match file.metadata() {
                Ok(meta) => meta,
                Err(err) => {
                    return ExampleReadResult::Gap {
                        reason: "read_error".to_string(),
                        detail: format!("failed inspecting '{canonical_path}': {err}"),
                    };
                }
            };

            if meta.is_dir() {
                return ExampleReadResult::Directory;
            }
            if !meta.is_file() {
                return ExampleReadResult::Gap {
                    reason: "special_file".to_string(),
                    detail: format!("'{canonical_path}' is not a regular file"),
                };
            }
            if let Some(root) = confined_root {
                let Ok(canonical_file) = std::fs::canonicalize(&candidate) else {
                    return ExampleReadResult::Gap {
                        reason: "no_access".to_string(),
                        detail: format!("failed resolving '{canonical_path}' within mount"),
                    };
                };
                if !canonical_file.starts_with(&root) {
                    return ExampleReadResult::Gap {
                        reason: "no_access".to_string(),
                        detail: format!("'{canonical_path}' escapes its mounted directory"),
                    };
                }
                #[cfg(unix)]
                {
                    let same_inode = std::fs::symlink_metadata(&canonical_file)
                        .is_ok_and(|cm| cm.dev() == meta.dev() && cm.ino() == meta.ino());
                    if !same_inode {
                        return ExampleReadResult::Gap {
                            reason: "no_access".to_string(),
                            detail: format!(
                                "'{canonical_path}' changed identity during confined capture"
                            ),
                        };
                    }
                }
            }
            if meta.len() > max_file_bytes as u64 {
                return ExampleReadResult::Gap {
                    reason: "too_large".to_string(),
                    detail: format!(
                        "'{canonical_path}' ({} bytes) exceeded {max_file_bytes} byte limit",
                        meta.len()
                    ),
                };
            }
            let cap = usize::try_from(meta.len())
                .unwrap_or(max_file_bytes)
                .min(max_file_bytes);
            let mut bytes = Vec::with_capacity(cap);
            let read_limit = (max_file_bytes as u64).saturating_add(1);
            match file.take(read_limit).read_to_end(&mut bytes) {
                Ok(_) if bytes.len() > max_file_bytes => ExampleReadResult::Gap {
                    reason: "too_large".to_string(),
                    detail: format!(
                        "'{canonical_path}' exceeded {max_file_bytes} byte capture limit"
                    ),
                },
                Ok(_) => ExampleReadResult::File(bytes),
                Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                    ExampleReadResult::Gap {
                        reason: "no_access".to_string(),
                        detail: format!("permission denied reading '{canonical_path}'"),
                    }
                }
                Err(err) => ExampleReadResult::Gap {
                    reason: "read_error".to_string(),
                    detail: format!("failed reading '{canonical_path}': {err}"),
                },
            }
        })
    }
}

fn file_action_ref(path: &Path) -> String {
    let label = path
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("manifest.json");
    format!("file:{label}")
}

fn parse_key_path_pair(raw: &str, flag: &str) -> Result<(String, PathBuf), CliError> {
    let Some((ap_raw, host_raw)) = raw.split_once('=') else {
        return Err(CliError::invalid_args(
            format!("`{flag}` expects `<AP_PATH>=<HOST_PATH>`, got `{raw}`"),
            None,
        ));
    };
    let ap = normalize_ap_path_arg(ap_raw, flag)?;
    let host_trimmed = host_raw.trim();
    if host_trimmed.is_empty() {
        return Err(CliError::invalid_args(
            format!("`{flag}` host path must not be empty"),
            None,
        ));
    }
    Ok((ap, PathBuf::from(host_trimmed)))
}

fn normalize_ap_path_arg(raw: &str, flag: &str) -> Result<String, CliError> {
    let trimmed = raw.trim();
    if !trimmed.starts_with('/') || trimmed.contains(['\0', '\n', '\r']) {
        return Err(CliError::invalid_args(
            format!("`{flag}` namespace path must be a valid absolute `aP` path: `{trimmed}`"),
            None,
        ));
    }
    let mut parts = Vec::new();
    for component in Path::new(trimmed).components() {
        match component {
            Component::RootDir | Component::CurDir => {}
            Component::Normal(part) => {
                let s = part.to_str().ok_or_else(|| {
                    CliError::invalid_args(format!("`{flag}` path must be UTF-8"), None)
                })?;
                parts.push(s);
            }
            Component::ParentDir | Component::Prefix(_) => {
                return Err(CliError::invalid_args(
                    format!(
                        "`{flag}` namespace path must not contain `..` or host prefix: `{trimmed}`"
                    ),
                    None,
                ));
            }
        }
    }
    if parts.is_empty() {
        return Err(CliError::invalid_args(
            format!("`{flag}` namespace path must not be `/`"),
            None,
        ));
    }
    Ok(format!("/{}", parts.join("/")))
}
