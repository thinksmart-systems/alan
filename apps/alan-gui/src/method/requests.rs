//! Stateless document exchange. The caller owns source, examples and acceptance.
use super::program::{Budget, Failure, LIMIT, Program};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields, tag = "op", rename_all = "snake_case")]
enum Request {
    Discover,
    Build {
        #[serde(default)]
        modules: std::collections::BTreeMap<String, Program>,
        program: Program,
        input: Value,
    },
    Inspect {
        program: Program,
    },
    Evaluate {
        program: Program,
        input: Value,
    },
    Propose {
        program: Program,
        input: Value,
        base: Program,
        if_revision: String,
    },
}

pub(crate) fn discover() -> Value {
    json!({
        "language":"alan-method/1", "effect":"pure", "max_bytes":LIMIT,
        "authoring":"Return only the program object, with top-level keys definitions, run and examples. Omit the surrounding API manual and any wrapper.",
        "rust":"Use a named body {rust_fn: source} for typed Rust 2024. Define fn apply(xs: Vec<i64>) -> i64 or another combination of i64, String, bool, Vec<T> or Value (Bool, Int, Text, List, Record). Values cross directly. std only, no Cargo, imports or effects. Include a direct example for each Rust function and test with build. Old {rust: source} reads and writes JSON strings.",
        "requests":["build(program,input) explicitly compiles Rust using rustup stable with wasm32-unknown-unknown on macOS. Runs examples and evaluates, returns the catalog and result. No install.","inspect(program)", "evaluate(program,input)",
            "propose(program,input,base,if_revision) compares the whole base revision and returns a portable candidate. No writes."],
        "program":{"definitions":{"ready":{"input":"record","output":"bool","body":{"typescript":"(x: {ready: boolean}): boolean => x.ready"}}},
            "run":"ready","examples":[{"run":"ready","input":{"ready":true},"want":true}]},
        "kinds":["bool","text","int","list","record"],
        "typescript":"Offline Code Mode on macOS. Write a synchronous TypeScript function expression. Declared input and output kinds supply context. Annotate record fields and list elements for precise checks. Only explicit values and safe integers. No alan, imports from disk, clock or randomness. Supply a direct example for every function. To reuse another definition include imports in the body as in composition. call(alias, value) invokes it synchronously.",
        "modules":"Optional map of aliases to independent programs on build. Import each alias to call its entry. Private names are qualified under the alias. Supply examples in each program.",
        "composition":{"typescript":"(xs, call) => xs.filter(x => call('test', x))","imports":{"test":"ready"}},
        "compatibility":"alan-method/1 expression trees are frozen. Preserve existing examples and use TypeScript or typed Rust for new definitions.",
        "inputs":"The input field on build, evaluate and propose is the value itself, matching the definition's declared input kind: bool, int, text, list (array) or record (object). No wrapper. Work rows use the shapes under work_contract.",
        "work":"list of records with state (text), unknown (bool, optional), pending (int, optional), project (text, optional), source (text, built-in commands only). Missing optional fields are absent, not null. Use only supplied facts. See work_contract for shapes and outputs.",
        "work_contract":{
            "fields":{
                "state":"text, always present",
                "unknown":"bool, optional: present only when tracked Tool effects are available",
                "pending":"int, optional: present only when the request list is complete",
                "project":"text, optional: present only when the row belongs to a project stream",
                "source":"text, present for built-in commands: External, Terminal or Managed"
            },
            "shapes":{
                "record":"One record per row. Monitor and Quick Open require bool output (true first). Saved commands, including built-in commands, return one value per row as a report.",
                "list":"An array of row records. List methods return one report value."
            },
            "outputs":{
                "monitor_and_quick_open":"Record input with bool output is a priority/filter (true first).",
                "saved_commands":"Record input returns a per-row report for any declared output type, including bool. List input returns one report value.",
                "builtins":"Built-in commands are saved commands with record input and bool or text output. Text labels must be non-blank, at most 160 bytes, and contain no control characters."
            },
            "incomplete":"Regular commands, Monitor and Quick Open require recent tracked Tool effects for every row; if any row lacks effects they receive no input. Incomplete request lists omit pending. Built-in commands still receive fallback rows containing only state and source.",
            "reuse":"Reuse definitions with imports or modules instead of duplicating a per-tile behavior."
        }
    })
}

fn execute(bytes: &[u8]) -> Result<Value, Failure> {
    if bytes.len() > LIMIT {
        return Err(Failure::new("limit", "request"));
    }
    let request: Request =
        serde_json::from_slice(bytes).map_err(|_| Failure::new("format", "request"))?;
    let mut budget = Budget::new();
    let (program, input, prior) = match request {
        Request::Discover => return Ok(discover()),
        Request::Build {
            mut program,
            input,
            modules,
        } => {
            program
                .link(modules)
                .map_err(|code| Failure::new(code, "graph"))?;
            if let Err(f) = program.building() {
                let message = if f.safe {
                    f.message
                } else {
                    "Rust build failed".to_owned()
                };
                let mut reply = json!({
                    "error_code":"build",
                    "message":message,
                    "failure":"build",
                    "remediation":"Check Rust diagnostics, macOS sandbox and rustup stable wasm32-unknown-unknown."
                });
                if let Some(definition) = f.definition {
                    reply["definition"] = json!(definition);
                }
                return Ok(reply);
            }
            let catalog = program.checking()?;
            let result = program.evaluating(&input, &mut budget)?;
            return Ok(
                json!({"catalog":catalog,"revision":program.revision().map_err(|code| Failure::new(code, "definition"))?,"result":result,"proposal":program}),
            );
        }
        Request::Inspect { program } => {
            return Ok(
                json!({"catalog":program.checking()?,"revision":program.revision().map_err(|code| Failure::new(code, "definition"))?,"program":program}),
            );
        }
        Request::Evaluate { program, input } => (program, input, None),
        Request::Propose {
            program,
            input,
            base,
            if_revision,
        } => {
            if base
                .revision()
                .map_err(|code| Failure::new(code, "definition"))?
                != if_revision
            {
                return Err(Failure::new("stale", "request"));
            }
            base.checking()?;
            if !program.retains(&base) {
                return Err(Failure::new("example", "example"));
            }
            let before = base.evaluating(&input, &mut budget)?;
            (program, input, Some((before, if_revision)))
        }
    };
    program.checking()?;
    let result = program.evaluating(&input, &mut budget)?;
    let mut reply = json!({"result":result,"revision":program.revision().map_err(|code| Failure::new(code, "definition"))?});
    if let Some((before, revision)) = prior {
        reply["before"] = before;
        reply["base_revision"] = json!(revision);
        reply["proposal"] =
            serde_json::to_value(program).map_err(|_| Failure::new("format", "request"))?;
    }
    Ok(reply)
}

fn message(code: &'static str) -> &'static str {
    match code {
        "unbuilt" => "Use build with this program and explicit input to compile Rust",
        "precision" => "Use typed Rust for integers outside the safe integer range",
        "typescript" => {
            "Check synchronous TypeScript, input shape and compute limits. Requires macOS confinement."
        }
        "ts_example" => "Include a direct example for every TypeScript function",
        "rust_example" => "Add an example that calls each Rust definition directly",
        "rust_definition" => "Use Rust only as the entire body of a named definition",
        "trap" => "The Rust call trapped or exhausted its compute or memory budget",
        "artifact" | "imports" => "Need a valid self-contained Rust module with no imports",
        "limit" => "Request, graph, evaluation or output exceeds budget",
        "cycle" => "A method calls itself through its dependencies",
        "collision" => "Duplicate definition after linking. Use a distinct module alias",
        "missing_method" => "Unknown method name",
        "missing_field" => "Required field unavailable",
        "type" => "Input or result has incompatible type",
        "example" => "Retain and satisfy the examples",
        "stale" => "Base revision changed",
        _ => "Invalid method document",
    }
}

/// Read one bounded JSON request. No GUI initialization, private preferences or service calls.
pub fn methods(bytes: &[u8]) -> Value {
    match execute(bytes).and_then(|reply| {
        if reply.to_string().len() > LIMIT {
            Err(Failure::new("limit", "request"))
        } else {
            Ok(reply)
        }
    }) {
        Ok(reply) => reply,
        Err(f) if f.code == "format" => {
            json!({"error_code":"format","message":"Invalid method document",
                   "failure":f.failure,
                   "remediation":"Use discover for an example. For legacy scripts, check the function as TypeScript and use the typescript body field."})
        }
        Err(f) => {
            let mut reply = json!({
                "error_code":f.code,
                "message":message(f.code),
                "failure":f.failure,
                "remediation":"Inspect the base and its examples. Use discover for syntax and retry with a smaller explicit input."
            });
            if let Some(definition) = f.definition {
                reply["definition"] = json!(definition);
            }
            if let Some((line, column)) = f.position {
                reply["line"] = json!(line);
                reply["column"] = json!(column);
            }
            if let Some(example) = f.example {
                // Zero-based index into the program's examples.
                reply["example"] = json!(example);
            }
            reply
        }
    }
}
