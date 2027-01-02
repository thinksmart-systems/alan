//! Check a command in an authorized Process. Only the ordinary namespace
//! reader sees paths. Compilers and interpreters get immutable values.
use crate::namespace_fs::{
    NamespaceFs, NamespaceReadBudget, NamespaceReadSliceError, file_kind_label, is_project_grant,
    project_source_path, resolve_namespace_path,
};
use alan_agent_engine::tools::alan_ap::ErrorCode;
use alan_agent_engine::tools::{Tool, ToolContext, ToolResult};
use alan_agent_protocol::{ExecutionIsolation, ToolCapability};
use anyhow::{Result, anyhow, bail};
use personal_method_command::{LIMIT, methods};
use serde_json::{Value, json};
use std::path::Path;

pub(super) struct CheckCommand;
impl Tool for CheckCommand {
    fn name(&self) -> &str {
        "check_command"
    }
    fn description(&self) -> &str {
        "Inspect, evaluate, build, or propose a reusable Alan command. Ops: discover, inspect(program), evaluate(program,input?,inputs?), build(program,input,modules?), propose(program,base,if_revision,input?,inputs?). Use inputs for batch counterexamples. Pure inline checks need no project grant; {file:'name.ts'|'name.rs'} or file paths require an open project grant. Typed Rust defines fn apply. Nothing is installed or adopted; summarize results for human review."
    }
    fn parameters_schema(&self) -> Value {
        json!({"type":"object","required":["op"],"additionalProperties":false,"properties":{
            "op":{"type":"string","enum":["discover","inspect","evaluate","build","propose"]},
            "program":{"description":"Program object or project-relative JSON path.","anyOf":[
                {"type":"object","properties":{
                    "definitions":{"type":"object","description":"Map each name to {input,output,body}. Kinds are bool, int, text, list or record. For TypeScript, body.imports maps local aliases to names."},
                    "run":{"type":"string","description":"Entry name"},
                    "examples":{"type":"array","description":"Include a direct example for each definition, including imported helpers.","items":{
                        "type":"object","properties":{"run":{"type":"string"},"input":{},"want":{}},"required":["run","input","want"]
                    }}
                },"required":["definitions","run"]},
                {"type":"string","description":"Project path to the JSON file"}
            ]},
            "base":{"description":"Propose only. Base program object or project-relative JSON path.","anyOf":[{"type":"object"},{"type":"string"}]},
            "if_revision":{"type":"string","description":"Propose only. Expected base revision."},
            "input":{"description":"One argument to program.run, with its declared kind. Put extra cases in program.examples or inputs.","anyOf":[{"type":"array","items":{}},{"type":"integer"},{"type":"boolean"},{"type":"string"},{"type":"object"}]},
            "inputs":{"type":"array","minItems":1,"maxItems":32,"description":"Optional batch counterexample inputs (evaluate, propose)."},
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
            let op = args["op"].as_str().unwrap_or_default().to_owned();
            // Discovery is inert. Never open files here.
            if op == "discover" {
                let mut reply = methods(br#"{"op":"discover"}"#);
                reply["requests"] = json!([
                    "discover",
                    "inspect(program)",
                    "evaluate(program,input?,inputs?)",
                    "build(program,input,modules?)",
                    "propose(program,base,if_revision,input?,inputs?)"
                ]);
                reply["files"] = json!(
                    "Inline programs run without a project grant. Project {file:'relative/path.ts'|'relative/path.rs'} or file paths require an active project grant."
                );
                return Ok(reply);
            }
            if !valid_args(&op, &args) {
                return Err(err("invalid_args", "Invalid op or fields"));
            }
            if serde_json::to_vec(&args)?.len() > LIMIT {
                return Err(err("limit", "Request too large"));
            }
            if !matches!(ctx.isolation, None | Some(ExecutionIsolation::Sandbox)) {
                return Err(err(
                    "isolation_denied",
                    "Command check cannot satisfy guest isolation",
                ));
            }
            if needs_files(&op, &args) {
                let fs = open_grant(&ctx).await?;
                let cwd = &ctx.namespace_cwd;
                let map = |e: anyhow::Error| err("source_read_failed", e.to_string());
                hydrate(&fs, cwd, &mut args["program"], &SourceOwner::Program)
                    .await
                    .map_err(map)?;
                if op == "propose" {
                    hydrate(&fs, cwd, &mut args["base"], &SourceOwner::Base)
                        .await
                        .map_err(map)?;
                }
                if op == "build"
                    && let Some(modules) = args.get_mut("modules").and_then(Value::as_object_mut)
                {
                    for (alias, module) in modules.iter_mut() {
                        hydrate(&fs, cwd, module, &SourceOwner::Module(alias))
                            .await
                            .map_err(map)?;
                    }
                }
            }
            let bytes = serde_json::to_vec(&args)?;
            if bytes.len() > LIMIT {
                return Err(err("limit", "Combined sources exceed size limit"));
            }
            // A cancelled request cannot leave an unbounded queue of rustc
            // processes. The shared permit is held through child cleanup.
            let mut reply = crate::method_command::run(bytes).await?;
            if reply.get("error_code").is_some() {
                bail!("{reply}");
            }
            if matches!(op.as_str(), "build" | "propose") {
                if let Some(input) = args.get_mut("input").map(Value::take) {
                    reply["input"] = input;
                }
                reply["review"] = json!(
                    "The examples and inputs passed. Nothing is installed or adopted. Summarize the result and diff for human review."
                );
            }
            Ok(reply)
        })
    }
}

fn err(code: &'static str, msg: impl Into<String>) -> anyhow::Error {
    let rem = match code {
        "invalid_args" => "Use op discover for required fields.",
        "project_grant_required" => {
            "Open a project grant for {file:...} paths, or pass inline source."
        }
        "namespace_unavailable" => {
            "Run in a Process with an active project namespace or pass inline source."
        }
        "source_read_failed" => {
            "Check relative .ts/.rs/.json paths inside the active project grant."
        }
        "limit" => "Keep request and combined sources within 32 KiB.",
        _ => "Run command checks under native sandbox isolation.",
    };
    anyhow!(
        "{}",
        json!({"error_code": code, "message": msg.into(), "remediation": rem})
    )
}

fn valid_args(op: &str, a: &Value) -> bool {
    let has_in = a.get("input").is_some() || a["inputs"].as_array().is_some_and(|v| !v.is_empty());
    match op {
        "inspect" => a.get("program").is_some(),
        "evaluate" => a.get("program").is_some() && has_in,
        "build" => a.get("program").is_some() && a.get("input").is_some(),
        "propose" => {
            a.get("program").is_some()
                && a.get("base").is_some()
                && a["if_revision"].is_string()
                && has_in
        }
        _ => false,
    }
}

fn needs_files(op: &str, a: &Value) -> bool {
    let has = |v: &Value| {
        v.is_string()
            || v["definitions"]
                .as_object()
                .is_some_and(|d| d.values().any(|x| x["body"].get("file").is_some()))
    };
    a.get("program").is_some_and(has)
        || (op == "propose" && a.get("base").is_some_and(has))
        || (op == "build"
            && a["modules"]
                .as_object()
                .is_some_and(|m| m.values().any(has)))
}

async fn open_grant(ctx: &ToolContext) -> Result<NamespaceFs> {
    let cwd = &ctx.namespace_cwd;
    if !is_project_grant(cwd) {
        return Err(err(
            "project_grant_required",
            "Open a project grant before hydrating command files",
        ));
    }
    let ns = ctx
        .namespace()
        .cloned()
        .ok_or_else(|| err("namespace_unavailable", "Need a Process namespace"))?;
    let fs = NamespaceFs::with_observer(ns, ctx.clone())
        .with_read_budget(NamespaceReadBudget::new(LIMIT));
    let root = resolve_namespace_path(cwd, None)
        .map_err(|_| err("project_grant_required", "Invalid project grant"))?;
    fs.stat(&root)
        .await
        .map_err(|_| err("source_read_failed", "Project grant directory unavailable"))?;
    Ok(fs)
}

/// Which part of the request a file-backed source belongs to.
enum SourceOwner<'a> {
    Program,
    Base,
    Module(&'a str),
}

impl SourceOwner<'_> {
    fn label(&self, definition: Option<&str>) -> String {
        let definition = definition.map(display_name);
        match (self, definition) {
            (Self::Program, None) => "program".to_string(),
            (Self::Program, Some(name)) => format!("definition {name}"),
            (Self::Base, None) => "base program".to_string(),
            (Self::Base, Some(name)) => format!("definition {name} in base program"),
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

    #[tokio::test]
    async fn inline_ops_run_without_grant_while_file_hydration_fails_closed() {
        let b = alan_agent_engine::tools::ToolExecutionBinding::awaiting_host_projection(
            "/".into(),
            "<t>".into(),
        );
        let ctx = ToolContext::from_binding(b, Arc::new(alan_agent_engine::Config::default()));
        let prog = |n: i64| json!({"run":"r","definitions":{"r":{"input":"record","output":"bool","body":{"gt":[{"field":"n"},{"value":n}]}}},"examples":[{"run":"r","input":{"n":10},"want":true}]});
        let base = prog(5);
        let insp = CheckCommand
            .execute(json!({"op":"inspect","program":base}), &ctx)
            .await
            .unwrap();
        let eval = CheckCommand
            .execute(
                json!({"op":"evaluate","program":base,"input":{"n":6},"inputs":[{"n":3},{"n":8}]}),
                &ctx,
            )
            .await
            .unwrap();
        assert_eq!(
            (&eval["result"], &eval["results"]),
            (&json!(true), &json!([false, true]))
        );
        let prop = CheckCommand.execute(json!({"op":"propose","base":base,"if_revision":insp["revision"],"program":prog(3),"input":{"n":4},"inputs":[{"n":2},{"n":4},{"n":8}]}), &ctx).await.unwrap();
        assert_eq!(
            (&prop["before"], &prop["result"], &prop["changed_count"]),
            (&json!(false), &json!(true), &json!(1))
        );
        assert_eq!(
            prop["comparisons"][1],
            json!({"before":false,"after":true,"changed":true})
        );
        for req in [
            json!({"op":"inspect","program":"cmd.json"}),
            json!({"op":"evaluate","program":{"run":"f","definitions":{"f":{"input":"int","output":"int","body":{"file":"f.ts"}}},"examples":[{"run":"f","input":1,"want":1}]},"input":1}),
            json!({"op":"propose","base":"base.json","if_revision":"abc","program":prog(2),"input":{"n":4}}),
        ] {
            let e: Value = serde_json::from_str(
                &CheckCommand
                    .execute(req, &ctx)
                    .await
                    .unwrap_err()
                    .to_string(),
            )
            .unwrap();
            assert_eq!(e["error_code"], "project_grant_required", "{e}");
        }
    }
}
