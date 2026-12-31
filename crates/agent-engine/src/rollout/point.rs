//! Immutable, bounded Tape segments. A Workstream owns selection. Object
//! names prove integrity only, and are never accepted as client paths.
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{AgentMachineMeta, MessageRecord, RolloutItem, TurnContextItem};
use crate::tape::{ContentPart, Message};

pub(crate) const SEAL: &str = "agent_tape_closed_v1";
const MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_DEPTH: usize = 128;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Segment {
    version: u8,
    source: AgentMachineMeta,
    parent: Option<String>,
    delta: Vec<MessageRecord>,
    context: Option<TurnContextItem>,
}

/// Only these facts may cross into a fresh execution. In particular,
/// provider handles, events, effects and wait records have no representation.
pub(crate) struct Prefix {
    pub root: String,
    pub count: usize,
    pub context_inherited: bool,
}

pub(crate) fn path(dir: &Path, root: &str) -> Result<PathBuf> {
    ensure!(
        root.len() == 64
            && root
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
        "invalid Tape point"
    );
    Ok(dir.join(format!("{root}.point")))
}

fn hash(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn read(dir: &Path, root: &str, remaining: &mut usize) -> Result<Segment> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path(dir, root)?)?;
    ensure!(file.metadata()?.is_file(), "invalid Tape object");
    let mut bytes = Vec::new();
    file.take(*remaining as u64 + 1).read_to_end(&mut bytes)?;
    *remaining = remaining
        .checked_sub(bytes.len())
        .context("Tape prefix too large")?;
    ensure!(hash(&bytes) == root, "Tape point damaged");
    let segment: Segment = serde_json::from_slice(&bytes)?;
    ensure!(
        segment.version == 1 && !segment.delta.is_empty(),
        "invalid Tape segment"
    );
    Ok(segment)
}

fn materialize(dir: &Path, root: &str) -> Result<(Segment, usize, usize)> {
    let mut remaining = MAX_BYTES;
    let mut head = read(dir, root, &mut remaining)?;
    let mut segments = vec![std::mem::take(&mut head.delta)];
    let mut next = head.parent.take();
    while let Some(parent) = next {
        ensure!(segments.len() < MAX_DEPTH, "Tape ancestry too deep");
        let ancestor = read(dir, &parent, &mut remaining)?;
        segments.push(ancestor.delta);
        next = ancestor.parent;
    }
    let depth = segments.len();
    head.delta = segments.into_iter().rev().flatten().collect();
    Ok((head, depth, remaining))
}

fn publish(dir: &Path, segment: Segment, remaining: usize) -> Result<String> {
    let bytes = serde_json::to_vec(&segment)?;
    ensure!(bytes.len() <= remaining, "Tape prefix too large");
    let root = hash(&bytes);
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(&bytes)?;
    file.as_file().sync_all()?;
    if let Err(error) = file.persist_noclobber(path(dir, &root)?) {
        if error.error.kind() != std::io::ErrorKind::AlreadyExists {
            return Err(error.error.into());
        }
        let mut limit = MAX_BYTES;
        read(dir, &root, &mut limit)?;
    }
    #[cfg(unix)]
    std::fs::File::open(dir)?.sync_all()?;
    Ok(root)
}

pub(crate) fn eligible(messages: &[Message]) -> bool {
    matches!(messages.last(), Some(Message::Assistant { .. }))
        && messages.iter().any(Message::is_user)
        && messages.iter().all(|message| {
            match message {
                Message::User { .. } => (),
                Message::Assistant { tool_requests, .. } if tool_requests.is_empty() => (),
                _ => return false,
            }
            message
                .parts()
                .iter()
                .all(|part| matches!(part, ContentPart::Text { .. }))
        })
}

pub(crate) fn proof(id: &str, messages: &[Message], context: Vec<[&str; 5]>) -> Result<String> {
    Ok(hash(&serde_json::to_vec(&(SEAL, id, messages, context))?))
}

/// Seal the final completed turn from the exact bytes checked at settlement.
/// A new recorder may carry old closure events. Bind the proof to this run.
pub(crate) fn seal(
    dir: &Path,
    bytes: &[u8],
    previous: Option<&str>,
) -> Result<alan_agent_protocol::TapePoint> {
    ensure!(bytes.ends_with(b"\n"), "incomplete Tape");
    let mut items = bytes
        .split(|&b| b == b'\n')
        .filter(|s| !s.is_empty())
        .map(serde_json::from_slice::<RolloutItem>);
    let Some(RolloutItem::AgentMachineMeta(source)) = items.next().transpose()? else {
        anyhow::bail!("missing Tape source")
    };
    let mut context = None;
    let mut parent = None;
    let mut messages = Vec::new();
    let mut closure = None;
    for (index, item) in items.enumerate() {
        match item? {
            RolloutItem::TapeBaseV1 { root } if index == 0 => parent = Some(root),
            RolloutItem::Message(record) => {
                messages.push(record);
                closure = None;
            }
            RolloutItem::TurnContext(item) => {
                context = Some(item);
                closure = None;
            }
            RolloutItem::Event(event) if event.event_type == SEAL => closure = Some(event.payload),
            RolloutItem::AgentMachineMeta(_)
            | RolloutItem::TapeBaseV1 { .. }
            | RolloutItem::Compacted(_)
            | RolloutItem::ToolCall(_)
            | RolloutItem::Effect(_) => anyhow::bail!("unsupported Tape boundary"),
            _ => (),
        }
    }
    let closure = closure.context("no closed Tape boundary")?;
    if let Some(root) = &parent {
        let (mut base, _, _) = materialize(dir, root)?;
        base.delta.append(&mut messages);
        messages = base.delta;
        context = context.or(base.context);
    }
    let rich = messages
        .iter()
        .map(|m| m.message.clone())
        .collect::<Option<Vec<_>>>()
        .context("missing Tape message")?;
    for (record, message) in messages.iter().zip(&rich) {
        let canonical = super::RolloutRecorder::message_record_from_tape_message(message);
        ensure!(
            canonical.role == record.role
                && canonical.content == record.content
                && canonical.tool_name == record.tool_name,
            "inconsistent Tape projection"
        );
    }
    let fields = context
        .iter()
        .flat_map(|item| &item.context_items)
        .map(|c| [c.id.as_str(), &c.kind, &c.title, &c.content, &c.fingerprint])
        .collect();
    ensure!(
        eligible(&rich) && closure == proof(&source.rollout_id, &rich, fields)?,
        "Tape coverage mismatch"
    );
    let parent = previous.map(str::to_owned).or(parent);
    let mut remaining = MAX_BYTES;
    if let Some(root) = &parent {
        let (base, depth, budget) = materialize(dir, root)?;
        ensure!(
            depth < MAX_DEPTH
                && base.delta.len() < messages.len()
                && base
                    .delta
                    .iter()
                    .zip(&messages)
                    .all(|(old, new)| old.message == new.message),
            "Tape prefix diverged"
        );
        messages.drain(..base.delta.len());
        remaining = budget;
    }
    let through_turn = rich.iter().filter(|message| message.is_user()).count();
    let recorded_at = messages
        .last()
        .context("missing final message")?
        .timestamp
        .clone();
    let root = publish(
        dir,
        Segment {
            version: 1,
            source,
            parent,
            delta: messages,
            context,
        },
        remaining,
    )?;
    Ok(alan_agent_protocol::TapePoint {
        root,
        through_turn,
        recorded_at,
    })
}

pub(super) async fn expand(
    path: &Path,
    mut items: Vec<RolloutItem>,
) -> Result<(Vec<RolloutItem>, Option<Prefix>)> {
    let root = if path.extension().is_some_and(|ext| ext == "point") {
        path.file_stem()
            .and_then(|s| s.to_str())
            .context("invalid point name")?
            .to_owned()
    } else if let Some(RolloutItem::TapeBaseV1 { root }) = items.get(1) {
        ensure!(
            matches!(items.first(), Some(RolloutItem::AgentMachineMeta(_))),
            "missing branch metadata"
        );
        let root = root.clone();
        items.remove(1);
        root
    } else {
        ensure!(!items.iter().any(is_base), "misplaced Tape root");
        return Ok((items, None));
    };
    ensure!(!items.iter().any(is_base), "duplicate Tape root");
    let dir = path.parent().context("missing store")?.to_owned();
    let key = root.clone();
    let (base, _, _) = tokio::task::spawn_blocking(move || materialize(&dir, &key)).await??;
    let count = base.delta.len();
    let mut records = vec![if items.is_empty() {
        RolloutItem::AgentMachineMeta(base.source)
    } else {
        items.remove(0)
    }];
    records.extend(base.delta.into_iter().map(RolloutItem::Message));
    let context_inherited = base.context.is_some()
        && !items
            .iter()
            .any(|item| matches!(item, RolloutItem::TurnContext(_)));
    records.extend(base.context.map(RolloutItem::TurnContext));
    records.extend(items);
    Ok((
        records,
        Some(Prefix {
            root,
            count,
            context_inherited,
        }),
    ))
}

fn is_base(item: &RolloutItem) -> bool {
    matches!(item, RolloutItem::TapeBaseV1 { .. })
}
