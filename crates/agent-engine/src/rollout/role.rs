use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

/// Canonical role for a persisted [`super::MessageRecord`] in a rollout JSONL file.
///
/// Serializes as snake_case strings (`"user"`, `"assistant"`, `"tool"`, `"system"`, `"context"`),
/// preserving any unrecognized historical role via [`Self::Other`] so old or third-party rollout
/// files always round-trip without failing deserialization.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RolloutMessageRole {
    User,
    Assistant,
    Tool,
    System,
    Context,
    Other(String),
}

impl RolloutMessageRole {
    /// Returns the wire/JSONL string representation of this role.
    pub fn as_str(&self) -> &str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::Tool => "tool",
            Self::System => "system",
            Self::Context => "context",
            Self::Other(other) => other.as_str(),
        }
    }

    /// Parses a wire/JSONL role string into a typed [`RolloutMessageRole`].
    pub fn from_role_str(role: &str) -> Self {
        match role {
            "user" => Self::User,
            "assistant" => Self::Assistant,
            "tool" => Self::Tool,
            "system" => Self::System,
            "context" => Self::Context,
            other => Self::Other(other.to_owned()),
        }
    }
}

impl From<&str> for RolloutMessageRole {
    fn from(value: &str) -> Self {
        Self::from_role_str(value)
    }
}

impl From<String> for RolloutMessageRole {
    fn from(value: String) -> Self {
        match value.as_str() {
            "user" => Self::User,
            "assistant" => Self::Assistant,
            "tool" => Self::Tool,
            "system" => Self::System,
            "context" => Self::Context,
            _ => Self::Other(value),
        }
    }
}

impl fmt::Display for RolloutMessageRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for RolloutMessageRole {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for RolloutMessageRole {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Ok(Self::from(raw))
    }
}
