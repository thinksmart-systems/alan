//! Live smoke test against a running terminal `alan` (manual, costs model tokens):
//!
//! ```sh
//! cargo run --example live_smoke -- "<prompt>" [answer]
//! ```
//!
//! Attaches to the first listed instance, submits `<prompt>` through
//! `io/input`, answers the first pending request with `answer` (if given) and
//! prints the resulting projection. The terminal that owns the instance shows
//! the same turn, which is the point: one owner, two views. A `<prompt>` of
//! `-` only answers what is already pending.

use std::time::{Duration, Instant};

use alan_agent_protocol::InputMode;
use alan_gui::{
    client, discovery,
    model::{RequestKind, parse_submission_intent},
};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let prompt = args.next().unwrap_or_else(|| "Reply with: ok".into());
    let answer = args.next();
    let candidate = discovery::discover(&discovery::search_roots())
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("no running alan"))?;
    let session = client::attach(&candidate).await?;
    let agent = session.root_agent().await?;
    let before = session.snapshot(&agent).await?.messages.len();
    let before = if prompt == "-" {
        before.saturating_sub(2)
    } else {
        let (intent, body) =
            parse_submission_intent(&prompt).map_err(|msg| anyhow::anyhow!(msg))?;
        session
            .submit(&agent, intent, &body, InputMode::FollowUp)
            .await?;
        println!("submitted to {agent}/io/input");
        before
    };
    let deadline = Instant::now() + Duration::from_secs(90);
    let mut answered = false;
    while Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let snap = session.snapshot(&agent).await?;
        if let (Some(request), Some(answer), false) = (snap.requests.first(), &answer, answered) {
            let bytes = request.response_bytes(answer);
            let kind = match request.kind {
                RequestKind::Confirmation => "confirmation",
                RequestKind::Input => "input",
            };
            println!(
                "request {} ({}, {kind}) → {}",
                request.id,
                request.raw_kind,
                String::from_utf8_lossy(&bytes)
            );
            session.respond(&agent, &request.id, &bytes).await?;
            answered = true;
            continue;
        }
        let settled = snap.activity == alan_gui::model::Activity::Idle
            && snap.messages.len() >= before + 2
            && snap.requests.is_empty();
        if settled {
            for m in &snap.messages[before..] {
                println!("{:?}: {}", m.role, m.text);
            }
            return Ok(());
        }
    }
    anyhow::bail!("timed out waiting for the turn to settle")
}
