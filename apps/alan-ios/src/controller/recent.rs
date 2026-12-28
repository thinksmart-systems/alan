//! A bounded read of admitted messages on the selected Process. Never mix the
//! workstation Tape with local submission receipts or consume the output cursor.
use super::AlanIosController;
use crate::ap_model::MobileApClient;
use alan_agent_protocol::continuity::Observation;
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
    pub(crate) evidence: Option<(std::sync::Arc<Observation>, String)>,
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
    pub(super) async fn inspect_evidence(
        &self,
        shell: &Shell,
        path: &str,
        expected: std::sync::Arc<Observation>,
    ) -> Option<Conversation> {
        let (current, _) = self
            .snapshot
            .workstreams
            .iter()
            .find(|ws| ws.agent_path == path)?
            .continuity
            .as_ref()?;
        if !current.same_source(&expected) {
            return None;
        }
        timeout(TIMEOUT, async {
            let proof = receipt(shell, path, &expected).await?;
            let mut view = self.recent_messages(shell, Some(path)).await?;
            // Do not attach the conversation to evidence read across a restart.
            let after = observe(shell, path).await?;
            if !expected.same_source(&after) {
                return None;
            }
            view.evidence = Some((expected, proof));
            Some(view)
        })
        .await
        .ok()?
    }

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
            evidence: None,
        })
    }
}

async fn observe(shell: &Shell, path: &str) -> Option<Observation> {
    let boot = shell.cat("/proc/host/boot_id").await.ok()?;
    let bytes = shell
        .read_range_bounded(
            &format!("{path}/machine/ui/continuity"),
            0,
            None,
            16384,
            TIMEOUT,
        )
        .await
        .ok()?;
    Observation::parse(&bytes, std::str::from_utf8(&boot).ok()?.trim(), path)
}

// Show the status and provenance, never unrestricted tool output or arguments.
async fn receipt(shell: &Shell, path: &str, expected: &Observation) -> Option<String> {
    let current = observe(shell, path).await?;
    if !expected.same_source(&current) {
        return None;
    }
    let source = current.evidence();
    let status = match current.action_id() {
        Some(id) => {
            let bytes = shell
                .read_range_bounded(
                    &format!("{path}/actions/a{id}/status"),
                    0,
                    None,
                    128,
                    TIMEOUT,
                )
                .await
                .ok()?;
            match std::str::from_utf8(&bytes).ok()?.trim() {
                "completed" => "Action completed",
                "failed" => "Action failed",
                "cancelled" | "rejected" => "Action stopped",
                _ => "Outcome unconfirmed",
            }
        }
        None => "Recorded work",
    };
    let detail = match shell.stat(&source).await {
        Ok(stat) if stat.length > 0 => format!("{} bytes", stat.length),
        _ => "No receipt available".into(),
    };
    let lines = current.summary(true, None);
    Some(format!(
        "{}\n{status} · {detail}\n{source}\n{}",
        lines[0], lines[3]
    ))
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
