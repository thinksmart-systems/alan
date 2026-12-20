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
    previous_summary: Option<&str>,
    process_path: &str,
) -> Vec<CompactionEvidencePointer> {
    let Some(owner) = process_path
        .strip_prefix("/proc/")
        .and_then(|pid| pid.parse::<u64>().ok())
    else {
        return Vec::new();
    };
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
                if crate::evidence::action_evidence_owner(&path) != Some(owner)
                    || !seen_paths.insert(path.clone())
                {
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

    // Fresh typed references win over older mentions. Carry forward paths only,
    // never free-form model text, credentials or inferred status.
    for path in crate::evidence::action_evidence_paths(previous_summary.unwrap_or_default()).rev() {
        if ordered.len() == MAX_COMPACTION_EVIDENCE_POINTERS {
            break;
        }
        if crate::evidence::action_evidence_owner(path) == Some(owner)
            && seen_paths.insert(path.to_owned())
        {
            ordered.push(CompactionEvidencePointer {
                path: path.to_owned(),
                offset: None,
                length: None,
                status_hint: None,
            });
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
    let visible: std::collections::HashSet<_> =
        crate::evidence::action_evidence_paths(&summary).collect();
    let missing: Vec<&CompactionEvidencePointer> = pointers
        .iter()
        .filter(|pointer| !visible.contains(pointer.path.as_str()))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tape::{ContentPart, Message};
    use serde_json::json;

    #[test]
    fn collect_and_append_evidence_index_preserves_missing_pointers_without_duplication() {
        let projection_a = crate::evidence::project_evidence_payload(
            &json!({"success": false, "exit_code": 1, "stderr": "compile failed"}),
            Some(crate::evidence::NamespaceEvidenceReference {
                path: "/agent/1/actions/act-1/output".to_string(),
                offset: Some(0),
                length: Some(4096),
            }),
            Vec::new(),
            None,
        );
        let projection_b = crate::evidence::project_evidence_payload(
            &json!({"status": "ok", "stdout": "test log"}),
            Some(crate::evidence::NamespaceEvidenceReference {
                path: "/agent/1/actions/act-2/output".to_string(),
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

        let pointers = collect_compaction_evidence_pointers(&messages, None, "/proc/1");
        assert_eq!(pointers.len(), 2);
        assert_eq!(pointers[0].path, "/agent/1/actions/act-1/output");
        assert_eq!(pointers[1].path, "/agent/1/actions/act-2/output");

        // Model remembered act-1 but omitted act-2: only act-2 should be appended.
        let summary = append_evidence_index_if_missing(
            "## Key Evidence Pointers\n- `/agent/1/actions/act-1/output`".to_string(),
            &pointers,
        );
        assert!(summary.contains(COMPACTION_EVIDENCE_INDEX_HEADER));
        assert_eq!(summary.matches("/agent/1/actions/act-1/output").count(), 1);
        assert_eq!(summary.matches("/agent/1/actions/act-2/output").count(), 1);
        assert!(summary.contains("(length=1024) [status=ok]"));
    }

    #[test]
    fn carry_forward_only_exact_owner_paths_and_prefer_recent_references() {
        let mut previous = (1..=20)
            .map(|i| format!("/agent/1/actions/act-{i}/output"))
            .collect::<Vec<_>>()
            .join(" ");
        previous.push_str(" /agent/1/actions/act-21/output.txt /agent/2/actions/act-22/output /agent/1/actions/../output");
        let pointers = collect_compaction_evidence_pointers(&[], Some(&previous), "/proc/1");
        assert_eq!(pointers.len(), MAX_COMPACTION_EVIDENCE_POINTERS);
        assert_eq!(pointers[0].path, "/agent/1/actions/act-5/output");
        assert_eq!(
            pointers.last().unwrap().path,
            "/agent/1/actions/act-20/output"
        );
        let summary =
            append_evidence_index_if_missing(format!("{}.txt", pointers[0].path), &pointers[..1]);
        assert!(summary.contains(COMPACTION_EVIDENCE_INDEX_HEADER));
    }
}
