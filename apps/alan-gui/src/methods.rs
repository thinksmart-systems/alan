//! Stateless document exchange. The caller owns source, examples and acceptance.
use crate::method::program::{Budget, LIMIT, Program};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields, tag = "op", rename_all = "snake_case")]
enum Request {
    Discover,
    Build {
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
        "rust":"If existing expressions cannot solve the task, give a named definition body {rust: source}. source is Rust 2024 defining fn apply(input: &str) -> String. Both strings are compact UTF-8 JSON of the declared kinds. std only, no Cargo, no imports or effects. Include a direct example for each Rust definition. Call via ordinary call, never inline. Test with build. Return the program source only.",
        "requests":["build(program,input) explicitly compiles Rust using rustup stable with wasm32-unknown-unknown on macOS. Runs examples and evaluates, returns the catalog and result. No install.","inspect(program)", "evaluate(program,input)",
            "propose(program,input,base,if_revision) compares the whole base revision and returns a portable candidate. No writes."],
        "program":{"definitions":{"name":{"input":"record","output":"bool","body":{"field":"ready"}}},
            "run":"name","examples":[{"run":"name","input":{"ready":true},"want":true}]},
        "kinds":["bool","text","int","list","record"],
        "syntax":"Every expression runs on its input. it and count are bare JSON strings. count takes the length of the current list. pipe passes each result to the next expression.",
        "expressions":["it","count",{"field":"key"},{"call":"name"},{"value":"literal JSON"},
            {"pipe":["expr","then expr"]},{"record":{"key":"expr"}},{"all":["bool expr"]},{"not":"bool expr"},
            {"eq":["expr","expr"]},{"gt":["expr","expr"]},{"map":"item expr"},{"filter":"item bool expr"},
            {"sort":"scalar item key, stable ascending"},{"group":"scalar item key, returns sorted [{key,items}]"}],
        "work":"list of records with unknown (bool), pending (int), state (text), project (text). Missing fields are errors. Use only supplied facts."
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
        Request::Build { mut program, input } => {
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
                   "remediation":"Check discover for the expression syntax and try again."})
        }
        Err(code) => json!({"error_code":code,"message":match code{
            "unbuilt"=>"Use build with this program and explicit input to compile Rust",
            "rust_example"=>"Add an example that calls each Rust definition directly",
            "rust_definition"=>"Use Rust only as the entire body of a named definition",
            "trap"=>"The Rust call trapped or exhausted its compute or memory budget",
            "artifact"|"imports"=>"Need a valid self-contained Rust module with no imports",
            "limit"=>"Request, graph, evaluation or output exceeds budget",
            "cycle"=>"A method calls itself through its dependencies",
            "missing_method"=>"Unknown method name",
            "missing_field"=>"Required field unavailable",
            "type"=>"Input or result has incompatible type",
            "example"=>"Retain and satisfy the examples",
            "stale"=>"Base revision changed",
            _=>"Invalid method document"
        },"remediation":"Inspect the base and its examples. Use discover for syntax and retry with a smaller explicit input."}),
    }
}
