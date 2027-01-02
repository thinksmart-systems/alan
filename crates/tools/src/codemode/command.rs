//! Explicit `keep_command` opt-in: turn one successful pure project-file run
//! into a portable, already checked command proposal. Nothing is installed,
//! saved or endorsed; the caller reviews the returned proposal.

use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::limits::{CodemodeErrorCode, CodemodeLimits};
use super::precise;

/// Entry name of the proposed command. Fixed so no path or file name is echoed.
const ENTRY: &str = "run";

/// The method library's declared value kinds. Values outside them (null, floats,
/// unsafe integers) cannot cross a portable command boundary.
fn kind_of(value: &Value) -> Option<&'static str> {
    match value {
        Value::Bool(_) => Some("bool"),
        Value::Number(n) if n.as_i64().is_some() => Some("int"),
        Value::String(_) => Some("text"),
        Value::Object(_) => Some("record"),
        Value::Array(_) => Some("list"),
        _ => None,
    }
}

fn refuse(message: impl Into<String>) -> (CodemodeErrorCode, String) {
    (CodemodeErrorCode::InvalidArgs, message.into())
}

/// Build the existing `check_command` build request from the exact source
/// bytes, input and measured output of this run. Refuses anything that cannot
/// be a portable command boundary.
pub(super) fn request(
    source: &str,
    input: &Value,
    output: &Value,
    truncated: bool,
) -> Result<Value, (CodemodeErrorCode, String)> {
    if truncated {
        return Err(refuse(
            "codemode `keep_command` needs an untruncated result within max_output_bytes",
        ));
    }
    let (Some(input_kind), Some(output_kind)) = (kind_of(input), kind_of(output)) else {
        return Err(refuse(
            "codemode `keep_command` needs a bool, int, text, list or record result",
        ));
    };
    if !precise(input) || !precise(output) {
        return Err(refuse("codemode `keep_command` needs safe integers"));
    }
    let mut definitions = Map::new();
    definitions.insert(
        ENTRY.to_string(),
        json!({
            "input": input_kind,
            "output": output_kind,
            "body": {"typescript": source},
        }),
    );
    Ok(json!({
        "op": "build",
        "program": {
            "definitions": definitions,
            "run": ENTRY,
            "examples": [{"run": ENTRY, "input": input, "want": output}],
        },
        "input": input,
    }))
}

/// Shape the verified build reply as the existing proposal plus the observed
/// example and verification outcome. Never an endorsement.
#[cfg(any(target_os = "macos", test))]
pub(super) fn outcome(
    reply: Value,
    input: &Value,
    output: &Value,
    max_output_bytes: usize,
) -> Result<Value, (CodemodeErrorCode, String)> {
    if let Some(code) = reply.get("error_code").and_then(Value::as_str) {
        let reason = reply
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("command check failed");
        return Err(refuse(format!("command check failed ({code}): {reason}")));
    }
    let Some(proposal) = reply.get("proposal").cloned() else {
        return Err(refuse("command check returned no proposal"));
    };
    let command = json!({
        "proposal": proposal,
        "example": {"run": ENTRY, "input": input, "want": output},
        "verification": {
            "catalog": reply.get("catalog").cloned().unwrap_or(Value::Null),
            "revision": reply.get("revision").cloned().unwrap_or(Value::Null),
            "result": reply.get("result").cloned().unwrap_or(Value::Null),
        },
        "review": "The example and input passed. Nothing is installed or saved. Test a different input with check_command using this same program. Summarize the result. The desktop can review the proposal from this Action.",
    });
    if serde_json::to_vec(&command).map_or(usize::MAX, |bytes| bytes.len()) > max_output_bytes {
        return Err(refuse(format!(
            "command proposal exceeds the {max_output_bytes} byte output limit. Raise max_output_bytes."
        )));
    }
    if serde_json::to_vec(&(output, &command)).map_or(usize::MAX, |bytes| bytes.len())
        > max_output_bytes
    {
        return Err(refuse(format!(
            "command proposal and result together exceed the {max_output_bytes} byte output limit. Raise max_output_bytes."
        )));
    }
    Ok(command)
}

/// Run the existing `check_command` build path on this run's exact source,
/// input and measured output, respecting cancellation and the run deadline.
pub(super) async fn keep(
    source: &str,
    input: &Value,
    output: &Value,
    truncated: bool,
    limits: CodemodeLimits,
    cancel: &CancellationToken,
    deadline: tokio::time::Instant,
) -> Result<Value, (CodemodeErrorCode, String)> {
    let request = request(source, input, output, truncated)?;
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (request, limits, cancel, deadline);
        Err(refuse(
            "codemode `keep_command` requires macOS command checking",
        ))
    }
    #[cfg(target_os = "macos")]
    {
        let bytes = serde_json::to_vec(&request)
            .map_err(|_| refuse("command request could not be serialized"))?;
        if bytes.len() > personal_method_command::LIMIT {
            return Err(refuse(format!(
                "command exceeds the {} byte command size limit",
                personal_method_command::LIMIT
            )));
        }
        let reply = tokio::select! {
            () = cancel.cancelled() => {
                return Err((
                    CodemodeErrorCode::Cancelled,
                    "codemode execution cancelled".to_string(),
                ));
            }
            result = tokio::time::timeout_at(deadline, crate::method_command::run(bytes)) => match result {
                Ok(Ok(reply)) => reply,
                Ok(Err(_)) => return Err(refuse("command check unavailable")),
                Err(_) => {
                    return Err((
                        CodemodeErrorCode::Timeout,
                        format!("command check exceeded {}ms timeout", limits.timeout_ms),
                    ));
                }
            }
        };
        outcome(reply, input, output, limits.max_output_bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOTAL: &str = "(xs: number[]): number => xs.reduce((a, b) => a + b, 0)";

    #[test]
    fn request_reuses_the_exact_source_input_and_measured_output() {
        let request = request(TOTAL, &json!([2, 4, 6]), &json!(12), false).expect("eligible run");
        assert_eq!(request["op"], "build");
        assert_eq!(request["program"]["run"], ENTRY);
        assert_eq!(request["program"]["definitions"][ENTRY]["input"], "list");
        assert_eq!(request["program"]["definitions"][ENTRY]["output"], "int");
        assert_eq!(
            request["program"]["definitions"][ENTRY]["body"]["typescript"],
            TOTAL
        );
        assert_eq!(
            request["program"]["examples"],
            json!([{"run": ENTRY, "input": [2, 4, 6], "want": 12}])
        );
        assert_eq!(request["input"], json!([2, 4, 6]));
    }

    #[test]
    fn request_refuses_truncated_and_unrepresentable_runs_without_echoing_source() {
        for (input, output, truncated) in [
            (json!(null), json!(null), false),
            (json!(1), json!(1.5), false),
            (json!(1), json!(9007199254740992i64), false),
            (json!(1), json!(1), true),
        ] {
            let err = request(TOTAL, &input, &output, truncated).expect_err("must refuse");
            assert_eq!(err.0, CodemodeErrorCode::InvalidArgs, "{input} -> {output}");
            assert!(
                !err.1.contains("reduce"),
                "refusal must not echo source: {}",
                err.1
            );
        }
    }

    #[test]
    fn proposal_embeds_source_so_a_later_file_edit_does_not_change_it() {
        let kept = request(TOTAL, &json!([2, 4, 6]), &json!(12), false).expect("eligible run");
        let edited = "(xs: number[]): number => xs.length";
        let later = request(edited, &json!([2, 4, 6]), &json!(3), false).expect("eligible run");
        assert_eq!(
            kept["program"]["definitions"][ENTRY]["body"]["typescript"], TOTAL,
            "the kept proposal carries the exact source bytes, not a path"
        );
        assert_ne!(
            kept["program"]["definitions"][ENTRY]["body"],
            later["program"]["definitions"][ENTRY]["body"]
        );
        let other = request(TOTAL, &json!([1, 1]), &json!(2), false).expect("eligible run");
        assert_eq!(
            other["program"]["definitions"][ENTRY]["body"],
            kept["program"]["definitions"][ENTRY]["body"]
        );
        assert_eq!(other["program"]["examples"][0]["input"], json!([1, 1]));
    }

    #[test]
    fn outcome_returns_the_proposal_example_and_verification_without_endorsing() {
        let reply = json!({
            "catalog": "alan",
            "revision": "abc",
            "result": {"ok": true},
            "proposal": {"definitions": {"run": {"body": {"typescript": TOTAL}}}, "run": ENTRY},
        });
        let command = outcome(reply, &json!([2, 4, 6]), &json!(12), 16384).expect("verified");
        assert_eq!(command["proposal"]["run"], ENTRY);
        assert_eq!(
            command["example"],
            json!({"run": ENTRY, "input": [2, 4, 6], "want": 12})
        );
        assert_eq!(command["verification"]["catalog"], "alan");
        assert_eq!(command["verification"]["revision"], "abc");
        assert_eq!(command["verification"]["result"], json!({"ok": true}));
        assert!(
            command["review"]
                .as_str()
                .is_some_and(|review| review.contains("Nothing is installed or saved")),
            "{command}"
        );
    }

    #[test]
    fn outcome_refuses_failed_checks_and_oversized_proposals() {
        let failed = json!({
            "error_code": "example",
            "message": "Retain and satisfy the examples",
            "failure": "example",
            "remediation": "Inspect the base and its examples. Use discover for syntax and retry with a smaller explicit input."
        });
        let err = outcome(failed, &json!(1), &json!(1), 16384).expect_err("failed check");
        assert_eq!(err.0, CodemodeErrorCode::InvalidArgs);
        assert!(err.1.contains("example"), "{}", err.1);
        assert!(
            err.1.contains("Retain and satisfy the examples"),
            "{}",
            err.1
        );

        let reply = json!({"proposal": {"definitions": {"run": {"body": {"typescript": "x".repeat(4096)}}}}});
        let err = outcome(reply, &json!(1), &json!(1), 1024).expect_err("over budget");
        assert_eq!(err.0, CodemodeErrorCode::InvalidArgs);
        assert!(err.1.contains("1024"), "{}", err.1);
    }

    #[test]
    fn outcome_keeps_user_data_keys_distinct_from_error_metadata() {
        let input = json!({"error_code": "user-in", "remediation": "user-in"});
        let output = json!({"error_code": "user-out", "remediation": "user-out"});
        let reply = json!({
            "catalog": "alan",
            "revision": "abc",
            "result": output,
            "proposal": {"definitions": {"run": {"body": {"typescript": TOTAL}}}, "run": ENTRY},
        });
        let command = outcome(reply, &input, &output, 16384).expect("verified");
        assert_eq!(command["example"]["input"], input);
        assert_eq!(command["example"]["want"], output);
        assert_eq!(command["verification"]["result"], output);
    }

    #[test]
    fn outcome_refuses_when_result_and_command_fit_individually_but_not_together() {
        let output = json!("x".repeat(600));
        let reply = json!({"proposal": {"definitions": {"run": {"body": {"typescript": "y"}}}}});
        let command = outcome(reply.clone(), &json!(1), &output, 100_000).expect("fits large");
        let command_bytes = serde_json::to_vec(&command).expect("serialize").len();
        let output_bytes = serde_json::to_vec(&output).expect("serialize").len();
        let limit = command_bytes + output_bytes / 2;
        assert!(command_bytes <= limit);
        assert!(command_bytes + output_bytes > limit);
        let err = outcome(reply, &json!(1), &output, limit).expect_err("combined over budget");
        assert_eq!(err.0, CodemodeErrorCode::InvalidArgs);
        assert!(err.1.contains(&limit.to_string()), "{}", err.1);
    }
}
