//! Read-only in-memory `FixtureNamespace` and sanitized offline `CodemodeExample` capture.
//!
//! `FixtureNamespace` wraps `alan_ap::reference::MemFs::try_with_read_only_tree` inside
//! an `InProcessTransport`, giving offline `codemode` replay and diff runs the exact same
//! `NamespaceFs` path-normalization, traversal-rejection, control-char, special-node, and
//! cumulative byte-budget enforcement as live `aP` runs—with zero live mounts, zero network,
//! and zero LLM inference.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;

use alan_agent_engine::tools::alan_ap::reference::MemFs;
use alan_agent_engine::tools::alan_ap::{ErrorCode, FileKind, InProcessTransport};
use alan_agent_engine::{redact_evidence_payload, redact_secret_tokens};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::namespace_fs::{
    NamespaceFs, NamespaceReadBudget, NamespaceReadSliceError, resolve_namespace_path,
};

use super::limits::{CodemodeErrorCode, CodemodeLimits};

/// Current schema version for [`CodemodeExample`].
pub(crate) const CODEMODE_EXAMPLE_SCHEMA_VERSION: u32 = 1;

/// Hard maximum number of files admitted into one offline [`FixtureNamespace`].
pub(crate) const MAX_FIXTURE_FILES: usize = 256;

/// Hard maximum length of `expectation.supplied_by`.
const MAX_SUPPLIED_BY_BYTES: usize = 256;

/// Hard maximum length of `expectation.notes`.
const MAX_NOTES_BYTES: usize = 4_096;

/// Read-only in-memory `aP` namespace backing offline `codemode` replay and diff runs.
#[derive(Clone)]
pub struct FixtureNamespace {
    transport: InProcessTransport,
    file_count: usize,
    total_bytes: usize,
}

impl FixtureNamespace {
    /// Construct a strictly read-only [`FixtureNamespace`] from canonical `aP` paths -> UTF-8 bytes.
    ///
    /// Rejects relative paths, `..` traversal, control characters, colliding file/directory
    /// prefixes, file counts beyond the fixture cap (256), and payloads exceeding
    /// [`CodemodeLimits::DEFAULT_MAX_PER_FILE_BYTES`] / [`CodemodeLimits::DEFAULT_MAX_TOTAL_READ_BYTES`].
    pub fn from_inputs(inputs: &BTreeMap<String, String>) -> Result<Self> {
        ensure!(
            inputs.len() <= MAX_FIXTURE_FILES,
            "fixture input count ({}) exceeds limit ({MAX_FIXTURE_FILES})",
            inputs.len()
        );
        let mut normalized_entries = Vec::with_capacity(inputs.len());
        let mut seen = BTreeSet::new();
        let mut total_bytes = 0usize;
        for (raw_path, content) in inputs {
            let canonical = validate_canonical_fixture_path(raw_path)?;
            ensure!(
                seen.insert(canonical.clone()),
                "duplicate canonical fixture path `{canonical}`"
            );
            let bytes = content.as_bytes();
            ensure!(
                bytes.len() <= CodemodeLimits::DEFAULT_MAX_PER_FILE_BYTES,
                "fixture file `{canonical}` ({} bytes) exceeds {} byte per-file limit",
                bytes.len(),
                CodemodeLimits::DEFAULT_MAX_PER_FILE_BYTES
            );
            total_bytes = total_bytes.saturating_add(bytes.len());
            ensure!(
                total_bytes <= CodemodeLimits::DEFAULT_MAX_TOTAL_READ_BYTES,
                "fixture total size ({total_bytes} bytes) exceeds {} byte limit",
                CodemodeLimits::DEFAULT_MAX_TOTAL_READ_BYTES
            );
            normalized_entries.push((canonical, bytes.to_vec()));
        }

        let memfs = if normalized_entries.is_empty() {
            MemFs::empty()
        } else {
            MemFs::try_with_read_only_tree(normalized_entries)
                .map_err(|code| anyhow::anyhow!("invalid fixture tree layout: {code}"))?
        };
        Ok(Self {
            transport: InProcessTransport::new(Arc::new(memfs)),
            file_count: inputs.len(),
            total_bytes,
        })
    }

    /// Return the read-only `InProcessTransport` serving this fixture tree.
    pub fn transport(&self) -> InProcessTransport {
        self.transport.clone()
    }

    /// Number of frozen regular files in this fixture namespace.
    pub const fn file_count(&self) -> usize {
        self.file_count
    }

    /// Cumulative byte length of frozen files in this fixture namespace.
    pub const fn total_bytes(&self) -> usize {
        self.total_bytes
    }
}

/// Optional provenance linking a captured [`CodemodeExample`] back to an Action.
///
/// Conveys no runtime access (ADR-0077).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExampleOrigin {
    /// Logical Action reference (e.g. `/agent/1/actions/a0` or `rollout:a0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_ref: Option<String>,
    /// Lowercase hex SHA-256 of the script that originally observed these paths.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_sha256: Option<String>,
    /// Whether the originating run observed untrusted data.
    #[serde(default)]
    pub tainted: bool,
}

/// Explicit coverage gap recorded when a referenced input could not be captured.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExampleInputGap {
    /// Canonical `aP` path that was missing, unreadable, special, binary, or oversized.
    pub path: String,
    /// Stable snake_case gap category (`not_found`, `no_access`, `secret_redacted`, `special_file`,
    /// `non_utf8`, `too_large`, `budget_exceeded`, `live_mcp_not_capturable`, `invalid_path`, `read_error`).
    pub reason: String,
    /// Redacted human-readable diagnostic detail.
    pub detail: String,
}

/// Record of secret scrubbing applied to one captured input path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExampleRedactionRecord {
    /// Canonical `aP` input path whose captured content was modified by secret redaction.
    pub path: String,
    /// Explicit redaction markers emitted in the sanitized snapshot.
    pub markers: Vec<String>,
}

/// Explicitly attributed expectation for an offline [`CodemodeExample`].
///
/// Per ADR-0077, a recorded result alone cannot silently define correctness: every
/// expectation MUST record non-empty `supplied_by` attribution plus at least one
/// explicit expected outcome (`value`, `proposals`, or `error_code` with `expect_success: false`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExampleExpectation {
    /// Who supplied or accepted this expectation (e.g. `"user"`, `"human:morris"`, `"verifier:ci"`).
    pub supplied_by: String,
    /// Whether the script is expected to succeed (`true` by default).
    #[serde(default = "default_expect_success")]
    pub expect_success: bool,
    /// Expected return `value` when `expect_success` is `true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    /// Expected validated `proposals` emitted via `alan.propose(...)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposals: Option<Vec<Value>>,
    /// Expected `CodemodeErrorCode` string when `expect_success` is `false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    /// Optional human-readable invariant notes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

const fn default_expect_success() -> bool {
    true
}

impl ExampleExpectation {
    /// Validate explicit attribution and non-empty expectation semantics (fail-closed).
    pub fn validate(&self) -> Result<()> {
        let attribution = self.supplied_by.trim();
        ensure!(
            !attribution.is_empty(),
            "expectation requires non-empty `supplied_by` attribution (per ADR-0077, a recorded output alone cannot silently define correctness)"
        );
        ensure!(
            attribution.len() <= MAX_SUPPLIED_BY_BYTES
                && !attribution.chars().any(char::is_control),
            "expectation `supplied_by` must be <= {MAX_SUPPLIED_BY_BYTES} bytes without control characters"
        );
        if let Some(notes) = &self.notes {
            ensure!(
                notes.len() <= MAX_NOTES_BYTES,
                "expectation `notes` exceeds {MAX_NOTES_BYTES} byte limit"
            );
        }
        if self.expect_success {
            ensure!(
                self.error_code.is_none(),
                "expectation with `expect_success: true` cannot also set `error_code`"
            );
            ensure!(
                self.value.is_some() || self.proposals.is_some(),
                "expectation with `expect_success: true` must supply `value` and/or `proposals`"
            );
        } else {
            let code = self
                .error_code
                .as_deref()
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .context("expectation with `expect_success: false` requires `error_code`")?;
            ensure!(
                CodemodeErrorCode::from_code_str(code).is_some(),
                "unknown codemode `error_code` in expectation: `{code}`"
            );
        }
        Ok(())
    }

    /// Return a secret-redacted and Host-path-projected copy of this expectation with sorted keys.
    pub(crate) fn sanitized_with_projector(
        &self,
        project_text: Option<&(dyn Fn(&str) -> String + Send + Sync)>,
    ) -> Self {
        let project_and_scrub = |text: &str| -> String {
            let projected = project_text.map_or_else(|| text.to_string(), |f| f(text));
            redact_secret_tokens(&projected)
        };
        let value = self
            .value
            .as_ref()
            .map(|v| sanitize_json_value(v, project_text));
        let proposals = self.proposals.as_ref().map(|list| {
            list.iter()
                .map(|item| sanitize_json_value(item, project_text))
                .collect()
        });
        Self {
            supplied_by: project_and_scrub(self.supplied_by.trim()),
            expect_success: self.expect_success,
            value,
            proposals,
            error_code: self.error_code.clone(),
            notes: self.notes.as_deref().map(project_and_scrub),
        }
    }
}

/// Immutable offline `Example` fixture for async `aP` TypeScript `codemode` replay and diff.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CodemodeExample {
    /// Fixture schema version (`1`).
    pub schema_version: u32,
    /// Optional human-readable fixture name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Canonical initial `aP` working directory for replay.
    pub cwd: String,
    /// Optional originating Action metadata (conveys zero authority).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<ExampleOrigin>,
    /// Sanitized read-only `aP` input snapshots (`canonical_ap_path -> utf8_text`).
    #[serde(default)]
    pub inputs: BTreeMap<String, String>,
    /// Explicit missing/unreadable input coverage gaps (never fabricated).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gaps: Vec<ExampleInputGap>,
    /// Explicit redaction markers for any inputs scrubbed during capture.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub redactions: Vec<ExampleRedactionRecord>,
    /// Explicitly attributed expected outcome.
    pub expectation: ExampleExpectation,
}

impl CodemodeExample {
    /// Validate fixture schema, canonical paths, read-only tree integrity, and attribution.
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.schema_version == CODEMODE_EXAMPLE_SCHEMA_VERSION,
            "unsupported codemode example schema_version {} (expected {})",
            self.schema_version,
            CODEMODE_EXAMPLE_SCHEMA_VERSION
        );
        let canonical_cwd = resolve_namespace_path(Path::new("/"), Some(&self.cwd))
            .context("invalid example `cwd`")?;
        ensure!(
            canonical_cwd == self.cwd,
            "example `cwd` must be canonical absolute path (`{canonical_cwd}`), got `{}`",
            self.cwd
        );
        self.expectation.validate()?;
        let _ = FixtureNamespace::from_inputs(&self.inputs)?;
        Ok(())
    }
}

/// Outcome of attempting to read one candidate `aP` input path during Example capture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExampleReadResult {
    /// Regular file bytes ready for UTF-8 check and secret scrubbing.
    File(Vec<u8>),
    /// Directory exists (parent directories are materialized automatically from files).
    Directory,
    /// Path could not be captured; must be recorded explicitly as a gap.
    Gap { reason: String, detail: String },
}

/// Abstract read-only input reader used by [`capture_example`].
pub trait ExampleInputReader: Send + Sync {
    /// Attempt to read one canonical `aP` path up to `max_file_bytes`.
    fn read_input<'a>(
        &'a self,
        canonical_path: &'a str,
        max_file_bytes: usize,
    ) -> Pin<Box<dyn Future<Output = ExampleReadResult> + Send + 'a>>;
}

/// [`ExampleInputReader`] backed by any live or in-memory `aP` `InProcessTransport`.
pub(crate) struct NamespaceInputReader {
    ns: NamespaceFs,
}

impl NamespaceInputReader {
    /// Wrap an `aP` `InProcessTransport` with a cumulative read budget for capture.
    pub(crate) fn new(transport: InProcessTransport, max_total_bytes: usize) -> Self {
        Self {
            ns: NamespaceFs::new(transport)
                .with_read_budget(NamespaceReadBudget::new(max_total_bytes)),
        }
    }
}

impl ExampleInputReader for NamespaceInputReader {
    fn read_input<'a>(
        &'a self,
        canonical_path: &'a str,
        max_file_bytes: usize,
    ) -> Pin<Box<dyn Future<Output = ExampleReadResult> + Send + 'a>> {
        Box::pin(async move {
            let stat = match self.ns.stat_code(canonical_path).await {
                Ok(stat) => stat,
                Err(code) => {
                    return ExampleReadResult::Gap {
                        reason: ap_error_gap_reason(code).to_string(),
                        detail: format!("stat '{canonical_path}' failed: {code}"),
                    };
                }
            };
            match stat.qid.kind {
                FileKind::Dir => ExampleReadResult::Directory,
                FileKind::Stream | FileKind::Clone => ExampleReadResult::Gap {
                    reason: "special_file".to_string(),
                    detail: format!(
                        "'{canonical_path}' is a non-regular special node and cannot be captured"
                    ),
                },
                FileKind::File => match self
                    .ns
                    .read_file_slice(canonical_path, 0, max_file_bytes, true)
                    .await
                {
                    Ok(bytes) => ExampleReadResult::File(bytes),
                    Err(NamespaceReadSliceError::Protocol(code)) => ExampleReadResult::Gap {
                        reason: ap_error_gap_reason(code).to_string(),
                        detail: format!("read '{canonical_path}' failed: {code}"),
                    },
                    Err(NamespaceReadSliceError::SpecialFile(_)) => ExampleReadResult::Gap {
                        reason: "special_file".to_string(),
                        detail: format!("'{canonical_path}' is a special node"),
                    },
                    Err(NamespaceReadSliceError::TooLarge { limit }) => ExampleReadResult::Gap {
                        reason: "too_large".to_string(),
                        detail: format!(
                            "'{canonical_path}' exceeded {limit} byte per-file capture limit"
                        ),
                    },
                    Err(NamespaceReadSliceError::BudgetExceeded { limit }) => {
                        ExampleReadResult::Gap {
                            reason: "budget_exceeded".to_string(),
                            detail: format!(
                                "capture exceeded {limit} byte cumulative budget reading '{canonical_path}'"
                            ),
                        }
                    }
                },
            }
        })
    }
}

/// Parameters controlling [`capture_example`].
pub struct CaptureExampleRequest<'a> {
    /// Optional human-readable example name.
    pub name: Option<String>,
    /// Canonical initial `aP` working directory.
    pub cwd: &'a str,
    /// Candidate `aP` paths (e.g. from `CodemodeEvaluationManifest::observed_inputs`).
    pub candidate_paths: &'a [String],
    /// Optional originating Action metadata.
    pub origin: Option<ExampleOrigin>,
    /// Explicitly attributed expectation (`supplied_by` is mandatory).
    pub expectation: ExampleExpectation,
    /// Capture resource limits.
    pub limits: CodemodeLimits,
}

/// Capture an immutable, secret-redacted [`CodemodeExample`] over any [`ExampleInputReader`].
///
/// Missing, unreadable, special, binary, live-MCP, or oversized paths are recorded
/// explicitly in `gaps` and are never fabricated.
pub async fn capture_example(
    reader: &dyn ExampleInputReader,
    request: CaptureExampleRequest<'_>,
    project_text: Option<&(dyn Fn(&str) -> String + Send + Sync)>,
) -> Result<CodemodeExample> {
    let cwd = resolve_namespace_path(Path::new("/"), Some(request.cwd))
        .context("invalid capture `cwd`")?;
    request.expectation.validate()?;
    let expectation = request.expectation.sanitized_with_projector(project_text);

    let per_file_cap = request
        .limits
        .max_per_file_bytes
        .min(CodemodeLimits::DEFAULT_MAX_PER_FILE_BYTES);
    let total_cap = request
        .limits
        .max_total_read_bytes
        .min(CodemodeLimits::DEFAULT_MAX_TOTAL_READ_BYTES);

    let mut inputs = BTreeMap::new();
    let mut gaps = Vec::new();
    let mut redactions = Vec::new();
    let mut unique_paths = BTreeSet::new();
    let mut total_captured_bytes = 0usize;

    let project = |text: &str| -> String {
        let projected = project_text.map_or_else(|| text.to_string(), |f| f(text));
        redact_secret_tokens(&projected)
    };

    for raw in request.candidate_paths {
        let canonical = match resolve_namespace_path(Path::new(&cwd), Some(raw)) {
            Ok(path) => path,
            Err(err) => {
                gaps.push(ExampleInputGap {
                    path: project(raw),
                    reason: "invalid_path".to_string(),
                    detail: project(&err.to_string()),
                });
                continue;
            }
        };
        if !unique_paths.insert(canonical.clone()) {
            continue;
        }
        if canonical.starts_with("/mnt/mcp/") {
            gaps.push(ExampleInputGap {
                path: canonical,
                reason: "live_mcp_not_capturable".to_string(),
                detail:
                    "live MCP tool observation cannot be snapshotted into offline FixtureNamespace"
                        .to_string(),
            });
            continue;
        }
        if inputs.len() >= MAX_FIXTURE_FILES {
            gaps.push(ExampleInputGap {
                path: canonical,
                reason: "too_many_inputs".to_string(),
                detail: format!("fixture file count limit ({MAX_FIXTURE_FILES}) reached"),
            });
            continue;
        }
        match reader.read_input(&canonical, per_file_cap).await {
            ExampleReadResult::Directory => {}
            ExampleReadResult::Gap { reason, detail } => {
                gaps.push(ExampleInputGap {
                    path: canonical,
                    reason,
                    detail: project(&detail),
                });
            }
            ExampleReadResult::File(bytes) => {
                if bytes.contains(&0) {
                    gaps.push(ExampleInputGap {
                        path: canonical,
                        reason: "non_utf8".to_string(),
                        detail: "binary content containing NUL bytes cannot be captured as UTF-8 fixture"
                            .to_string(),
                    });
                    continue;
                }
                let Ok(raw_text) = String::from_utf8(bytes) else {
                    gaps.push(ExampleInputGap {
                        path: canonical,
                        reason: "non_utf8".to_string(),
                        detail: "file is not valid UTF-8 and cannot be captured as a text fixture"
                            .to_string(),
                    });
                    continue;
                };
                let projected =
                    project_text.map_or_else(|| raw_text.clone(), |projector| projector(&raw_text));
                let scrubbed = redact_secret_tokens(&projected);
                if scrubbed.len() > per_file_cap {
                    gaps.push(ExampleInputGap {
                        path: canonical,
                        reason: "too_large".to_string(),
                        detail: format!(
                            "sanitized capture ({} bytes) exceeded {per_file_cap} byte per-file fixture limit",
                            scrubbed.len()
                        ),
                    });
                    continue;
                }
                let next_total = total_captured_bytes.saturating_add(scrubbed.len());
                if next_total > total_cap {
                    gaps.push(ExampleInputGap {
                        path: canonical,
                        reason: "budget_exceeded".to_string(),
                        detail: format!(
                            "capture exceeded {total_cap} byte cumulative fixture limit"
                        ),
                    });
                    continue;
                }
                if scrubbed != raw_text {
                    let markers = collect_redaction_markers(&scrubbed);
                    redactions.push(ExampleRedactionRecord {
                        path: canonical.clone(),
                        markers,
                    });
                }
                total_captured_bytes = next_total;
                inputs.insert(canonical, scrubbed);
            }
        }
    }

    let origin = request.origin.map(|o| ExampleOrigin {
        action_ref: o.action_ref.as_deref().map(project),
        script_sha256: o.script_sha256,
        tainted: o.tainted,
    });

    let example = CodemodeExample {
        schema_version: CODEMODE_EXAMPLE_SCHEMA_VERSION,
        name: request.name.as_deref().map(project),
        cwd,
        origin,
        inputs,
        gaps,
        redactions,
        expectation,
    };
    example.validate()?;
    Ok(example)
}

/// Convenience helper to capture an offline [`CodemodeExample`] directly from an `aP` `InProcessTransport`.
pub async fn capture_example_from_namespace(
    transport: InProcessTransport,
    request: CaptureExampleRequest<'_>,
    project_text: Option<&(dyn Fn(&str) -> String + Send + Sync)>,
) -> Result<CodemodeExample> {
    let total_cap = request
        .limits
        .max_total_read_bytes
        .min(CodemodeLimits::DEFAULT_MAX_TOTAL_READ_BYTES);
    let reader = NamespaceInputReader::new(transport, total_cap);
    capture_example(&reader, request, project_text).await
}

fn validate_canonical_fixture_path(raw: &str) -> Result<String> {
    if raw.is_empty() || !raw.starts_with('/') {
        bail!("fixture input path `{raw}` must be a canonical absolute `aP` path");
    }
    if raw.contains(['\0', '\n', '\r']) {
        bail!("fixture input path `{raw}` contains invalid control characters");
    }
    let canonical = resolve_namespace_path(Path::new("/"), Some(raw))?;
    ensure!(
        canonical == raw && canonical != "/",
        "fixture input path `{raw}` must be canonical and non-root (normalized: `{canonical}`)"
    );
    Ok(canonical)
}

fn ap_error_gap_reason(code: ErrorCode) -> &'static str {
    match code {
        ErrorCode::NotFound => "not_found",
        ErrorCode::NoAccess => "no_access",
        ErrorCode::SecretRedacted => "secret_redacted",
        ErrorCode::IsDirectory => "is_directory",
        ErrorCode::NotDirectory => "not_directory",
        ErrorCode::RateLimited => "rate_limited",
        ErrorCode::BadRequest => "invalid_path",
        ErrorCode::Unsupported => "unsupported",
        ErrorCode::Io => "read_error",
    }
}

fn collect_redaction_markers(scrubbed: &str) -> Vec<String> {
    let mut markers = Vec::new();
    for candidate in [
        "[REDACTED reason=secret_key]",
        "[REDACTED reason=credential_token]",
        "[REDACTED]",
    ] {
        if scrubbed.contains(candidate) {
            markers.push(candidate.to_string());
        }
    }
    if markers.is_empty() {
        markers.push("[PROJECTED]".to_string());
    }
    markers
}

fn sanitize_json_value(
    value: &Value,
    project_text: Option<&(dyn Fn(&str) -> String + Send + Sync)>,
) -> Value {
    let mut redacted = redact_evidence_payload(value);
    project_and_scrub_json(&mut redacted, project_text);
    redacted.sort_all_objects();
    redacted
}

fn project_and_scrub_json(
    value: &mut Value,
    project_text: Option<&(dyn Fn(&str) -> String + Send + Sync)>,
) {
    match value {
        Value::String(text) => {
            let projected = project_text.map_or_else(|| text.clone(), |f| f(text));
            *text = redact_secret_tokens(&projected);
        }
        Value::Array(items) => {
            for item in items {
                project_and_scrub_json(item, project_text);
            }
        }
        Value::Object(map) => {
            let entries: Vec<(String, Value)> = std::mem::take(map).into_iter().collect();
            for (raw_key, mut item) in entries {
                let projected_key = project_text.map_or_else(|| raw_key.clone(), |f| f(&raw_key));
                let scrubbed_key = redact_secret_tokens(&projected_key);
                project_and_scrub_json(&mut item, project_text);
                map.insert(scrubbed_key, item);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct StaticReader(BTreeMap<String, Vec<u8>>);

    impl ExampleInputReader for StaticReader {
        fn read_input<'a>(
            &'a self,
            canonical_path: &'a str,
            _max_file_bytes: usize,
        ) -> Pin<Box<dyn Future<Output = ExampleReadResult> + Send + 'a>> {
            let found = self.0.get(canonical_path).cloned();
            Box::pin(async move {
                match found {
                    Some(bytes) => ExampleReadResult::File(bytes),
                    None => ExampleReadResult::Gap {
                        reason: "not_found".to_string(),
                        detail: "missing".to_string(),
                    },
                }
            })
        }
    }

    #[test]
    fn fixture_namespace_rejects_traversal_control_chars_and_collisions() {
        for bad in [
            "relative/a.txt",
            "/",
            "/mnt/project/../secret.txt",
            "/mnt/project/a\0b.txt",
            "/mnt/project/a\nb.txt",
            "/mnt/project//double.txt",
        ] {
            let mut map = BTreeMap::new();
            map.insert(bad.to_string(), "ok".to_string());
            assert!(
                FixtureNamespace::from_inputs(&map).is_err(),
                "expected invalid fixture path to fail: {bad}"
            );
        }

        let mut collision = BTreeMap::new();
        collision.insert("/mnt/project/a".to_string(), "file".to_string());
        collision.insert("/mnt/project/a/b".to_string(), "nested".to_string());
        assert!(FixtureNamespace::from_inputs(&collision).is_err());
    }

    #[test]
    fn expectation_requires_explicit_non_empty_supplied_by() {
        let missing = ExampleExpectation {
            supplied_by: "   ".to_string(),
            expect_success: true,
            value: Some(json!(42)),
            proposals: None,
            error_code: None,
            notes: None,
        };
        assert!(missing.validate().is_err());

        let empty_success = ExampleExpectation {
            supplied_by: "user:morris".to_string(),
            expect_success: true,
            value: None,
            proposals: None,
            error_code: None,
            notes: None,
        };
        assert!(empty_success.validate().is_err());

        let valid = ExampleExpectation {
            supplied_by: "user:morris".to_string(),
            expect_success: true,
            value: Some(json!([1, 2, 3])),
            proposals: None,
            error_code: None,
            notes: Some("Sorted ascending".to_string()),
        };
        assert!(valid.validate().is_ok());
    }

    #[tokio::test]
    async fn capture_redacts_json_secret_keys_and_host_paths_in_expectation() {
        let mut files = BTreeMap::new();
        files.insert("/mnt/project/ok.txt".to_string(), b"hello".to_vec());
        let reader = StaticReader(files);
        let projector = |text: &str| text.replace("/Users/private/repo", "/mnt/project");

        let example = capture_example(
            &reader,
            CaptureExampleRequest {
                name: Some("from /Users/private/repo".to_string()),
                cwd: "/mnt/project",
                candidate_paths: &["/mnt/project/ok.txt".to_string()],
                origin: None,
                expectation: ExampleExpectation {
                    supplied_by: "user at /Users/private/repo".to_string(),
                    expect_success: true,
                    value: Some(json!({
                        "password": "plain-password-secret",
                        "api_key": "raw-key-secret",
                        "path": "/Users/private/repo/ok.txt",
                        "safe": 1
                    })),
                    proposals: Some(vec![json!({
                        "kind": "write_file",
                        "path": "/mnt/project/out.json",
                        "token": "nested-proposal-secret",
                        "content": "/Users/private/repo/out.json"
                    })]),
                    error_code: None,
                    notes: Some("checked under /Users/private/repo".to_string()),
                },
                limits: CodemodeLimits::default(),
            },
            Some(&projector),
        )
        .await
        .expect("capture example");

        let encoded = serde_json::to_string(&example).expect("encode example");
        for (idx, needle) in [
            "plain-password-secret",
            "raw-key-secret",
            "nested-proposal-secret",
            "/Users/private/repo",
        ]
        .into_iter()
        .enumerate()
        {
            assert!(
                !encoded.contains(needle),
                "captured example leaked redacted test marker at index {idx}"
            );
        }
        assert_eq!(
            example.expectation.value.as_ref().unwrap()["password"],
            "[REDACTED reason=secret_key]"
        );
        assert_eq!(
            example.expectation.value.as_ref().unwrap()["api_key"],
            "[REDACTED reason=secret_key]"
        );
        assert_eq!(
            example.expectation.value.as_ref().unwrap()["path"],
            "/mnt/project/ok.txt"
        );
        assert_eq!(example.expectation.supplied_by, "user at /mnt/project");
        assert_eq!(
            example.expectation.notes.as_deref(),
            Some("checked under /mnt/project")
        );
    }

    #[tokio::test]
    async fn capture_records_too_large_gap_when_redaction_expands_past_per_file_cap() {
        let cap = CodemodeLimits::DEFAULT_MAX_PER_FILE_BYTES;
        // Fits `cap` raw bytes, but `token=a` expands to `token= [REDACTED reason=secret_key]`.
        let mut payload = "token=a\n".to_string();
        payload.push_str(&"x".repeat(cap - payload.len()));
        assert_eq!(payload.len(), cap);

        let mut files = BTreeMap::new();
        files.insert(
            "/mnt/project/near_limit.env".to_string(),
            payload.into_bytes(),
        );
        files.insert("/mnt/project/small.txt".to_string(), b"ok".to_vec());
        let reader = StaticReader(files);

        let example = capture_example(
            &reader,
            CaptureExampleRequest {
                name: Some("redaction-expansion".to_string()),
                cwd: "/mnt/project",
                candidate_paths: &[
                    "/mnt/project/near_limit.env".to_string(),
                    "/mnt/project/small.txt".to_string(),
                ],
                origin: None,
                expectation: ExampleExpectation {
                    supplied_by: "verifier:size-test".to_string(),
                    expect_success: true,
                    value: Some(json!("ok")),
                    proposals: None,
                    error_code: None,
                    notes: None,
                },
                limits: CodemodeLimits::default(),
            },
            None,
        )
        .await
        .expect("capture should record too_large gap instead of failing");

        assert!(!example.inputs.contains_key("/mnt/project/near_limit.env"));
        assert!(example.inputs.contains_key("/mnt/project/small.txt"));
        assert!(
            example.redactions.is_empty(),
            "skipped file must not leave a phantom redaction record"
        );
        assert_eq!(example.gaps.len(), 1);
        assert_eq!(example.gaps[0].path, "/mnt/project/near_limit.env");
        assert_eq!(example.gaps[0].reason, "too_large");
    }
}
