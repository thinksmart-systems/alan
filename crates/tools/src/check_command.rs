//! Check a command in an authorized Process. Only the ordinary namespace
//! reader sees paths. Compilers and interpreters get immutable values.
use crate::namespace_fs::{
    NamespaceFs, NamespaceReadBudget, is_project_grant, project_source_path, resolve_namespace_path,
};
use alan_agent_engine::tools::{Tool, ToolContext, ToolResult};
use alan_agent_protocol::{ExecutionIsolation, ToolCapability};
use anyhow::{Context, Result, bail, ensure};
use personal_method_command::{LIMIT, methods};
use serde_json::{Value, json};
use std::path::Path;

pub(super) struct CheckCommand;
impl Tool for CheckCommand {
    fn name(&self) -> &str {
        "check_command"
    }
    fn description(&self) -> &str {
        "Use this tool to create, change and verify reusable Alan commands. Start with {op: discover} to get the program format. Then supply op build, program and input. Pass input directly, e.g. a list as an array, with no wrapper. Include an example for each definition. Use this for a new or modified command, not one-off inspection. op build checks examples, automatically compiles typed Rust when present and returns a portable proposal. No installation. Try a counterexample. Program can be a JSON object or a JSON file path. A definition body can use {file:'name.js'} or {file:'name.rs'} in your current grant. Use the same .js file you ran once with codemode as a definition body {file:'name.js'}. Optional modules maps aliases to independent programs. For a review request return the tested proposal alone as raw JSON without code fences."
    }
    fn parameters_schema(&self) -> Value {
        json!({"type":"object","required":["op"],"additionalProperties":false,"properties":{
            "op":{"type":"string","enum":["discover","build"]},
            "program":{"description":"For build only. Program with definitions, run and examples, or project path to its JSON file","anyOf":[{"type":"object"},{"type":"string"}]},
            "input":{"description":"For build only. The value itself. For list pass [1,2], for int pass 3. Only record takes an object.","anyOf":[{"type":"array","items":{}},{"type":"integer"},{"type":"boolean"},{"type":"string"},{"type":"object"}]},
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
                    "Use write_file and edit_file for .js function expressions and .rs source. Use body {file:'relative/path.js',imports:{...}} or {file:'relative/path.rs'} in place of inline code. Use paths relative to the active project for all files. The same .js file can be run once with codemode {file:'relative/path.js',input:...} and reused here."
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
            hydrate(&fs, cwd, &mut args["program"]).await?;
            if let Some(modules) = args.get_mut("modules").and_then(Value::as_object_mut) {
                for module in modules.values_mut() {
                    hydrate(&fs, cwd, module).await?;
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
                "After testing a different input, return only the exact proposal object as raw JSON. No Markdown, no envelope, no extra examples unless you check the changed program again."
            );
            Ok(reply)
        })
    }
}

async fn hydrate(fs: &NamespaceFs, cwd: &Path, p: &mut Value) -> Result<()> {
    if let Some(path) = p.as_str() {
        let bytes = fs
            .read_file_bytes(&project_source_path(cwd, path)?, LIMIT)
            .await?;
        *p = serde_json::from_slice(&bytes).context("Program file must contain JSON")?;
    }
    let defs = p
        .get_mut("definitions")
        .and_then(Value::as_object_mut)
        .context("Provide named definitions. See op discover.")?;
    for def in defs.values_mut() {
        let Some(body) = def.get_mut("body").and_then(Value::as_object_mut) else {
            continue;
        };
        let Some(file) = body.remove("file") else {
            continue;
        };
        let name = file.as_str().context("Need a source path")?;
        let field = if name.ends_with(".js") {
            "javascript"
        } else if name.ends_with(".rs") {
            "rust_fn"
        } else {
            bail!("Need .js or .rs source")
        };
        ensure!(
            body.keys()
                .all(|key| key == "imports" && field == "javascript"),
            "Choose file or inline source"
        );
        let bytes = fs
            .read_file_bytes(&project_source_path(cwd, name)?, LIMIT)
            .await?;
        body.insert(field.into(), String::from_utf8(bytes)?.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resolve_in_the_current_grant_only() {
        let root = Path::new("/mnt/grants/me");
        assert_eq!(
            project_source_path(root, "dir/../a.rs").unwrap(),
            "/mnt/grants/me/a.rs"
        );
        for path in [
            "../other/a.js",
            "/agent/1/tape",
            "/mnt/grants/me2/a.js",
            "/etc/hosts",
            "",
        ] {
            assert!(project_source_path(root, path).is_err());
        }
    }
}
