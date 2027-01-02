use serde::{Deserialize, Serialize};

use crate::{CompactionMode, CompactionPressureLevel};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MemoryFlushResult {
    Success,
    Skipped,
    Failure,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MemoryFlushSkipReason {
    AlreadyFlushedThisCycle,
    MemoryDisabled,
    MissingMemoryDir,
    ReadOnlyMemoryDir,
    NoDurableContent,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryFlushAttemptSnapshot {
    pub attempt_id: String,
    pub compaction_mode: CompactionMode,
    pub pressure_level: CompactionPressureLevel,
    pub result: MemoryFlushResult,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_reason: Option<MemoryFlushSkipReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_messages: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    pub timestamp: String,
}

/// One ranked search hit returned across a Memory Store or explicit domain scope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemorySearchHit {
    /// Canonical domain label (`default`, `personal`, `continuity`, `app:<id>`, `project:<slug>`).
    pub domain: String,
    /// Path relative to the domain store root (using `/` separators).
    pub relative_path: String,
    /// BM25 relevance score.
    pub score: f64,
    /// Monotonic recency score (path date + modified timestamp) used for tie-breaking.
    pub recency: u64,
    /// Secret-scrubbed bounded excerpt (`<= 1_200` chars).
    pub snippet: String,
}

impl MemorySearchHit {
    /// Maximum number of ranked hits returned by explicit recall.
    pub const MAX_HITS: usize = 50;
    /// Upper bound on a complete JSON response, including escaping.
    pub const MAX_BYTES: u64 = 256 * 1024;
    /// Maximum excerpt length before JSON encoding.
    pub const MAX_SNIPPET_CHARS: usize = 1_200;
}

/// Validate one literal UTF-8 path component before building a recall path.
pub fn memory_recall_query(raw: &str) -> Result<&str, &'static str> {
    let query = raw.trim();
    if matches!(query, "" | "." | "..")
        || raw.contains(['/', '\r', '\n', '\0'])
        || query.len() > 1024
    {
        return Err(
            "expected one nonempty memory query component of at most 1024 bytes without slash, CR, LF or NUL",
        );
    }
    Ok(query)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recall_query_is_one_literal_component() {
        assert_eq!(
            memory_recall_query("  项目  build%2F  "),
            Ok("项目  build%2F")
        );
        for invalid in [
            "",
            " ",
            ".",
            " .. ",
            "a/b",
            "a\n",
            "\rb",
            "a\0",
            &"字".repeat(342),
        ] {
            assert!(memory_recall_query(invalid).is_err());
        }
    }
}
