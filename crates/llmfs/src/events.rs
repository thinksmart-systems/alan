//! `/mnt/llm/events`: the append-only routing event stream (ADR-0065 §3, §7).
//!
//! One JSON record per line. Records are emitted for candidate selection,
//! pre-stream failover, cooldown recording, quota refresh, and control writes so
//! an operator can `cat`/tail the stream and see why a request landed where it
//! did. Records never carry secret material.

use alan_ap::Stream;

use crate::routing::unix_now;

/// What kind of routing event a record describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EventKind {
    /// A candidate was selected to serve an operation.
    Selection,
    /// A retryable pre-stream failure moved the operation to another candidate.
    Fallback,
    /// A cooldown was recorded for an account.
    Cooldown,
    /// A quota refresh was requested or applied.
    Quota,
    /// A control file was written.
    Control,
}

impl EventKind {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Selection => "selection",
            Self::Fallback => "fallback",
            Self::Cooldown => "cooldown",
            Self::Quota => "quota",
            Self::Control => "control",
        }
    }
}

/// One routing event record.
#[derive(Debug, Clone)]
pub(crate) struct EventRecord {
    pub kind: EventKind,
    pub pool: Option<String>,
    pub account: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub reason: Option<String>,
    pub at_unix: i64,
}

impl EventRecord {
    pub(crate) fn new(kind: EventKind) -> Self {
        Self {
            kind,
            pool: None,
            account: None,
            provider: None,
            model: None,
            reason: None,
            at_unix: unix_now(),
        }
    }

    pub(crate) fn pool(mut self, pool: impl Into<String>) -> Self {
        self.pool = Some(pool.into());
        self
    }

    pub(crate) fn account(mut self, account: impl Into<String>) -> Self {
        self.account = Some(account.into());
        self
    }

    pub(crate) fn provider(mut self, provider: impl Into<String>) -> Self {
        self.provider = Some(provider.into());
        self
    }

    pub(crate) fn model(mut self, model: impl Into<String>) -> Self {
        self.model = Some(model.into());
        self
    }

    pub(crate) fn reason(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }

    fn to_json(&self) -> serde_json::Value {
        let mut object = serde_json::Map::new();
        object.insert("version".to_string(), serde_json::json!(1));
        object.insert("kind".to_string(), serde_json::json!(self.kind.as_str()));
        object.insert("at_unix".to_string(), serde_json::json!(self.at_unix));
        for (key, field) in [
            ("pool", &self.pool),
            ("account", &self.account),
            ("provider", &self.provider),
            ("model", &self.model),
            ("reason", &self.reason),
        ] {
            if let Some(field) = field {
                object.insert(key.to_string(), serde_json::Value::String(field.clone()));
            }
        }
        serde_json::Value::Object(object)
    }
}

/// The shared `/mnt/llm/events` log.
#[derive(Default)]
pub(crate) struct EventLog {
    stream: Stream,
}

impl EventLog {
    pub(crate) fn new() -> Self {
        Self {
            stream: Stream::new(),
        }
    }

    /// The underlying stream, for the `events` file node.
    pub(crate) fn stream(&self) -> Stream {
        self.stream.clone()
    }

    /// Append one record. Serialization cannot fail for this shape.
    pub(crate) fn emit(&self, record: EventRecord) {
        if let Ok(mut line) = serde_json::to_vec(&record.to_json()) {
            line.push(b'\n');
            self.stream.append_sync(&line);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_serialize_without_absent_fields() {
        let record = EventRecord::new(EventKind::Fallback)
            .pool("coding")
            .account("acc1")
            .reason("rate_limited");
        let json = record.to_json();
        assert_eq!(json["kind"], "fallback");
        assert_eq!(json["pool"], "coding");
        assert_eq!(json["account"], "acc1");
        assert_eq!(json["reason"], "rate_limited");
        assert!(json.get("model").is_none());
    }

    #[test]
    fn emit_appends_one_line_per_record() {
        let log = EventLog::new();
        log.emit(EventRecord::new(EventKind::Selection).account("a"));
        log.emit(EventRecord::new(EventKind::Cooldown).account("b"));
        let bytes = log.stream().len_sync();
        assert!(bytes > 0);
    }
}
