//! Stateless document exchange. The caller owns source, examples and acceptance.
use super::program::{Budget, BuildFailure, Failure, LIMIT, Program};
use serde::Deserialize;
use serde_json::{Value, json};

const MAX_BATCH: usize = 32;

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
        input: Option<Value>,
        #[serde(default)]
        inputs: Vec<Value>,
    },
    Propose {
        program: Program,
        input: Option<Value>,
        #[serde(default)]
        inputs: Vec<Value>,
        base: Program,
        if_revision: String,
    },
}

pub(crate) fn discover() -> Value {
    let program = json!({"definitions":{"ready":{"input":"record","output":"bool","body":{"typescript":"(x: Record<string, any>): boolean => x.ready === true"}}},
            "run":"ready","examples":[{"run":"ready","input":{"ready":true},"want":true}]});
    let composition = json!({"typescript":"(xs, call) => xs.filter(x => call('test', x))","imports":{"test":"ready"}});
    json!({
        "language":"alan-method/1", "effect":"pure", "max_bytes":LIMIT,
        "authoring":"For a build call use example_request. Input is one argument to the function named by program.run. For a standalone program return only definitions, run and examples.",
        "rust":"Use a named body {rust_fn: source} for typed Rust 2024. Define fn apply(xs: Vec<i64>) -> i64 or another combination of i64, String, bool, Vec<T> or Value (Bool, Int, Text, List, Record). Values cross directly. std only, no Cargo, imports or effects. Include a direct example for each Rust function and test with build. Old {rust: source} reads and writes JSON strings.",
        "requests":["build(program,input) explicitly compiles Rust using rustup stable with wasm32-unknown-unknown on macOS. Runs examples and evaluates, returns the catalog and result. No install.","inspect(program)", "evaluate(program,input?,inputs?)",
            "propose(program,base,if_revision,input?,inputs?) compares the whole base revision on input and optional batch counterexamples and returns a portable candidate. No writes."],
        "program":program,
        "kinds":["bool","text","int","list","record"],
        "typescript":"Offline Code Mode on macOS. Write a synchronous TypeScript function expression. Declared input and output kinds supply context. For a record, infer the parameter or use Record<string, any>. Check optional fields inside the function. A parameter requiring a specific field cannot accept every record. Only explicit values and safe integers. No alan, imports from disk, clock or randomness. Supply a direct example for every function. To reuse another definition include imports in the body as in composition. Declare call as the second parameter, as in (x, call) => call(\"helper\", x). It is not global.",
        "modules":"Optional map of aliases to independent programs on build. Import each alias to call its entry. Private names are qualified under the alias. Supply examples in each program.",
        "composition":composition,
        "example_request":{"op":"build","program":{
            "definitions":{"ready":program["definitions"]["ready"],
                "selected":{"input":"list","output":"list","body":composition}},
            "run":"selected","examples":[program["examples"][0],
                {"run":"selected","input":[{},{"ready":true}],"want":[{"ready":true}]}]},
            "input":[{"ready":false},{"ready":true}]},
        "compatibility":"alan-method/1 expression trees are frozen. Preserve existing examples and use TypeScript or typed Rust for new definitions.",
        "inputs":"A build evaluates program.examples automatically, then passes input once to the entry. Supply one value of the declared kind. A list such as [1,2] is one argument. Put additional cases in program.examples or make a separate call. Work rows use the shapes under work_contract.",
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

fn build_error(f: BuildFailure) -> Value {
    let msg = if f.safe {
        f.message
    } else {
        "Rust build failed".into()
    };
    let rem = if f.entry_mismatch && f.typed {
        "Define top-level `fn apply(x: T) -> R` matching declared kinds (bool, i64, String, Vec<T>, Value). Keep the entry name in program.definitions; Rust entry is always `apply`."
    } else if f.entry_mismatch {
        "Define top-level `fn apply(input: &str) -> String` in the Rust body."
    } else if f.rustc_code.is_some() || f.position.is_some() {
        "Fix the Rust compile error at the reported line and column (std only, no Cargo/host I/O; entry is `fn apply`)."
    } else {
        "Check Rust diagnostics, macOS sandbox and rustup stable wasm32-unknown-unknown."
    };
    let mut r = json!({"error_code":"build","message":msg,"failure":"build","remediation":rem});
    if let Some(d) = f.definition {
        r["definition"] = json!(d);
    }
    if let Some(c) = f.rustc_code {
        r["rustc_code"] = json!(c);
    }
    if let Some((l, c)) = f.position {
        r["line"] = json!(l);
        r["column"] = json!(c);
    }
    r
}

fn eval_batch(p: &Program, xs: &[Value], b: &mut Budget) -> Result<Vec<Value>, Failure> {
    xs.iter()
        .enumerate()
        .map(|(i, x)| p.evaluating(x, b).map_err(|f| f.in_case(i)))
        .collect()
}

fn execute(bytes: &[u8]) -> Result<Value, Failure> {
    if bytes.len() > LIMIT {
        return Err(Failure::new("limit", "request"));
    }
    let request: Request =
        serde_json::from_slice(bytes).map_err(|_| Failure::new("format", "request"))?;
    let mut budget = Budget::new();
    let (program, input, inputs, prior) = match request {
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
                return Ok(build_error(f));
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
        Request::Evaluate {
            program,
            input,
            inputs,
        } => (program, input, inputs, None),
        Request::Propose {
            mut program,
            input,
            inputs,
            mut base,
            if_revision,
        } => {
            if input.is_none() && inputs.is_empty() {
                return Err(Failure::new("format", "request"));
            }
            if inputs.len() > MAX_BATCH {
                return Err(Failure::new("limit", "request"));
            }
            if base.revision().map_err(|c| Failure::new(c, "definition"))? != if_revision {
                return Err(Failure::new("stale", "request"));
            }
            if !program.retains(&base) {
                return Err(Failure::new("example", "example"));
            }
            if base.sources().next().is_some() {
                if let Err(f) = base.building() {
                    return Ok(build_error(f));
                }
                program.reuse_builds_from(&base);
            }
            if program.sources().next().is_some()
                && let Err(f) = program.building()
            {
                return Ok(build_error(f));
            }
            base.checking()?;
            let b1 = input
                .as_ref()
                .map(|x| base.evaluating(x, &mut budget))
                .transpose()?;
            let bn = (!inputs.is_empty())
                .then(|| eval_batch(&base, &inputs, &mut budget))
                .transpose()?;
            (program, input, inputs, Some((b1, bn, if_revision)))
        }
    };
    if input.is_none() && inputs.is_empty() {
        return Err(Failure::new("format", "request"));
    }
    if inputs.len() > MAX_BATCH {
        return Err(Failure::new("limit", "request"));
    }
    program.checking()?;
    let rev = program
        .revision()
        .map_err(|c| Failure::new(c, "definition"))?;
    let mut reply = json!({"revision": rev});
    if let Some(x) = input {
        reply["result"] = program.evaluating(&x, &mut budget)?;
    }
    let an = (!inputs.is_empty())
        .then(|| eval_batch(&program, &inputs, &mut budget))
        .transpose()?;
    if let Some((b1, bn, revision)) = prior {
        if let Some(b) = b1 {
            reply["before"] = b;
        }
        if let (Some(bs), Some(as_)) = (bn, an) {
            let changed = bs.iter().zip(&as_).filter(|(b, a)| b != a).count();
            let cmp = bs
                .into_iter()
                .zip(as_)
                .map(|(b, a)| json!({"before":b,"after":a,"changed":b!=a}))
                .collect();
            reply["comparisons"] = Value::Array(cmp);
            reply["changed_count"] = json!(changed);
        }
        reply["base_revision"] = json!(revision);
        reply["proposal"] =
            serde_json::to_value(program).map_err(|_| Failure::new("format", "request"))?;
    } else if let Some(results) = an {
        reply["results"] = Value::Array(results);
    }
    Ok(reply)
}

fn message(code: &'static str) -> &'static str {
    match code {
        "unbuilt" => "Use build with this program and explicit input to compile Rust",
        "precision" => "Use typed Rust for integers outside the safe integer range",
        "typescript" => {
            "Check the synchronous function against the declared input and output. Use (x, call) for imports. Requires macOS confinement."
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
            if let Some((boundary, expected, received)) = f.mismatch {
                reply["boundary"] = json!(boundary);
                reply["expected_kind"] = json!(expected);
                reply["received_kind"] = json!(received);
                reply["remediation"] = json!(match boundary {
                    "output" =>
                        "Return a value of the declared output kind from the named definition.",
                    _ =>
                        "Pass one argument of the expected kind to the named definition. Keep definitions, run and examples in program. Put additional cases in program.examples.",
                });
            } else if matches!(f.code, "ts_example" | "rust_example") {
                reply["remediation"] = json!(
                    "Add {run,input,want} to program.examples with run set to the named definition. Keep the other examples. Calling a helper indirectly does not test it in isolation."
                );
            } else if f.code == "missing_method" {
                reply["remediation"] = json!(
                    "Check run names and body.imports. Each alias maps to a named definition or module. See example_request in discover."
                );
            } else if f.code == "typescript" {
                reply["remediation"] = json!(
                    "Check the named function, argument kinds and imports. See typescript and example_request in discover."
                );
            } else if f.example.is_none() && f.code == "type" {
                reply["remediation"] = json!(
                    "Pass one input matching the entry. Put additional cases in program.examples. A nested list is one value."
                );
            }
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
            if let Some(case) = f.case {
                reply["case"] = json!(case);
            }
            reply
        }
    }
}
