//! Stateless document exchange. The caller owns source, examples and acceptance.
use super::program::{Budget, LIMIT, Program};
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
        "program":{"definitions":{"ready":{"input":"record","output":"bool","body":{"javascript":"x => x.ready"}}},
            "run":"ready","examples":[{"run":"ready","input":{"ready":true},"want":true}]},
        "kinds":["bool","text","int","list","record"],
        "javascript":"Offline Code Mode on macOS. Write a synchronous JS function expression. Only explicit values and safe integers. No alan, imports from disk, clock or randomness. Supply a direct example for every function. To reuse another definition include imports in the body as in composition. call(alias, value) invokes it synchronously.",
        "modules":"Optional map of aliases to independent programs on build. Import each alias to call its entry. Private names are qualified under the alias. Supply examples in each program.",
        "composition":{"javascript":"(xs, call) => xs.filter(x => call('test', x))","imports":{"test":"ready"}},
        "compatibility":"alan-method/1 expression trees are frozen. Preserve existing examples and use JavaScript or typed Rust for new definitions.",
        "inputs":"The input field on build, evaluate and propose is the value itself, matching the definition's declared input kind: bool, int, text, list (array) or record (object). No wrapper. Work rows use the shapes under work.",
        "work":{
            "rows":"Records projected from Monitor rows. state (text) is always present. unknown (bool) is present only when tracked Tool effects are available. pending (int) is present only when the request list is complete. project (text) is present only when the row belongs to a project stream. Missing optional fields are absent, not null. Use only supplied facts.",
            "fields":{
                "state":"text, always present",
                "unknown":"bool, optional: present only when tracked Tool effects are available",
                "pending":"int, optional: present only when the request list is complete",
                "project":"text, optional: present only when the row belongs to a project stream",
                "source":"text, present for built-in commands: External, Terminal or Managed"
            },
            "builtins":{
                "platform":"macOS",
                "commands":{
                    "Running filter":{"input":"record","output":"bool","uses":["state"]},
                    "External filter":{"input":"record","output":"bool","uses":["source"]},
                    "Activity label":{"input":"record","output":"text","uses":["state","source"]}
                }
            },
            "incomplete":"Regular commands, Monitor and Quick Open require recent tracked Tool effects for every row; if any row lacks effects they receive no input. Incomplete request lists omit pending. Built-in commands still receive fallback rows containing only state and source.",
            "shapes":{
                "record":"One record per row for Monitor and Quick Open priority tests and for saved commands. A record method returns a value per row for commands; Monitor and Quick Open require bool (true first).",
                "list":"An array of row records for list methods. List methods return one report value."
            },
            "outputs":"Record input with bool output is a priority/filter (true first). Record input with any other output is a per-row report for saved commands. List input returns one report value. Built-in commands return bool or short single-line text.",
            "reuse":"Reuse definitions with imports or modules instead of duplicating a per-tile behavior."
        }
    })
}

fn execute(bytes: &[u8]) -> Result<Value, &'static str> {
    if bytes.len() > LIMIT {
        return Err("limit");
    }
    let request: Request = serde_json::from_slice(bytes).map_err(|_| "format")?;
    let mut budget = Budget::new();
    let (program, input, prior) = match request {
        Request::Discover => return Ok(discover()),
        Request::Build {
            mut program,
            input,
            modules,
        } => {
            program.link(modules)?;
            if let Err(message) = program.build() {
                return Ok(
                    json!({"error_code":"build","message":message,"remediation":"Check Rust diagnostics, macOS sandbox and rustup stable wasm32-unknown-unknown."}),
                );
            }
            let catalog = program.check()?;
            let result = program.evaluate(&input, &mut budget)?;
            return Ok(
                json!({"catalog":catalog,"revision":program.revision()?,"result":result,"proposal":program}),
            );
        }
        Request::Inspect { program } => {
            return Ok(
                json!({"catalog":program.check()?,"revision":program.revision()?,"program":program}),
            );
        }
        Request::Evaluate { program, input } => (program, input, None),
        Request::Propose {
            program,
            input,
            base,
            if_revision,
        } => {
            if base.revision()? != if_revision {
                return Err("stale");
            }
            base.check()?;
            if !program.retains(&base) {
                return Err("example");
            }
            let before = base.evaluate(&input, &mut budget)?;
            (program, input, Some((before, if_revision)))
        }
    };
    program.check()?;
    let result = program.evaluate(&input, &mut budget)?;
    let mut reply = json!({"result":result,"revision":program.revision()?});
    if let Some((before, revision)) = prior {
        reply["before"] = before;
        reply["base_revision"] = json!(revision);
        reply["proposal"] = serde_json::to_value(program).map_err(|_| "format")?;
    }
    Ok(reply)
}

/// Read one bounded JSON request. No GUI initialization, private preferences or service calls.
pub fn methods(bytes: &[u8]) -> Value {
    match execute(bytes).and_then(|reply| {
        if reply.to_string().len() > LIMIT {
            Err("limit")
        } else {
            Ok(reply)
        }
    }) {
        Ok(reply) => reply,
        Err("format") => {
            let reason = serde_json::from_slice::<Request>(bytes)
                .err()
                .map(|e| e.to_string().chars().take(180).collect::<String>());
            json!({"error_code":"format","message":"Invalid method document","detail":reason,
                   "remediation":"Check discover for a function example and try again."})
        }
        Err(code) => json!({"error_code":code,"message":match code{
            "unbuilt"=>"Use build with this program and explicit input to compile Rust",
            "precision"=>"Use typed Rust for integers outside the safe JavaScript range",
            "javascript"=>"Check synchronous JavaScript, input shape and compute limits. Requires macOS confinement.",
            "js_example"=>"Include a direct example for every JavaScript function",
            "rust_example"=>"Add an example that calls each Rust definition directly",
            "rust_definition"=>"Use Rust only as the entire body of a named definition",
            "trap"=>"The Rust call trapped or exhausted its compute or memory budget",
            "artifact"|"imports"=>"Need a valid self-contained Rust module with no imports",
            "limit"=>"Request, graph, evaluation or output exceeds budget",
            "cycle"=>"A method calls itself through its dependencies",
            "collision"=>"Duplicate definition after linking. Use a distinct module alias",
            "missing_method"=>"Unknown method name",
            "missing_field"=>"Required field unavailable",
            "type"=>"Input or result has incompatible type",
            "example"=>"Retain and satisfy the examples",
            "stale"=>"Base revision changed",
            _=>"Invalid method document"
        },"remediation":"Inspect the base and its examples. Use discover for syntax and retry with a smaller explicit input."}),
    }
}
