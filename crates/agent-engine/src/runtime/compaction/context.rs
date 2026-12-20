//! Compaction context shaping, error classification, interaction chunking,
//! and deterministic fallback summaries.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CompactionErrorClass {
    EmptySummary,
    Fatal,
    ContextWindowExceeded,
    Transient,
}

pub(super) fn classify_compaction_error(
    err: &anyhow::Error,
    is_empty_summary: bool,
) -> CompactionErrorClass {
    if is_empty_summary {
        return CompactionErrorClass::EmptySummary;
    }
    if err
        .chain()
        .any(|source| source.is::<alan_llm::ChatgptSubscriptionLimitError>())
    {
        return CompactionErrorClass::Fatal;
    }
    let msg = format!("{err:#}").to_ascii_lowercase();
    const OVERFLOW: &[&str] = &[
        "stream_error:context_length_exceeded",
        "stream_error:payload_too_large",
        "context_length_exceeded",
        "maximum context length",
        "context window",
        "too many tokens",
        "prompt is too long",
        "input is too long",
        "exceeds the context",
        "token limit",
        "request too large",
        "http 413",
        "status 413",
        "413 payload too large",
    ];
    if OVERFLOW.iter().any(|needle| msg.contains(needle)) {
        return CompactionErrorClass::ContextWindowExceeded;
    }
    const FATAL: &[&str] = &[
        "stream_error:authentication",
        "stream_error:credit_exhausted",
        "stream_error:usage_limit",
        "stream_error:not_found",
        "stream_error:unprocessable",
        "stream_error:safety",
        "stream_error:recitation",
        "stream_error:blocklist",
        "stream_error:prohibited_content",
        "stream_error:spii",
        "stream_error:image_safety",
        "http 401",
        "status 401",
        "401 unauthorized",
        "invalid api key",
        "invalid_api_key",
        "authentication failed",
        "http 402",
        "status 402",
        "payment required",
        "insufficient_quota",
        "insufficient quota",
        "insufficient balance",
        "http 403",
        "status 403",
        "403 forbidden",
        "model_not_found",
        "model not found",
    ];
    if FATAL.iter().any(|needle| msg.contains(needle)) {
        return CompactionErrorClass::Fatal;
    }
    CompactionErrorClass::Transient
}

/// Split `messages` along a complete `User -> Assistant/Tool` interaction boundary closest to the
/// midpoint so rolling compaction preserves complete interactions and earliest user constraints.
pub(super) fn split_interaction_boundary(messages: &[crate::tape::Message]) -> Option<usize> {
    if messages.len() < 2 {
        return None;
    }
    let mid = messages.len() / 2;
    (1..messages.len())
        .filter(|&i| crate::tape::is_non_control_user_turn_boundary(&messages[i]))
        .min_by_key(|&i| i.abs_diff(mid))
        .or_else(|| {
            // Inside a long single turn keep each assistant call and all its
            // results together. An indivisible block has no safe split.
            (1..messages.len())
                .filter(|&i| !matches!(messages[i], crate::tape::Message::Tool { .. }))
                .min_by_key(|&i| i.abs_diff(mid))
        })
}

pub(crate) const COMPACTION_TOOL_OUTPUT_CHAR_LIMIT: usize = 4_000;
const COMPACTION_TOOL_OUTPUT_HEAD_LINES: usize = 12;
const COMPACTION_TOOL_OUTPUT_TAIL_LINES: usize = 12;
const COMPACTION_TOOL_OUTPUT_IDENTIFIER_LINES: usize = 24;
const COMPACTION_TOOL_OUTPUT_INLINE_LINE_LIMIT: usize = 80;
const COMPACTION_TOOL_OUTPUT_RENDER_LINE_MAX_CHARS: usize = 240;
const COMPACTION_TOOL_OUTPUT_RENDER_LINE_MIN_CHARS: usize = 32;
const DEGRADED_COMPACTION_SNIPPET_CHARS: usize = 240;
const DEGRADED_COMPACTION_USER_REQUEST_CHARS: usize = 400;
const DEGRADED_COMPACTION_SUMMARY_MESSAGES: usize = 6;
pub(crate) const DEGRADED_COMPACTION_PRIOR_SUMMARY_CHARS: usize = 800;
pub(crate) const DEGRADED_COMPACTION_SUMMARY_MAX_CHARS: usize = 2_400;

/// Build tool-free text-only LLM messages for internal summarization/extraction tasks
/// (compaction and memory flush) where `tools` is empty, ending with an explicit User directive.
pub(crate) fn build_tool_free_llm_messages(
    preamble: Vec<crate::llm::Message>,
    sanitized_messages: &[crate::tape::Message],
    trailing_directive: &str,
) -> Vec<crate::llm::Message> {
    let mut llm_messages = preamble;
    llm_messages.extend(
        sanitized_messages
            .iter()
            .flat_map(project_tape_message_text_only),
    );
    llm_messages.push(crate::llm::Message::user(trailing_directive));
    llm_messages
}

fn project_tape_message_text_only(message: &crate::tape::Message) -> Vec<crate::llm::Message> {
    match message {
        crate::tape::Message::User { .. } => {
            vec![crate::llm::Message::user(message.text_content())]
        }
        crate::tape::Message::Assistant { tool_requests, .. } => {
            let text = message.non_thinking_text_content();
            let tool_note = (!tool_requests.is_empty()).then(|| {
                let names: Vec<&str> = tool_requests.iter().map(|req| req.name.as_str()).collect();
                format!("[called tools: {}]", names.join(", "))
            });
            let rendered = match (text.trim().is_empty(), tool_note) {
                (false, Some(note)) => format!("{}\n{note}", text.trim_end()),
                (false, None) => text,
                (true, Some(note)) => note,
                (true, None) => String::new(),
            };
            if rendered.trim().is_empty() {
                Vec::new()
            } else {
                vec![crate::llm::Message::assistant(rendered)]
            }
        }
        crate::tape::Message::Tool { responses } => responses
            .iter()
            .map(|response| {
                let id = response.id.trim();
                let header = if id.is_empty() {
                    "[tool_result]".to_string()
                } else {
                    format!("[tool_result {id}]")
                };
                let body = response.text_content();
                let content = if body.trim().is_empty() {
                    header
                } else {
                    format!("{header}\n{body}")
                };
                crate::llm::Message::user(content)
            })
            .collect(),
        crate::tape::Message::System { .. } | crate::tape::Message::Context { .. } => {
            vec![crate::llm::Message::context(message.text_content())]
        }
    }
}

pub(crate) fn sanitize_messages_for_compaction(
    messages: &[crate::tape::Message],
) -> Vec<crate::tape::Message> {
    messages
        .iter()
        .map(sanitize_message_for_compaction)
        .collect()
}

fn sanitize_message_for_compaction(message: &crate::tape::Message) -> crate::tape::Message {
    match message {
        crate::tape::Message::Tool { responses } => crate::tape::Message::tool_multi(
            responses
                .iter()
                .map(sanitize_tool_response_for_compaction)
                .collect(),
        ),
        _ => message.clone(),
    }
}

fn sanitize_tool_response_for_compaction(
    response: &crate::tape::ToolResponse,
) -> crate::tape::ToolResponse {
    let text = response.text_content();
    if text.chars().count() <= COMPACTION_TOOL_OUTPUT_CHAR_LIMIT
        && text.lines().count() <= COMPACTION_TOOL_OUTPUT_INLINE_LINE_LIMIT
    {
        return response.clone();
    }

    crate::tape::ToolResponse::text(
        response.id.clone(),
        sanitize_tool_text_for_compaction(&text),
    )
}

pub(crate) fn sanitize_tool_text_for_compaction(text: &str) -> String {
    let line_count = text.lines().count();
    let char_count = text.chars().count();
    if char_count <= COMPACTION_TOOL_OUTPUT_CHAR_LIMIT
        && line_count <= COMPACTION_TOOL_OUTPUT_INLINE_LINE_LIMIT
    {
        return text.to_string();
    }

    let lines: Vec<&str> = text.lines().collect();
    let mut keep = std::collections::BTreeSet::new();
    let mut critical_lines = std::collections::BTreeSet::new();
    let tail_start = lines
        .len()
        .saturating_sub(COMPACTION_TOOL_OUTPUT_TAIL_LINES);

    for idx in 0..lines.len().min(COMPACTION_TOOL_OUTPUT_HEAD_LINES) {
        keep.insert(idx);
    }
    for idx in tail_start..lines.len() {
        keep.insert(idx);
    }

    let mut identifier_lines = 0usize;
    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || line_looks_like_compaction_noise(trimmed) {
            continue;
        }
        if line_contains_critical_identifier(trimmed) {
            keep.insert(idx);
            critical_lines.insert(idx);
            identifier_lines += 1;
            if identifier_lines >= COMPACTION_TOOL_OUTPUT_IDENTIFIER_LINES {
                break;
            }
        }
    }

    let header = format!(
        "[tool output trimmed for compaction; original {line_count} lines / {char_count} chars]"
    );
    let required: std::collections::BTreeSet<usize> = keep
        .iter()
        .copied()
        .filter(|idx| *idx >= tail_start || critical_lines.contains(idx))
        .collect();
    let optional: Vec<usize> = keep
        .iter()
        .copied()
        .filter(|idx| !required.contains(idx))
        .collect();

    render_tool_output_with_cap(&header, &lines, &required, &optional)
}

fn line_contains_critical_identifier(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    line.contains('/')
        || line.contains('\\')
        || lower.contains("call_")
        || lower.contains("tool_call")
        || lower.contains("id=")
        || lower.contains("id:")
        || lower.contains("uuid")
        || lower.contains("sha256:")
        || lower.contains("sha1:")
        || lower.contains("path:")
        || lower.contains("command:")
        || looks_like_shell_command(&lower)
}

fn looks_like_shell_command(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.starts_with("$ ")
        || [
            "cargo ", "git ", "just ", "bash ", "sh ", "npm ", "pnpm ", "bun ", "make ",
        ]
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
}

fn line_looks_like_compaction_noise(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.starts_with("debug")
        || lower.starts_with("[debug]")
        || lower.starts_with("trace")
        || lower.starts_with("[trace]")
        || lower.contains(" debug ")
        || lower.contains(" trace ")
}

pub(crate) fn build_degraded_compaction_summary(
    messages: &[crate::tape::Message],
    existing_summary: Option<&str>,
) -> Option<String> {
    let bounded_existing_summary = existing_summary
        .filter(|summary| !summary.trim().is_empty())
        .map(|summary| truncate_compaction_text(summary, DEGRADED_COMPACTION_PRIOR_SUMMARY_CHARS));

    let mut sections = Vec::new();
    if let Some(summary) = bounded_existing_summary.as_deref() {
        sections.push("Prior summary excerpt:".to_string());
        sections.push(summary.to_string());
    }

    let snippet_entries: Vec<(usize, String)> = messages
        .iter()
        .enumerate()
        .filter_map(|(idx, message)| {
            degraded_compaction_snippet(message).map(|snippet| (idx, snippet))
        })
        .rev()
        .take(DEGRADED_COMPACTION_SUMMARY_MESSAGES)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();

    if snippet_entries.is_empty() {
        return bounded_existing_summary;
    }

    let latest_user = messages
        .iter()
        .enumerate()
        .rev()
        .find_map(|(idx, message)| {
            if !message.is_user() {
                return None;
            }
            let text = message.text_content();
            let trimmed = text.trim();
            (!trimmed.is_empty()).then(|| (idx, trimmed.to_string()))
        });

    sections.push("Deterministic fallback summary after compaction failure:".to_string());
    if let Some((user_idx, user_text)) = latest_user
        && !snippet_entries.iter().any(|(idx, _)| *idx == user_idx)
    {
        sections.push(format!(
            "Latest user request: {}",
            truncate_compaction_text(&user_text, DEGRADED_COMPACTION_USER_REQUEST_CHARS)
        ));
    }
    sections.push("Recent preserved context:".to_string());
    sections.extend(
        snippet_entries
            .into_iter()
            .map(|(_, snippet)| format!("- {snippet}")),
    );
    Some(truncate_compaction_text(
        &sections.join("\n"),
        DEGRADED_COMPACTION_SUMMARY_MAX_CHARS,
    ))
}

fn degraded_compaction_snippet(message: &crate::tape::Message) -> Option<String> {
    match message {
        crate::tape::Message::User { .. } => {
            let text = message.text_content();
            if text.trim().is_empty() {
                None
            } else {
                Some(format!(
                    "user: {}",
                    truncate_compaction_text(&text, DEGRADED_COMPACTION_SNIPPET_CHARS)
                ))
            }
        }
        crate::tape::Message::Assistant { .. } => {
            let text = message.non_thinking_text_content();
            if text.trim().is_empty() {
                None
            } else {
                Some(format!(
                    "assistant: {}",
                    truncate_compaction_text(&text, DEGRADED_COMPACTION_SNIPPET_CHARS)
                ))
            }
        }
        crate::tape::Message::Tool { responses } => {
            let tool_summaries: Vec<String> = responses
                .iter()
                .filter_map(|response| {
                    let text = sanitize_tool_text_for_compaction(&response.text_content());
                    let trimmed = text.trim();
                    if trimmed.is_empty() {
                        None
                    } else {
                        Some(format!(
                            "tool[{}]: {}",
                            response.id,
                            truncate_compaction_text(trimmed, DEGRADED_COMPACTION_SNIPPET_CHARS)
                        ))
                    }
                })
                .collect();
            if tool_summaries.is_empty() {
                None
            } else {
                Some(tool_summaries.join(" | "))
            }
        }
        crate::tape::Message::System { .. } | crate::tape::Message::Context { .. } => None,
    }
}

fn truncate_compaction_text(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    truncate_text_with_suffix(trimmed, max_chars, "...")
}

fn render_tool_output_with_cap(
    header: &str,
    lines: &[&str],
    required: &std::collections::BTreeSet<usize>,
    optional: &[usize],
) -> String {
    let mut line_limit = COMPACTION_TOOL_OUTPUT_RENDER_LINE_MAX_CHARS;
    let mut rendered = render_tool_output_selection(header, lines, required, line_limit);

    while rendered.chars().count() > COMPACTION_TOOL_OUTPUT_CHAR_LIMIT
        && line_limit > COMPACTION_TOOL_OUTPUT_RENDER_LINE_MIN_CHARS
    {
        line_limit = line_limit.saturating_sub(16);
        rendered = render_tool_output_selection(header, lines, required, line_limit);
    }

    let mut included = required.clone();
    for idx in optional {
        let mut candidate = included.clone();
        candidate.insert(*idx);
        let candidate_rendered =
            render_tool_output_selection(header, lines, &candidate, line_limit);
        if candidate_rendered.chars().count() <= COMPACTION_TOOL_OUTPUT_CHAR_LIMIT {
            included = candidate;
            rendered = candidate_rendered;
        }
    }

    rendered
}

fn render_tool_output_selection(
    header: &str,
    lines: &[&str],
    included: &std::collections::BTreeSet<usize>,
    line_limit: usize,
) -> String {
    let mut output = vec![header.to_string()];
    let mut previous = None;
    let mut truncated_line = false;

    for idx in included {
        if let Some(prev) = previous
            && *idx > prev + 1
        {
            output.push(format!("[... {} lines omitted ...]", idx - prev - 1));
        }

        let rendered_line = truncate_text_with_suffix(lines[*idx], line_limit, "...");
        truncated_line |= rendered_line.chars().count() < lines[*idx].chars().count();
        output.push(rendered_line);
        previous = Some(*idx);
    }

    if let Some(prev) = previous
        && prev + 1 < lines.len()
    {
        output.push(format!(
            "[... {} lines omitted ...]",
            lines.len() - prev - 1
        ));
    }

    if truncated_line {
        output.push("[truncated for compaction]".to_string());
    }

    output.join("\n")
}

fn truncate_text_with_suffix(text: &str, max_chars: usize, suffix: &str) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }

    if max_chars == 0 {
        return String::new();
    }

    let suffix_chars = suffix.chars().count();
    if suffix_chars >= max_chars {
        return suffix.chars().take(max_chars).collect();
    }

    let mut truncated = text
        .chars()
        .take(max_chars.saturating_sub(suffix_chars))
        .collect::<String>();
    truncated.push_str(suffix);
    truncated
}

/// Accumulated provider token usage across one compaction attempt (including any
/// retries or rolling chunked summarization calls) for cache-hit telemetry.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct CompactionUsageSummary {
    pub(super) prompt_tokens: u64,
    pub(super) cached_prompt_tokens: u64,
    pub(super) completion_tokens: u64,
    pub(super) observed_calls: usize,
}

impl CompactionUsageSummary {
    pub(super) fn observe(&mut self, usage: Option<&crate::llm::TokenUsage>) {
        let Some(usage) = usage else {
            return;
        };
        self.observed_calls += 1;
        self.prompt_tokens = self
            .prompt_tokens
            .saturating_add(u64::try_from(usage.prompt_tokens).unwrap_or(0));
        self.cached_prompt_tokens = self.cached_prompt_tokens.saturating_add(
            usage
                .cached_prompt_tokens
                .and_then(|v| u64::try_from(v).ok())
                .unwrap_or(0),
        );
        self.completion_tokens = self
            .completion_tokens
            .saturating_add(u64::try_from(usage.completion_tokens).unwrap_or(0));
    }

    pub(super) fn merge(&mut self, other: Self) {
        self.prompt_tokens = self.prompt_tokens.saturating_add(other.prompt_tokens);
        self.cached_prompt_tokens = self
            .cached_prompt_tokens
            .saturating_add(other.cached_prompt_tokens);
        self.completion_tokens = self
            .completion_tokens
            .saturating_add(other.completion_tokens);
        self.observed_calls = self.observed_calls.saturating_add(other.observed_calls);
    }

    pub(super) fn uncached_prompt_tokens(&self) -> u64 {
        self.prompt_tokens.saturating_sub(self.cached_prompt_tokens)
    }
}

const MAX_COMPACTION_EVIDENCE_POINTERS: usize = 16;
pub(crate) const COMPACTION_EVIDENCE_INDEX_HEADER: &str =
    "[Evidence Index — recoverable via bounded namespace evidence read]";

/// Bounded namespace evidence pointer extracted from compacted tool outputs so
/// recovery paths survive compaction even if the summarization model omits them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompactionEvidencePointer {
    pub(crate) path: String,
    pub(crate) offset: Option<u64>,
    pub(crate) length: Option<u64>,
    pub(crate) status_hint: Option<String>,
}

/// Extract deduplicated `NamespaceEvidenceReference` pointers from messages about
/// to be compacted, keeping up to the most recent `MAX_COMPACTION_EVIDENCE_POINTERS`.
pub(crate) fn collect_compaction_evidence_pointers(
    messages: &[crate::tape::Message],
) -> Vec<CompactionEvidencePointer> {
    let mut ordered = Vec::new();
    let mut seen_paths = std::collections::HashSet::new();

    for message in messages.iter().rev() {
        let crate::tape::Message::Tool { responses } = message else {
            continue;
        };
        for response in responses.iter().rev() {
            for part in response.content.iter().rev() {
                let projection = match part {
                    crate::tape::ContentPart::Structured { data } => {
                        serde_json::from_value::<crate::evidence::EvidenceProjection>(data.clone())
                            .ok()
                    }
                    crate::tape::ContentPart::Text { text } => {
                        serde_json::from_str::<crate::evidence::EvidenceProjection>(text).ok()
                    }
                    _ => None,
                };
                let Some(projection) = projection else {
                    continue;
                };
                if projection.record_type != "evidence_projection" {
                    continue;
                }
                let Some(reference) = projection.reference else {
                    continue;
                };
                let path = reference.path.trim().to_string();
                if path.is_empty() || !seen_paths.insert(path.clone()) {
                    continue;
                }
                let status_hint = format_evidence_status_hint(&projection.metadata);
                ordered.push(CompactionEvidencePointer {
                    path,
                    offset: reference.offset,
                    length: reference.length,
                    status_hint,
                });
                if ordered.len() >= MAX_COMPACTION_EVIDENCE_POINTERS {
                    ordered.reverse();
                    return ordered;
                }
            }
        }
    }

    ordered.reverse();
    ordered
}

fn format_evidence_status_hint(
    metadata: &serde_json::Map<String, serde_json::Value>,
) -> Option<String> {
    let mut tags = Vec::new();
    if let Some(exit_code) = metadata.get("exit_code").and_then(|v| v.as_i64()) {
        tags.push(format!("exit_code={exit_code}"));
    }
    if let Some(status) = metadata.get("status").and_then(|v| v.as_str())
        && !status.trim().is_empty()
    {
        tags.push(format!("status={}", status.trim()));
    }
    (!tags.is_empty()).then(|| tags.join(", "))
}

/// Append a deterministic read-only `[Evidence Index]` section for any evidence
/// pointers not already mentioned verbatim in `summary`.
pub(crate) fn append_evidence_index_if_missing(
    mut summary: String,
    pointers: &[CompactionEvidencePointer],
) -> String {
    let missing: Vec<&CompactionEvidencePointer> = pointers
        .iter()
        .filter(|pointer| !summary.contains(&pointer.path))
        .collect();
    if missing.is_empty() {
        return summary;
    }

    if !summary.ends_with('\n') && !summary.is_empty() {
        summary.push('\n');
    }
    if !summary.is_empty() {
        summary.push('\n');
    }
    summary.push_str(COMPACTION_EVIDENCE_INDEX_HEADER);
    for pointer in missing {
        summary.push_str("\n- `");
        summary.push_str(&pointer.path);
        summary.push('`');
        match (pointer.offset, pointer.length) {
            (Some(offset), Some(length)) => {
                summary.push_str(&format!(" (offset={offset}, length={length})"));
            }
            (Some(offset), None) => {
                summary.push_str(&format!(" (offset={offset})"));
            }
            (None, Some(length)) => {
                summary.push_str(&format!(" (length={length})"));
            }
            (None, None) => {}
        }
        if let Some(hint) = pointer.status_hint.as_deref() {
            summary.push_str(&format!(" [{hint}]"));
        }
    }
    summary
}

/// Estimate total tokens for a projected LLM message list (used to decide when
/// a compaction input exceeds a downgraded model's context window).
pub(super) fn estimate_llm_messages_tokens(messages: &[crate::llm::Message]) -> usize {
    messages
        .iter()
        .map(|msg| crate::tape::estimate_text_tokens(&msg.content).saturating_add(4))
        .sum()
}

/// Safe input-token ceiling for a single compaction request given the target
/// model's `context_window_tokens` and `max_output_tokens`.
pub(super) fn compaction_input_token_budget(
    context_window_tokens: u32,
    max_output_tokens: i32,
) -> Option<usize> {
    if context_window_tokens == 0 {
        return None;
    }
    let window = context_window_tokens as usize;
    let output_reserve = usize::try_from(max_output_tokens).unwrap_or(0);
    Some(window.saturating_sub(output_reserve.min(window.div_ceil(4))))
}

/// Non-history fields present on the wire, including tool schemas.
pub(crate) fn prompt_definition_tokens(
    system: &str,
    tools: &[crate::llm::ToolDefinition],
    schema: Option<&serde_json::Value>,
) -> usize {
    use crate::tape::estimate_text_tokens;
    let mut tokens = estimate_text_tokens(system);
    if !tools.is_empty() {
        tokens += estimate_text_tokens(&serde_json::json!(tools).to_string());
    }
    if let Some(schema) = schema {
        tokens += estimate_text_tokens(&schema.to_string());
    }
    tokens
}

/// Build a KV-cache prefix-preserving compaction request that keeps the active
/// turn's `system_prompt` and `tools` declarations intact and appends the
/// structured compaction directive at the tail while forbidding tool calls.
pub(super) fn build_prefix_preserving_compaction_request(
    prefix: &super::CompactionPrefixReuse,
    preamble: Vec<crate::llm::Message>,
    sanitized: &[crate::tape::Message],
    max_tokens: i32,
) -> crate::llm::GenerationRequest {
    let directive = format!(
        "{}\nDo not call any tools. Output only the structured checkpoint handoff summary.",
        crate::prompts::COMPACT_PROMPT.trim()
    );
    let mut llm_messages = preamble;
    llm_messages.extend(crate::llm::project_messages(sanitized, false));
    llm_messages.push(crate::llm::Message::user(directive));
    crate::llm::build_generation_request(
        Some(prefix.system_prompt.clone()),
        llm_messages,
        prefix.tools.clone(),
        Some(0.2),
        Some(max_tokens),
    )
    .with_session_key(prefix.session_key.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::MessageRole as LlmRole;
    use crate::tape::{ContentPart, Message, ToolRequest};
    use serde_json::json;

    #[test]
    fn tool_free_llm_messages_strip_tool_calls_thinking_and_end_with_directive() {
        let preamble = vec![crate::llm::Message::context("[Previous summary]\nold")];
        let messages = vec![
            Message::system("system guidance"),
            Message::context("reference context"),
            Message::user("fix compaction"),
            Message::Assistant {
                parts: vec![
                    ContentPart::thinking_with_signature("internal reasoning", "sig-1"),
                    ContentPart::redacted_thinking("opaque"),
                    ContentPart::text("Let me inspect the files."),
                ],
                tool_requests: vec![ToolRequest {
                    id: "call_1".to_string(),
                    name: "read_file".to_string(),
                    arguments: json!({"path": "src/lib.rs"}),
                }],
            },
            Message::tool_text("call_1", "fn main() {}"),
            Message::Assistant {
                parts: vec![],
                tool_requests: vec![ToolRequest {
                    id: "call_2".to_string(),
                    name: "run_tests".to_string(),
                    arguments: json!({}),
                }],
            },
            Message::tool_text("call_2", "all tests passed"),
        ];

        let llm_messages = build_tool_free_llm_messages(
            preamble,
            &messages,
            "Summarize the conversation above into a concise checkpoint handoff.",
        );

        assert!(llm_messages.iter().all(|m| {
            m.tool_calls.is_none()
                && m.tool_call_id.is_none()
                && m.thinking.is_none()
                && m.thinking_signature.is_none()
                && m.redacted_thinking.is_none()
                && !matches!(m.role, LlmRole::Tool)
        }));

        assert_eq!(llm_messages[0].role, LlmRole::Context);
        assert_eq!(llm_messages[1].role, LlmRole::Context);
        assert_eq!(llm_messages[1].content, "system guidance");
        assert_eq!(llm_messages[2].role, LlmRole::Context);
        assert_eq!(llm_messages[2].content, "reference context");
        assert_eq!(llm_messages[3].role, LlmRole::User);
        assert_eq!(llm_messages[3].content, "fix compaction");
        assert_eq!(llm_messages[4].role, LlmRole::Assistant);
        assert_eq!(
            llm_messages[4].content,
            "Let me inspect the files.\n[called tools: read_file]"
        );
        assert_eq!(llm_messages[5].role, LlmRole::User);
        assert_eq!(
            llm_messages[5].content,
            "[tool_result call_1]\nfn main() {}"
        );
        assert_eq!(llm_messages[6].role, LlmRole::Assistant);
        assert_eq!(llm_messages[6].content, "[called tools: run_tests]");
        assert_eq!(llm_messages[7].role, LlmRole::User);
        assert_eq!(
            llm_messages[7].content,
            "[tool_result call_2]\nall tests passed"
        );
        let last = llm_messages.last().unwrap();
        assert_eq!(last.role, LlmRole::User);
        assert_eq!(
            last.content,
            "Summarize the conversation above into a concise checkpoint handoff."
        );
    }

    #[test]
    fn degraded_compaction_summary_preserves_original_user_request_across_long_tool_chain() {
        let mut messages = vec![Message::user(
            "Investigate why compaction fails on long tool chains and preserve this question.",
        )];
        for idx in 0..20 {
            messages.push(Message::assistant_with_tools(
                format!("Step {idx} reasoning"),
                vec![ToolRequest {
                    id: format!("call_{idx}"),
                    name: "grep".to_string(),
                    arguments: json!({"pattern": "compaction"}),
                }],
            ));
            messages.push(Message::tool_text(
                format!("call_{idx}"),
                format!("Matched line {idx} in crates/agent-engine/src/runtime/compaction.rs"),
            ));
        }

        let summary = build_degraded_compaction_summary(&messages, Some("Prior context summary."))
            .expect("degraded summary");

        assert!(summary.contains("Latest user request:"));
        assert!(summary.contains(
            "Investigate why compaction fails on long tool chains and preserve this question."
        ));
        assert!(summary.chars().count() <= DEGRADED_COMPACTION_SUMMARY_MAX_CHARS);
    }

    #[test]
    fn compaction_usage_summary_accumulates_and_computes_uncached_tokens() {
        let mut summary = CompactionUsageSummary::default();
        summary.observe(None);
        summary.observe(Some(&crate::llm::TokenUsage {
            prompt_tokens: 1_000,
            cached_prompt_tokens: Some(750),
            completion_tokens: 120,
            total_tokens: 1_120,
            ..Default::default()
        }));
        let mut second = CompactionUsageSummary::default();
        second.observe(Some(&crate::llm::TokenUsage {
            prompt_tokens: 600,
            cached_prompt_tokens: None,
            completion_tokens: 80,
            total_tokens: 680,
            ..Default::default()
        }));
        summary.merge(second);

        assert_eq!(summary.observed_calls, 2);
        assert_eq!(summary.prompt_tokens, 1_600);
        assert_eq!(summary.cached_prompt_tokens, 750);
        assert_eq!(summary.uncached_prompt_tokens(), 850);
        assert_eq!(summary.completion_tokens, 200);
    }

    #[test]
    fn collect_and_append_evidence_index_preserves_missing_pointers_without_duplication() {
        let projection_a = crate::evidence::project_evidence_payload(
            &json!({"success": false, "exit_code": 1, "stderr": "compile failed"}),
            Some(crate::evidence::NamespaceEvidenceReference {
                path: "/agent/root/actions/act-1/output.txt".to_string(),
                offset: Some(0),
                length: Some(4096),
            }),
            Vec::new(),
            None,
        );
        let projection_b = crate::evidence::project_evidence_payload(
            &json!({"status": "ok", "stdout": "test log"}),
            Some(crate::evidence::NamespaceEvidenceReference {
                path: "/agent/root/actions/act-2/output.txt".to_string(),
                offset: None,
                length: Some(1024),
            }),
            Vec::new(),
            None,
        );
        let messages = vec![
            Message::Tool {
                responses: vec![crate::tape::ToolResponse {
                    id: "call_1".to_string(),
                    content: vec![ContentPart::Structured { data: projection_a }],
                }],
            },
            Message::Tool {
                responses: vec![crate::tape::ToolResponse {
                    id: "call_2".to_string(),
                    content: vec![ContentPart::Text {
                        text: projection_b.to_string(),
                    }],
                }],
            },
        ];

        let pointers = collect_compaction_evidence_pointers(&messages);
        assert_eq!(pointers.len(), 2);
        assert_eq!(pointers[0].path, "/agent/root/actions/act-1/output.txt");
        assert_eq!(pointers[1].path, "/agent/root/actions/act-2/output.txt");

        // Model remembered act-1 but omitted act-2: only act-2 should be appended.
        let summary = append_evidence_index_if_missing(
            "## Key Evidence Pointers\n- `/agent/root/actions/act-1/output.txt`".to_string(),
            &pointers,
        );
        assert!(summary.contains(COMPACTION_EVIDENCE_INDEX_HEADER));
        assert_eq!(
            summary
                .matches("/agent/root/actions/act-1/output.txt")
                .count(),
            1
        );
        assert_eq!(
            summary
                .matches("/agent/root/actions/act-2/output.txt")
                .count(),
            1
        );
        assert!(summary.contains("(length=1024) [status=ok]"));
    }
}
