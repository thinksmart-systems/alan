//! A bounded read of admitted messages on the selected Process. Never mix the
//! workstation Tape with local submission receipts or consume the output cursor.
use super::AlanIosController;
use crate::ap_model::MobileApClient;
use alan_shell::Shell;
use serde::Deserialize;
use std::{fmt, time::Duration};
use tokio::time::timeout;

const MAX_BYTES: u64 = 64 * 1024;
const TIMEOUT: Duration = Duration::from_secs(4);

#[derive(Clone, PartialEq, Eq)]
pub struct Conversation {
    pub(crate) path: String,
    pub(crate) title: String,
    pub(crate) root: bool,
    pub lines: Vec<(&'static str, String)>,
    pub(crate) clipped: bool,
}

impl fmt::Debug for Conversation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Conversation")
            .field("count", &self.lines.len())
            .finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
struct Message<'a> {
    kind: &'a str,
    role: &'a str,
    input_source: Option<&'a str>,
    input_intent: Option<&'a str>,
    content: String,
}

fn parse(bytes: &[u8], partial: bool) -> (Vec<(&'static str, String)>, bool) {
    let mut clipped = partial;
    let mut lines = Vec::new();
    let mut records = bytes.split(|&ch| ch == b'\n');
    if partial {
        records.next();
    }
    for line in records.rev() {
        let Ok(record) = serde_json::from_slice::<Message<'_>>(line) else {
            continue;
        };
        if record.kind != "message" || record.content.trim().is_empty() {
            continue;
        }
        let role = match record.role {
            "user" if record.input_intent == Some("command") => "Command",
            "user" if record.input_source == Some("external_agent") => "External agent",
            "user" => "Input",
            "assistant" => "Assistant",
            _ => continue,
        };
        if lines.len() >= 12 {
            clipped = true;
            break;
        }
        let mut chars = record
            .content
            .chars()
            .filter(|c| !c.is_control() || *c == '\n' || *c == '\t');
        let mut body: String = chars.by_ref().take(2000).collect();
        if chars.next().is_some() {
            body.push('…');
            clipped = true;
        }
        if !body.trim().is_empty() {
            lines.push((role, body));
        }
    }
    lines.reverse();
    (lines, clipped)
}

async fn tail(shell: &Shell, path: &str) -> Option<(Vec<u8>, bool)> {
    let file = format!("{path}/machine/tape");
    let size = shell.stat(&file).await.ok()?.length;
    if size == 0 {
        return Some((vec![], false));
    }
    let start = size.saturating_sub(MAX_BYTES);
    let bytes = shell
        .read_range_bounded(&file, start, Some(size - start), MAX_BYTES, TIMEOUT)
        .await
        .ok()?;
    Some((bytes, start != 0))
}

impl AlanIosController {
    pub(super) async fn recent_messages(
        &self,
        shell: &Shell,
        path: Option<&str>,
    ) -> Option<Conversation> {
        let path = path.or(self.snapshot.root_agent.as_deref())?;
        let ws = self
            .snapshot
            .workstreams
            .iter()
            .find(|ws| ws.agent_path == path)?;
        let root = self.snapshot.root_agent.as_deref() == Some(path);
        let client = MobileApClient::new(shell.clone());
        let (bytes, partial) = timeout(TIMEOUT, async {
            let ((bytes, partial), current) = (
                tail(shell, path).await?,
                client.resolve_root_agent().await.ok()?,
            );
            if (current == path) != root {
                return None;
            }
            Some((bytes, partial))
        })
        .await
        .ok()??;
        let (lines, clipped) = parse(&bytes, partial);
        Some(Conversation {
            path: path.to_owned(),
            title: ws.title.clone(),
            root,
            lines,
            clipped,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recent_messages_skip_partial_private_and_non_message_records() {
        let raw = br#"{"kind":"message","role":"user","content":"incomplete first line"}
{"kind":"message","role":"system","content":"private"}
{"kind":"message","role":"user","input_source":"external_agent","content":"first"}
{"kind":"tool","role":"assistant","content":"tool output"}
{"kind":"message","role":"assistant","content":"reply"}
invalid
{"kind":"message","role":"user","input_intent":"command","content":"next"}"#;
        let (lines, clipped) = parse(raw, true);
        assert!(clipped);
        assert_eq!(
            lines,
            vec![
                ("External agent", "first".into()),
                ("Assistant", "reply".into()),
                ("Command", "next".into())
            ]
        );
    }
    #[test]
    fn recent_messages_show_the_bounded_tail_in_order() {
        let raw=(0..20).map(|i|serde_json::json!({"kind":"message","role":"user","content":format!("{i}{}","好".repeat(2030))}).to_string()).collect::<Vec<_>>().join("\n");
        let (lines, clipped) = parse(raw.as_bytes(), false);
        assert!(clipped);
        assert_eq!(lines.len(), 12);
        assert!(lines[0].1.starts_with('8') && lines[11].1.starts_with("19"));
        assert!(
            lines
                .iter()
                .all(|(_, s)| s.chars().count() == 2001 && s.ends_with('…'))
        );
    }
}
