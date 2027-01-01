//! Check a command in an authorized Process. Only the ordinary namespace
//! reader sees paths. Compilers and interpreters get immutable values.
use crate::namespace_fs::{
    NamespaceFs, NamespaceReadBudget, NamespaceReadSliceError, file_kind_label, is_project_grant,
    project_source_path, resolve_namespace_path,
};
use alan_agent_engine::tools::alan_ap::ErrorCode;
use alan_agent_engine::tools::{Tool, ToolContext, ToolResult};
use alan_agent_protocol::{ExecutionIsolation, ToolCapability};
use anyhow::{Context, Result, anyhow, bail, ensure};
use personal_method_command::{LIMIT, methods};
use serde_json::{Value, json};
use std::path::Path;

pub(super) struct CheckCommand;
impl Tool for CheckCommand {
    fn name(&self) -> &str {
        "check_command"
    }
    fn description(&self) -> &str {
        "Create or change a reusable Alan command. Start with op discover. Follow example_request for op build. Test one input and include a different example for the entry. Preserve each helper and its own examples. Build checks every example, compiles typed Rust if needed, then calls the entry with input. A body may reuse a project file from Code Mode via {file:'name.ts'} or {file:'name.rs'}. Nothing is installed. For review return the exact tested proposal as raw JSON."
    }
    fn parameters_schema(&self) -> Value {
        json!({"type":"object","required":["op"],"additionalProperties":false,"properties":{
            "op":{"type":"string","enum":["discover","build"]},
            "program":{"description":"Build only. An object or a project-relative path to a JSON file.","anyOf":[
                {"type":"object","properties":{
                    "definitions":{"type":"object","description":"Map each name to {input,output,body}. Kinds are bool, int, text, list or record. For TypeScript, body.imports maps local aliases to names."},
                    "run":{"type":"string","description":"Entry name"},
                    "examples":{"type":"array","description":"Include a direct example for each definition, including imported helpers.","items":{
                        "type":"object","properties":{"run":{"type":"string"},"input":{},"want":{}},"required":["run","input","want"]
                    }}
                },"required":["definitions","run"]},
                {"type":"string","description":"Project path to the JSON file"}
            ]},
            "input":{"description":"Build only. One argument to program.run, with its declared kind. For a list pass the list itself. Put test cases in program.examples.","anyOf":[{"type":"array","items":{}},{"type":"integer"},{"type":"boolean"},{"type":"string"},{"type":"object"}]},
            "modules":{"type":"object","description":"Optional named imports. Each value is a program object or path."}
        }})
    }
    fn capability(&self, _: &Value) -> ToolCapability {
        ToolCapability::Write
    }
    fn timeout_secs(&self) -> usize {
        60
    }
    fn execute(&self, mut args: Value, ctx: &ToolContext) -> ToolResult {
        let ctx = ctx.clone();
        Box::pin(async move {
            // Discovery is inert. Some clients supply optional build fields
            // even when reading the manual. Never open those files here.
            if args["op"] == "discover" {
                let mut reply = methods(br#"{"op":"discover"}"#);
                reply["requests"] = json!(["discover", "build(program,input,modules?)"]);
                reply["files"] = json!(
                    "Use write_file and edit_file for .ts function expressions and .rs source. Use body {file:'relative/path.ts',imports:{...}} or {file:'relative/path.rs'} in place of inline code. Use paths relative to the active project for all files. The same .ts file can be run once with codemode {file:'relative/path.ts',input:...} and reused here."
                );
                return Ok(reply);
            }
            ensure!(
                args["op"] == "build"
                    && args.get("program").is_some()
                    && args.get("input").is_some(),
                "Supply op build, program and input. Use op discover for the contract."
            );
            ensure!(
                serde_json::to_vec(&args)?.len() <= LIMIT,
                "Request too large"
            );
            ensure!(
                matches!(ctx.isolation, None | Some(ExecutionIsolation::Sandbox)),
                "Command check cannot satisfy guest isolation"
            );
            let transport = ctx
                .namespace()
                .cloned()
                .context("Need a Process namespace")?;
            let fs = NamespaceFs::with_observer(transport, ctx.clone())
                .with_read_budget(NamespaceReadBudget::new(LIMIT));
            let cwd = &ctx.namespace_cwd;
            ensure!(
                is_project_grant(cwd),
                "Open a project grant before testing commands"
            );
            fs.stat(&resolve_namespace_path(cwd, None)?).await?;
            hydrate(&fs, cwd, &mut args["program"], &SourceOwner::Program).await?;
            if let Some(modules) = args.get_mut("modules").and_then(Value::as_object_mut) {
                for (alias, module) in modules.iter_mut() {
                    hydrate(&fs, cwd, module, &SourceOwner::Module(alias)).await?;
                }
            }
            let bytes = serde_json::to_vec(&args)?;
            ensure!(
                bytes.len() <= LIMIT,
                "Combined sources exceed the command size limit"
            );
            // A cancelled request cannot leave an unbounded queue of rustc
            // processes. Hold the permit through child cleanup.
            static CHECKS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
            let permit = CHECKS
                .try_acquire()
                .context("Other command checks in progress. Retry after they finish.")?;
            let reply = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                methods(&bytes)
            })
            .await?;
            if reply.get("error_code").is_some() {
                bail!("{reply}");
            }
            let mut reply = reply;
            reply["review"] = json!(
                "The examples and input passed. If a different input is still needed, test it using this same program. For review return only the exact proposal as raw JSON."
            );
            Ok(reply)
        })
    }
}

/// Which part of the request a file-backed source belongs to.
enum SourceOwner<'a> {
    Program,
    Module(&'a str),
}

impl SourceOwner<'_> {
    fn label(&self, definition: Option<&str>) -> String {
        let definition = definition.map(display_name);
        match (self, definition) {
            (Self::Program, None) => "program".to_string(),
            (Self::Program, Some(name)) => format!("definition {name}"),
            (Self::Module(alias), None) => format!("module {}", display_name(alias)),
            (Self::Module(alias), Some(name)) => {
                format!("definition {name} in module {}", display_name(alias))
            }
        }
    }
}

/// Quote a normal identifier, otherwise describe it without echoing untrusted text.
fn display_name(name: &str) -> String {
    if is_displayable_name(name) {
        format!("'{name}'")
    } else {
        "with a hidden name".to_string()
    }
}

/// Ordinary command names: Unicode letters and digits, `_`, `-`, and single
/// internal spaces. Controls, format characters, paths, punctuation, and
/// overlong text are never displayable.
fn is_displayable_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with(' ')
        && !name.ends_with(' ')
        && !name.contains("  ")
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-' || c == ' ')
}

/// Name the responsible owner and definition while keeping only a safe reason.
fn located(owner: &SourceOwner<'_>, definition: Option<&str>, reason: &str) -> anyhow::Error {
    anyhow!("{}: {reason}", owner.label(definition))
}

/// A single safe and actionable reason for any rejected project path.
const PATH_REASON: &str = "Source path must be a relative path inside the current project";

/// Map a structured read failure to a safe reason without paths or host text.
fn read_reason(err: NamespaceReadSliceError) -> String {
    match err {
        NamespaceReadSliceError::Protocol(code) => protocol_reason(code).to_string(),
        NamespaceReadSliceError::SpecialFile(kind) => {
            format!("is a {}, not a regular file", file_kind_label(kind))
        }
        NamespaceReadSliceError::TooLarge { limit } => {
            format!("exceeds {limit} byte read limit")
        }
        NamespaceReadSliceError::BudgetExceeded { limit } => {
            format!("cumulative read limit ({limit} bytes) exceeded")
        }
    }
}

fn protocol_reason(code: ErrorCode) -> &'static str {
    match code {
        ErrorCode::NotFound => "file not found",
        ErrorCode::NoAccess => "access denied",
        ErrorCode::SecretRedacted => "secret-redacted file requires explicit human confirmation",
        ErrorCode::NotDirectory => "not a directory",
        ErrorCode::IsDirectory => "is a directory",
        ErrorCode::RateLimited => "rate limited",
        ErrorCode::BadRequest => "invalid request",
        ErrorCode::Unsupported => "unsupported operation",
        ErrorCode::OffsetExpired => "stream offset expired",
        ErrorCode::Io => "I/O error",
    }
}

async fn read_source(
    fs: &NamespaceFs,
    cwd: &Path,
    file: &str,
    owner: &SourceOwner<'_>,
    definition: Option<&str>,
) -> Result<Vec<u8>> {
    let path =
        project_source_path(cwd, file).map_err(|_| located(owner, definition, PATH_REASON))?;
    fs.read_file_slice(&path, 0, LIMIT, true)
        .await
        .map_err(|err| located(owner, definition, &read_reason(err)))
}

async fn hydrate(
    fs: &NamespaceFs,
    cwd: &Path,
    p: &mut Value,
    owner: &SourceOwner<'_>,
) -> Result<()> {
    if let Some(path) = p.as_str() {
        let bytes = read_source(fs, cwd, path, owner, None).await?;
        *p = serde_json::from_slice(&bytes)
            .map_err(|_| located(owner, None, "Program file must contain JSON"))?;
    }
    let defs = p
        .get_mut("definitions")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| located(owner, None, "Provide named definitions. See op discover."))?;
    for (name, def) in defs.iter_mut() {
        let Some(body) = def.get_mut("body").and_then(Value::as_object_mut) else {
            continue;
        };
        let Some(file) = body.remove("file") else {
            continue;
        };
        let file = file
            .as_str()
            .ok_or_else(|| located(owner, Some(name), "Need a source path"))?
            .to_string();
        let field = if file.ends_with(".ts") {
            "typescript"
        } else if file.ends_with(".rs") {
            "rust_fn"
        } else {
            return Err(located(owner, Some(name), "Need .ts or .rs source"));
        };
        if !body
            .keys()
            .all(|key| key == "imports" && field == "typescript")
        {
            return Err(located(owner, Some(name), "Choose file or inline source"));
        }
        let bytes = read_source(fs, cwd, &file, owner, Some(name)).await?;
        let text = String::from_utf8(bytes)
            .map_err(|_| located(owner, Some(name), "Source is not valid UTF-8"))?;
        body.insert(field.into(), text.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alan_ap::{InProcessTransport, reference::MemFs};
    use alan_kernel::{Access, MountFs, Namespace};
    use std::sync::Arc;

    fn namespace(files: &[(&str, &str)]) -> NamespaceFs {
        let mut namespace = Namespace::new();
        namespace.mount(
            "/mnt/grants/me",
            InProcessTransport::new(Arc::new(MemFs::with_read_only_tree(
                files
                    .iter()
                    .map(|(path, body)| ((*path).to_string(), body.as_bytes().to_vec())),
            ))),
            Access::ReadOnly,
        );
        NamespaceFs::new(InProcessTransport::new(Arc::new(MountFs::new(namespace))))
    }

    #[test]
    fn resolve_in_the_current_grant_only() {
        let root = Path::new("/mnt/grants/me");
        assert_eq!(
            project_source_path(root, "dir/../a.rs").unwrap(),
            "/mnt/grants/me/a.rs"
        );
        for path in [
            "../other/a.ts",
            "/agent/1/tape",
            "/mnt/grants/me2/a.ts",
            "/etc/hosts",
            "",
        ] {
            assert!(project_source_path(root, path).is_err());
        }
    }

    #[tokio::test]
    async fn root_program_read_error_names_program_and_hides_path() {
        let fs = namespace(&[]);
        let cwd = Path::new("/mnt/grants/me");
        let mut program = json!("secret/dir/missing.json");
        let err = hydrate(&fs, cwd, &mut program, &SourceOwner::Program)
            .await
            .unwrap_err();
        let text = format!("{err:#}");
        assert!(text.contains("program"), "{text}");
        assert!(text.contains("file not found"), "{text}");
        assert!(!text.contains("secret"), "{text}");
        assert!(!text.contains("/mnt/grants"), "{text}");
    }

    #[tokio::test]
    async fn module_definition_error_names_definition_and_alias() {
        let fs = namespace(&[]);
        let cwd = Path::new("/mnt/grants/me");
        let mut program = json!({
            "definitions": {
                "helper": {"body": {"file": "secret/helper.ts", "typescript": "inline"}}
            }
        });
        let err = hydrate(&fs, cwd, &mut program, &SourceOwner::Module("tools"))
            .await
            .unwrap_err();
        let text = format!("{err:#}");
        assert!(text.contains("definition 'helper'"), "{text}");
        assert!(text.contains("module 'tools'"), "{text}");
        assert!(text.contains("Choose file or inline source"), "{text}");
        assert!(!text.contains("secret"), "{text}");
        assert!(!text.contains("/mnt/grants"), "{text}");
    }

    #[tokio::test]
    async fn module_definition_read_error_keeps_reason_without_path() {
        let fs = namespace(&[]);
        let cwd = Path::new("/mnt/grants/me");
        let mut program = json!({
            "definitions": {
                "helper": {"body": {"file": "secret/helper.ts"}}
            }
        });
        let err = hydrate(&fs, cwd, &mut program, &SourceOwner::Module("tools"))
            .await
            .unwrap_err();
        let text = format!("{err:#}");
        assert!(
            text.contains("definition 'helper' in module 'tools'"),
            "{text}"
        );
        assert!(text.contains("file not found"), "{text}");
        assert!(!text.contains("secret"), "{text}");
        assert!(!text.contains("/mnt/grants"), "{text}");
    }

    #[tokio::test]
    async fn malformed_module_alias_is_not_echoed() {
        let fs = namespace(&[]);
        let cwd = Path::new("/mnt/grants/me");
        let long = "a".repeat(200);
        for alias in ["bad\nmodule", "/mnt/grants/secret/mod.ts", long.as_str()] {
            let mut program = json!({});
            let err = hydrate(&fs, cwd, &mut program, &SourceOwner::Module(alias))
                .await
                .unwrap_err();
            let text = format!("{err:#}");
            assert!(text.contains("module"), "{text}");
            assert!(text.contains("Provide named definitions"), "{text}");
            assert!(!text.contains(alias), "{text}");
            assert!(!text.contains("secret"), "{text}");
        }
    }

    #[tokio::test]
    async fn malformed_definition_name_is_not_echoed() {
        let fs = namespace(&[]);
        let cwd = Path::new("/mnt/grants/me");
        let long = "a".repeat(200);
        for name in ["bad\nname", "/mnt/grants/secret/def.ts", long.as_str()] {
            let mut definitions = serde_json::Map::new();
            definitions.insert(name.to_string(), json!({"body": {"file": "x.txt"}}));
            let mut program = json!({"definitions": definitions});
            let err = hydrate(&fs, cwd, &mut program, &SourceOwner::Program)
                .await
                .unwrap_err();
            let text = format!("{err:#}");
            assert!(text.contains("definition"), "{text}");
            assert!(text.contains("Need .ts or .rs source"), "{text}");
            assert!(!text.contains(name), "{text}");
            assert!(!text.contains("secret"), "{text}");
        }
    }

    #[tokio::test]
    async fn rejected_project_path_keeps_safe_reason() {
        let fs = namespace(&[]);
        let cwd = Path::new("/mnt/grants/me");
        let mut program = json!("../other/secret.ts");
        let err = hydrate(&fs, cwd, &mut program, &SourceOwner::Program)
            .await
            .unwrap_err();
        let text = format!("{err:#}");
        assert!(text.contains(PATH_REASON), "{text}");
        assert!(!text.contains("secret"), "{text}");
        assert!(!text.contains("other"), "{text}");
    }

    #[test]
    fn ordinary_names_are_quoted_and_unsafe_ones_hidden() {
        for name in ["工作清单", "café", "my helper", "helper_2", "run-task"] {
            assert_eq!(display_name(name), format!("'{name}'"));
        }
        let long = "a".repeat(200);
        for name in [
            "bad\nname",
            "\u{202e}evil",
            "/mnt/grants/secret/def.ts",
            long.as_str(),
            "a;b",
            " leading",
            "trailing ",
            "two  spaces",
            "",
        ] {
            let shown = display_name(name);
            assert_eq!(shown, "with a hidden name");
            assert!(!shown.contains("invalid"), "{shown}");
            if !name.is_empty() {
                assert!(!shown.contains(name), "{shown}");
            }
        }
    }

    #[tokio::test]
    async fn ordinary_definition_name_is_named_in_error() {
        let fs = namespace(&[]);
        let cwd = Path::new("/mnt/grants/me");
        let mut program = json!({
            "definitions": {"工作清单": {"body": {"file": "x.txt"}}}
        });
        let err = hydrate(&fs, cwd, &mut program, &SourceOwner::Program)
            .await
            .unwrap_err();
        let text = format!("{err:#}");
        assert!(text.contains("definition '工作清单'"), "{text}");
        assert!(text.contains("Need .ts or .rs source"), "{text}");
    }

    #[tokio::test]
    async fn reject_a_legacy_file_before_opening_it() {
        let fs = namespace(&[]);
        let cwd = Path::new("/mnt/grants/me");
        let mut p = json!({"definitions": {"helper": {"body":{"file":"old.js"}}}});
        let err = hydrate(&fs, cwd, &mut p, &SourceOwner::Program)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("Need .ts or .rs source"), "{err}");
    }

    #[tokio::test]
    async fn file_backed_definition_inlines_source() {
        let fs = namespace(&[("src/helper.ts", "() => 1")]);
        let cwd = Path::new("/mnt/grants/me");
        let mut program = json!({
            "definitions": {
                "helper": {"body": {"file": "src/helper.ts"}}
            }
        });
        hydrate(&fs, cwd, &mut program, &SourceOwner::Program)
            .await
            .unwrap();
        assert_eq!(
            program["definitions"]["helper"]["body"]["typescript"],
            "() => 1"
        );
    }
}
