//! Diagnostics name the failing definition and example without exposing data.
use personal_method_command::methods;
use serde_json::{Value, json};

fn call(request: Value) -> Value {
    methods(request.to_string().as_bytes())
}

#[test]
fn a_nested_helper_failure_names_the_helper_and_example_without_inputs() {
    let reply = call(json!({"op":"inspect","program":{
        "run":"outer",
        "definitions":{
            "outer":{"input":"record","output":"text","body":{"pipe":[{"field":"x"},{"call":"inner"}]}},
            "inner":{"input":"text","output":"text","body":"it"}
        },
        "examples":[{"run":"outer","input":{"x":987654321},"want":"ok"}]
    }}));
    assert_eq!(reply["error_code"], "type");
    assert_eq!(reply["failure"], "type");
    assert_eq!(reply["definition"], "inner");
    assert_eq!(reply["example"], 0);
    let text = reply.to_string();
    assert!(!text.contains("987654321"));
    assert!(!text.contains("ok"));
}

#[test]
fn a_static_type_failure_names_the_definition_without_an_example() {
    let reply = call(json!({"op":"inspect","program":{
        "run":"outer",
        "definitions":{
            "outer":{"input":"int","output":"text","body":{"pipe":[{"call":"inner"}]}},
            "inner":{"input":"text","output":"text","body":"it"}
        },
        "examples":[{"run":"outer","input":1,"want":"x"}]
    }}));
    assert_eq!(reply["error_code"], "type");
    assert_eq!(reply["failure"], "type");
    assert_eq!(reply["definition"], "outer");
    assert!(reply.get("example").is_none());
}

#[test]
fn an_example_mismatch_names_the_definition_and_index_without_values() {
    let reply = call(json!({"op":"inspect","program":{
        "run":"id",
        "definitions":{"id":{"input":"int","output":"int","body":"it"}},
        "examples":[{"run":"id","input":7,"want":8}]
    }}));
    assert_eq!(reply["error_code"], "example");
    assert_eq!(reply["failure"], "example");
    assert_eq!(reply["definition"], "id");
    assert_eq!(reply["example"], 0);
    let text = reply.to_string();
    assert!(!text.contains('7'));
    assert!(!text.contains('8'));
}

#[test]
fn exhausted_work_budget_is_distinct_from_a_type_failure() {
    let text = "a".repeat(1000);
    let input = Value::Array(vec![json!(1); 3000]);
    let reply = call(json!({"op":"inspect","program":{
        "run":"many",
        "definitions":{
            "many":{"input":"list","output":"list","body":{"map":{"record":{"k":{"value":text}}}}}
        },
        "examples":[{"run":"many","input":input,"want":[]}]
    }}));
    assert_eq!(reply["error_code"], "limit");
    assert_eq!(reply["failure"], "budget");
    assert_eq!(reply["definition"], "many");
    assert_eq!(reply["example"], 0);
}

#[test]
fn a_rust_build_failure_is_distinct_and_keeps_its_message() {
    let source = |n: &str| json!({"input":"int","output":"int","body":{"rust_fn":format!("fn apply(x: i64) -> i64 {{ x + {n} }}")}});
    let reply = call(json!({"op":"build","input":1,"program":{
        "run":"a",
        "definitions":{
            "a":source("1"),"b":source("2"),"c":source("3"),"d":source("4"),"e":source("5")
        },
        "examples":[{"run":"a","input":1,"want":2}]
    }}));
    assert_eq!(reply["error_code"], "build");
    assert_eq!(reply["failure"], "build");
    assert_eq!(reply["message"], "At most four distinct Rust sources");
    assert!(reply.get("definition").is_none());
}

#[test]
fn a_malformed_type_does_not_echo_the_private_string() {
    let reply = call(json!({"op":"inspect","program":{
        "run":"a",
        "definitions":{"a":{"input":"PRIVATE_STRING","output":"int","body":"it"}},
        "examples":[]
    }}));
    assert_eq!(reply["error_code"], "format");
    assert_eq!(reply["message"], "Invalid method document");
    assert!(reply.get("detail").is_none());
    let text = reply.to_string();
    assert!(!text.contains("PRIVATE_STRING"));
}

#[test]
fn a_rust_compile_failure_does_not_echo_source_or_compiler_output() {
    let reply = call(json!({"op":"build","input":1,"program":{
        "run":"leak",
        "definitions":{"leak":{"input":"int","output":"int","body":{
            "rust_fn":"fn apply(x: i64) -> i64 { let secret = \"PRIVATE_STRING\"; x + missing }"
        }}},
        "examples":[{"run":"leak","input":1,"want":2}]
    }}));
    assert_eq!(reply["error_code"], "build");
    assert_eq!(reply["failure"], "build");
    assert_eq!(reply["definition"], "leak");
    let text = reply.to_string();
    assert!(!text.contains("PRIVATE_STRING"));
    assert!(!text.contains("missing"));
    assert!(!text.contains("fn apply"));
}
