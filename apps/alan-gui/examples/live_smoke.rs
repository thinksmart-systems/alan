//! Manual write smoke. Use an explicitly selected runtime and boot.
//! Prompt submission may incur provider costs. Answer requests separately.
use std::path::Path;
use std::time::{Duration, Instant};

use alan_agent_protocol::{InputMode, UiEvent, UiInputStatus};
use alan_gui::{client, discovery, model::parse_submission_intent};
use anyhow::{Context, Result, bail, ensure};

fn completion(events: &[u8], id: &str) -> Option<UiInputStatus> {
    events.rsplit(|b| *b == b'\n').find_map(|line| {
        if let UiEvent::InputCompleted {
            submission_ids,
            status,
            ..
        } = serde_json::from_slice(line).ok()?
            && submission_ids.iter().any(|s| s == id)
        {
            return Some(status);
        }
        None
    })
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let [dir, boot, agent, action, rest @ ..] = args.as_slice() else {
        bail!(
            "expected <runtime-dir> <boot-id> /agent/<pid> send <prompt> or answer <request-id> <answer>"
        );
    };
    ensure!(
        agent
            .strip_prefix("/agent/")
            .and_then(|p| p.parse::<u64>().ok())
            .is_some_and(|n| n > 0 && *agent == format!("/agent/{n}")),
        "expected a concrete Agent"
    );
    let candidate = discovery::inspect_live(Path::new(dir))
        .map_err(|r| anyhow::anyhow!("cannot attach ({r:?})"))?;
    ensure!(candidate.status.boot_id == *boot, "Host changed");
    let session = client::attach(&candidate).await?;
    let initial = session.snapshot(agent).await?;
    ensure!(initial.child_issue.is_none(), "Agent unavailable");
    let prompt = match (action.as_str(), rest) {
        ("answer", [id, answer]) => {
            let req = initial
                .requests
                .iter()
                .find(|r| r.id == *id)
                .context("request no longer pending on this Agent")?;
            ensure!(req.answerable_here(), "use the terminal for this request");
            session
                .respond(agent, id, &req.response_bytes(answer))
                .await?;
            println!("Wrote response for {id} on {boot} {agent}");
            return Ok(());
        }
        ("send", [prompt]) => prompt,
        _ => bail!("expected send <prompt> or answer <request-id> <answer>"),
    };
    let (intent, body) = parse_submission_intent(prompt).map_err(anyhow::Error::msg)?;
    let write = session
        .submit(agent, intent, &body, InputMode::FollowUp)
        .await?;
    let id = write.id;
    println!("Tracking {boot} {agent} {id}");
    if write.uncertain {
        eprintln!("Write unconfirmed. Watching for evidence without resubmission.");
    }
    let deadline = Instant::now() + Duration::from_secs(90);
    let path = format!("{agent}/machine/ui/events");
    let mut pending = Vec::new();
    while Instant::now() < deadline {
        let events = session
            .shell
            .cat(&path)
            .await
            .map_err(|e| anyhow::anyhow!("cannot verify {id} ({e:?})"))?;
        if let Some(status) = completion(&events, &id) {
            ensure!(
                status == UiInputStatus::Completed,
                "input {id} ended with {status:?}"
            );
            println!("Input {id} completed");
            return Ok(());
        }
        let snapshot = session.snapshot(agent).await?;
        for request in snapshot.requests {
            if !pending.contains(&request.id) {
                println!(
                    "Pending request {} on {agent}. Inspect before answering separately.",
                    request.id
                );
                pending.push(request.id);
            }
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    bail!("No confirmed outcome for {id}. Inspect before retrying.")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn completion_requires_an_exact_id_and_preserves_terminal_status() {
        let events =
            br#"{"type":"input_completed","submission_ids":["mine","other"],"status":"failed"}
{"type":"input_completed","submission_ids":["mine-later"],"status":"completed"}"#;
        assert_eq!(completion(events, "mine"), Some(UiInputStatus::Failed));
        assert_eq!(completion(events, "missing"), None);
    }
}
