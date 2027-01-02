//! Check TypeScript before binding any worker capabilities. The same
//! upstream nshs interpreter runs saved commands and Code Mode scripts.
//! Oxc enforces the single-function boundary before type checking.

use std::fmt;

use super::program::Kind;
use nshs::Vm;
use oxc_allocator::Allocator;
use oxc_ast::ast::{Expression, Statement};
use oxc_parser::Parser;
use oxc_span::SourceType;

/// Module name used for diagnostics; never echoed back to the caller.
const FILENAME: &str = "main.ts";

/// Input shape of a user script.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptInput {
    /// Inline async Code Mode function body with typed `alan` globals.
    AsyncBody,
    /// Synchronous pure function expression; no `alan` globals.
    #[allow(dead_code, reason = "Only the Code Mode library runs one-off files")]
    PureFunction,
    /// A saved function with a declared boundary.
    Command { input: Kind, output: Kind },
}

/// Structured, source-free compile failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptError {
    /// Stable diagnostic code, e.g. `NSHS2001` or `ALAN_SCRIPT_SHAPE`.
    pub code: &'static str,
    /// 1-based line in the user's script source.
    pub line: u32,
    /// 1-based column in the user's script source.
    pub column: u32,
    /// Sanitized message; never contains source text, paths or data.
    pub message: &'static str,
}

impl fmt::Display for ScriptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "error[{}] {} ({}:{})",
            self.code, self.message, self.line, self.column
        )
    }
}

impl std::error::Error for ScriptError {}

/// Typed globals available to an async Code Mode body. Appended after the
/// script so reported line numbers stay in user-source coordinates.
const CONTRACT: &str = r#"
interface AlanStat { path: string; kind: string; size: number; writable: boolean; executable: boolean; }
interface AlanEntry { name: string; kind: string; size: number; }
interface AlanReadOptions { offset?: number; maxBytes?: number; }
interface AlanGlob { path?: string; includeHidden?: boolean; maxResults?: number; }
interface AlanGrep { path?: string; glob?: string; maxMatches?: number; }
interface AlanMatch { path: string; line: number; text: string; }
interface AlanNs {
  cwd(): string;
  stat(path: string): Promise<AlanStat>;
  list(path?: string): Promise<AlanEntry[]>;
  read(path: string, options?: AlanReadOptions): Promise<string>;
  readJson(path: string, options?: AlanReadOptions): Promise<any>;
  glob(query: string, options?: AlanGlob): Promise<string[]>;
  grep(query: string, options?: AlanGrep): Promise<AlanMatch[]>;
}
interface AlanProposalReceipt { accepted: boolean; index: number; kind: string; }
interface AlanDecideRequest { prompt: string; choices: string[]; }
interface AlanDecideResult {
  choice: string;
  confidence: number;
  calibration: string;
  probabilities: Record<string, number>;
  model?: string;
  provider?: string;
}
interface AlanLlm {
  decide(request: AlanDecideRequest): Promise<AlanDecideResult>;
}
interface AlanMcpResult {
  content: any[];
  structuredContent?: any;
  isError: boolean;
}
interface AlanMcp {
  callReadOnly(server: string, tool: string, args?: Record<string, any>): Promise<AlanMcpResult>;
}
interface AlanConsole {
  log(...args: any[]): void;
  warn(...args: any[]): void;
  error(...args: any[]): void;
  info(...args: any[]): void;
}
type AlanApi = {
  ns: AlanNs;
  llm: AlanLlm;
  mcp: AlanMcp;
  log: (...args: any[]) => void;
  propose: (action: Record<string, any>) => Promise<AlanProposalReceipt>;
};
"#;
const ALAN_DECL: &str = "declare const alan: AlanApi; declare const console: AlanConsole;";

mod guard;
pub mod native;

/// Type-check user source without access to the implementation's imports.
#[allow(dead_code, reason = "Only the Code Mode library registers a broker")]
pub fn compile_async(source: &str, api: &str) -> Result<String, ScriptError> {
    let prelude = guard::PRELUDE;
    let body = checked_function(ScriptInput::AsyncBody, source)?;
    Ok(format!(
        r#"{CONTRACT}
{prelude}
{api}
async function __evaluate(alan: AlanApi, console: AlanConsole, __scope: any): Promise<any> {{
    {body}
    return await __alan_checked();
}}"#
    ))
}

fn diagnostic(source: &str, code: &'static str, offset: usize) -> ScriptError {
    let before = source.get(..offset.min(source.len())).unwrap_or_default();
    ScriptError {
        code,
        line: before.bytes().filter(|b| *b == b'\n').count() as u32 + 1,
        column: before.rsplit('\n').next().unwrap_or("").chars().count() as u32 + 1,
        message: match code {
            "NSHS2001" => "Incompatible types",
            "NSHS2003" => "Unknown name",
            "NSHS1008" => "Add a parameter type",
            "ALAN_SCRIPT_SHAPE" => "Expected one function with no module imports",
            _ => "Invalid TypeScript",
        },
    }
}
fn function_source(input: ScriptInput, source: &str) -> Result<(String, usize), ScriptError> {
    let error = |code, offset| diagnostic(source, code, offset);
    let (prefix, suffix) = match input {
        ScriptInput::AsyncBody => ("(async () => {\n", "\n})"),
        _ => ("(\n", "\n)"),
    };
    let wrapped = format!("{prefix}{source}{suffix}");
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, &wrapped, SourceType::ts()).parse();
    if let Some(diag) = parsed.diagnostics.first() {
        let at = diag.labels.first().map_or(0, |l| l.offset() as usize);
        return Err(error("ALAN_SCRIPT_SHAPE", at.saturating_sub(prefix.len())));
    }
    let shape = || error("ALAN_SCRIPT_SHAPE", 0);
    if !parsed.module_record.dynamic_imports.is_empty()
        || !parsed.module_record.requested_modules.is_empty()
        || !parsed.program.directives.is_empty()
    {
        return Err(shape());
    }
    let [Statement::ExpressionStatement(stmt)] = parsed.program.body.as_slice() else {
        return Err(shape());
    };
    let asynchronous = input == ScriptInput::AsyncBody;
    match stmt.expression.without_parentheses() {
        Expression::ArrowFunctionExpression(f) if f.r#async == asynchronous => {}
        Expression::FunctionExpression(f) if !asynchronous && !f.r#async && !f.generator => {}
        _ => return Err(shape()),
    }
    let signature = match input {
        ScriptInput::AsyncBody => String::new(),
        ScriptInput::PureFunction => signature("any", "any"),
        ScriptInput::Command { input, output } => signature(ts_type(input), ts_type(output)),
    };
    let header = format!("const __alan_checked{signature} = ");
    Ok((format!("{header}{wrapped};"), header.len() + prefix.len()))
}
fn checked_function(input: ScriptInput, source: &str) -> Result<String, ScriptError> {
    let (function, offset) = function_source(input, source)?;
    // Check the caller's code before adding any private host bindings.
    let globals = if input == ScriptInput::AsyncBody {
        &format!("{CONTRACT}\n{ALAN_DECL}")
    } else {
        ""
    };
    let result = Vm::new()
        .check(FILENAME, &format!("{function}\n{globals}"), &[])
        .map_err(|_| diagnostic(source, "ALAN_SCRIPT_SHAPE", 0))?;
    if let Some(d) = result
        .diagnostics
        .iter()
        .find(|d| d.severity == nshs::diagnostics::Severity::Error)
    {
        let at = d.span.map_or(0, |span| span.start as usize);
        return Err(diagnostic(source, d.code, at.saturating_sub(offset)));
    }
    Ok(function)
}

fn signature(input: &str, output: &str) -> String {
    format!(": (input: {input}, call: (name: string, value: any) => any) => {output}")
}

fn ts_type(kind: Kind) -> &'static str {
    match kind {
        Kind::Bool => "boolean",
        Kind::Int => "number",
        Kind::Text => "string",
        Kind::List => "any[]",
        Kind::Record => "Record<string, any>",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_type_mismatch_with_location() {
        let err = checked_function(ScriptInput::AsyncBody, "const s = await alan.ns.read(42);")
            .unwrap_err();
        assert_eq!(err.code, "NSHS2001");
        assert_eq!(err.line, 1);
        assert!(err.column > 1);
        assert!(!err.message.contains("alan.ns.read(42)"));
    }

    #[test]
    fn rejects_return_type_mismatch() {
        let err =
            checked_function(ScriptInput::PureFunction, "(x: number): string => x").unwrap_err();
        assert_eq!(err.code, "NSHS2001");
        assert_eq!(err.line, 1);
    }

    #[test]
    fn rejects_unauthorized_import() {
        let err = checked_function(
            ScriptInput::AsyncBody,
            "import fs from \"node:fs\";\nreturn 1;",
        )
        .unwrap_err();
        assert!(matches!(err.code, "NSHS0900" | "ALAN_SCRIPT_SHAPE"));
    }

    #[test]
    fn rejects_wrapper_escape() {
        let err =
            checked_function(ScriptInput::AsyncBody, "}); (() => 1); (async () => {").unwrap_err();
        assert_eq!(err.code, "ALAN_SCRIPT_SHAPE");
    }

    #[test]
    fn rejects_async_pure_function() {
        let err =
            checked_function(ScriptInput::PureFunction, "async (x: number) => x").unwrap_err();
        assert_eq!(err.code, "ALAN_SCRIPT_SHAPE");
    }

    #[test]
    fn compiles_typed_async_body() {
        let code = checked_function(
            ScriptInput::AsyncBody,
            "const s: string = await alan.ns.read(\"a.txt\");\nreturn s.length;",
        )
        .unwrap();
        assert!(code.contains("async"));
    }

    #[test]
    fn compiles_and_evaluates_pure_function() {
        let code = native::Pure::compile(
            ScriptInput::Command {input:Kind::List,output:Kind::List},
            r#"(xs: number[], call: (name: string, v: any) => any): number[] => xs.map(x => call("f", x))"#,
            Some(|name,s|{assert_eq!(name,"f");Some((s.parse::<i32>().ok()?*2).to_string())}),
        ).unwrap();
        let out = code
            .run(&serde_json::json!([1, 2, 3]), 8 << 20, 256 << 10, || None)
            .unwrap();
        assert_eq!(out, serde_json::json!([2, 4, 6]));
    }

    #[test]
    fn evaluates_checked_async_body() {
        let code = compile_async(
            r#"const s: string = await alan.ns.read("a.txt"); return s.length;"#,
            r#"let value = 0;
            async function start(): Promise<void> {
                const api:any={ns:{read:async () => "done"}};
                value = await __evaluate(api, {} as any, {});
            }
            start();
            export function result(): number {return value;}"#,
        )
        .unwrap();
        let mut vm = native::machine(Default::default(), 256 << 10).unwrap();
        vm.load(FILENAME, &code).unwrap();
        vm.run_jobs().unwrap();
        let result = vm.get_func::<(), f64>("result").unwrap();
        assert_eq!(result.call(&mut vm, ()).unwrap(), 4.0);
    }

    #[test]
    fn command_checks_its_declared_boundary() {
        let form = ScriptInput::Command {
            input: Kind::Int,
            output: Kind::Int,
        };
        checked_function(form, "x => x+1").unwrap();
        assert!(checked_function(form, "x => false").is_err());
        assert!(checked_function(form, "x => import('private')").is_err());
        let err = checked_function(ScriptInput::AsyncBody, "const k=1;\nreturn private_field;")
            .unwrap_err();
        assert_eq!(err.line, 2);
        assert!(!err.to_string().contains("private"));
    }

    #[test]
    fn compiles_alan_propose_in_async_body_and_rejects_non_object_argument() {
        let code = checked_function(
            ScriptInput::AsyncBody,
            r#"const ack = await alan.propose({ kind: "write_file", path: "a.txt", content: "ok" }); return ack.accepted;"#,
        )
        .unwrap();
        assert!(code.contains("alan.propose"));

        let err = checked_function(ScriptInput::AsyncBody, "await alan.propose(42);").unwrap_err();
        assert_eq!(err.code, "NSHS2001");
    }

    #[test]
    fn compiles_alan_llm_decide_and_mcp_call_read_only_and_rejects_bad_types() {
        let decide_ok = checked_function(
            ScriptInput::AsyncBody,
            r#"const d = await alan.llm.decide({ prompt: "classify", choices: ["bug", "docs"] }); return { c: d.choice, p: d.confidence, cal: d.calibration };"#,
        )
        .unwrap();
        assert!(decide_ok.contains("alan.llm.decide"));

        let mcp_ok = checked_function(
            ScriptInput::AsyncBody,
            r#"const r = await alan.mcp.callReadOnly("docs", "search", { q: "ap" }); const p = await alan.mcp.callReadOnly("docs", "ping"); return { r: r.isError, p: p.content };"#,
        )
        .unwrap();
        assert!(mcp_ok.contains("alan.mcp.callReadOnly"));

        for bad in [
            r#"await alan.llm.decide({ prompt: 42, choices: ["a", "b"] });"#,
            r#"await alan.llm.decide({ prompt: "hi", choices: "not-array" });"#,
            r#"await alan.mcp.callReadOnly(42, "search", {});"#,
            r#"await alan.mcp.callReadOnly("docs", 42, {});"#,
        ] {
            let err = checked_function(ScriptInput::AsyncBody, bad).unwrap_err();
            assert_eq!(err.code, "NSHS2001", "expected NSHS2001 for `{bad}`");
        }
    }
}
