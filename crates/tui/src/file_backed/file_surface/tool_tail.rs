//! Bounded live tail rows for a running Tool's streamed output.

use alan_agent_protocol::ToolResultPresentation;
use serde_json::Value;

const LIVE_TOOL_TAIL_LINES: usize = 4;

pub(super) fn extract_running_tool_tail(metadata: Option<&Value>, output: &str) -> Vec<String> {
    let raw = metadata
        .and_then(|v| v.get("presentation"))
        .and_then(|v| serde_json::from_value::<ToolResultPresentation>(v.clone()).ok())
        .and_then(|pres| match pres {
            ToolResultPresentation::Command { stdout, stderr, .. } => {
                let mut combined = String::new();
                if !stdout.is_empty() {
                    combined.push_str(&stdout);
                }
                if !stderr.is_empty() {
                    if !combined.is_empty() && !combined.ends_with('\n') {
                        combined.push('\n');
                    }
                    combined.push_str(&stderr);
                }
                (!combined.is_empty()).then_some(combined)
            }
            ToolResultPresentation::PlainText { body } if !body.is_empty() => Some(body),
            _ => None,
        })
        .or_else(|| {
            metadata
                .and_then(|v| v.get("result_preview"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string)
        })
        .or_else(|| (!output.trim().is_empty()).then(|| output.to_string()));

    let Some(raw) = raw else {
        return Vec::new();
    };
    let non_empty: Vec<String> = raw
        .lines()
        .map(|line| crate::history::clean_text(final_progress_frame(line)))
        .filter(|line| !line.trim().is_empty())
        .collect();
    let start = non_empty.len().saturating_sub(LIVE_TOOL_TAIL_LINES);
    non_empty[start..].to_vec()
}

/// Carriage-return progress output (cargo, npm) redraws one row in place; keep
/// only the text after the last `\r` instead of concatenating every frame.
fn final_progress_frame(line: &str) -> &str {
    let line = line.trim_end_matches('\r');
    line.rsplit('\r').next().unwrap_or(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn carriage_return_progress_keeps_final_frame_and_caps_rows() {
        let output = "Compiling a\rCompiling b\rCompiling c\r\nline 2\r\n\n3\n4\n5\n";
        let tail = extract_running_tool_tail(None, output);
        assert_eq!(tail, ["line 2", "3", "4", "5"]);
        let tail = extract_running_tool_tail(None, "50%\r100%");
        assert_eq!(tail, ["100%"]);
    }
}
