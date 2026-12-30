//! Cursor reads use immutable byte offsets for Tape and numeric receipt IDs
//! for actions. A search walks older ranges off the UI thread.
use super::*;
use crate::model::{ActionReceipt, parse_tape_frames};
const CHUNK: u64 = 256 * 1024;
const RECORD_ROWS: usize = 64;
const RECEIPTS: usize = 24;

#[derive(Default, Debug, Clone, PartialEq, Eq, Hash)]
pub struct Request {
    pub actions: bool,
    /// Captured Tape byte length or inclusive receipt ID. None starts a fresh read.
    pub through: Option<u64>,
    pub query: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Entry {
    pub location: String,
    pub label: String,
    pub summary: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub(super) through: u64,
    pub(super) incomplete: Option<String>,
    pub(super) rows: Vec<Entry>,
    pub(super) older: Option<u64>,
    pub(super) scope: String,
}

impl Page {
    // Resolve the live head once. Newer must replay the same boundary even
    // after more records arrive while reading older pages.
    pub(super) fn remember(&self, history: &mut [Request]) {
        if let Some(request) = history.last_mut() {
            request.through = Some(self.through);
        }
    }
}

fn decode(bytes: &[u8], offset: u64) -> Entry {
    let location = format!("machine/tape · byte {offset}");
    if let Some(f) = parse_tape_frames(bytes, 1).pop() {
        let label = if f.is_command {
            "Command"
        } else {
            f.kind.tag()
        }
        .to_owned();
        Entry {
            location,
            label,
            summary: f.summary,
            body: f.body,
        }
    } else {
        let body = String::from_utf8_lossy(bytes).into_owned();
        Entry {
            location,
            label: "Unparsed".into(),
            summary: crate::state::preview(&body, 88),
            body,
        }
    }
}

impl Entry {
    fn matches(&self, needle: &str) -> bool {
        needle.is_empty()
            || [&self.label, &self.summary, &self.location, &self.body]
                .iter()
                .any(|s| s.to_lowercase().contains(needle))
    }
}

// The first line of a nonzero range may be split anywhere, including inside
// a multibyte scalar. Keep that suffix for the next read before decoding.
fn consume(page: &mut Page, bytes: &[u8], offset: u64, needle: &str) -> usize {
    let mut end = bytes.len();
    while end > 0 {
        let limit = end - usize::from(bytes[end - 1] == b'\n');
        let begin = match bytes[..limit].iter().rposition(|&b| b == b'\n') {
            Some(i) => i + 1,
            None if offset == 0 => 0,
            None => break,
        };
        if begin < limit {
            let row = decode(&bytes[begin..limit], offset + begin as u64);
            if row.matches(needle) {
                page.rows.push(row);
                if page.rows.len() == RECORD_ROWS {
                    page.older = (offset + begin as u64 > 0).then_some(offset + begin as u64);
                    return 0;
                }
            }
        }
        end = begin;
    }
    end
}

pub(crate) async fn read(s: &Session, agent: &str, request: Request) -> ResultPage {
    let needle = request.query.trim().to_lowercase();
    let mut page = Page {
        through: 0,
        incomplete: None,
        rows: vec![],
        older: None,
        scope: String::new(),
    };
    if request.actions {
        let ids = s
            .numbered(&format!("{agent}/actions"), 'a')
            .await
            .ok_or("Cannot list action receipts")?;
        page.through = request
            .through
            .unwrap_or_else(|| ids.last().map_or(0, |(_, n)| *n));
        let mut ids = ids
            .into_iter()
            .rev()
            .filter(|(_, n)| *n <= page.through)
            .peekable();
        while let Some((id, _)) = ids.next() {
            let (mut entry, missing) = action(s, agent, &id).await;
            let matched = entry.matches(&needle);
            if !missing.is_empty() {
                let warning = format!("{id} unavailable fields · {}", missing.join(", "));
                page.incomplete.get_or_insert_with(|| warning.clone());
                entry.body.push_str(&format!("\n{warning}"));
            }
            if matched {
                page.rows.push(entry);
                if page.rows.len() == RECEIPTS {
                    page.older = ids.peek().map(|(_, n)| *n);
                    break;
                }
            }
        }
        page.scope = format!("Action receipts · through a{}", page.through);
    } else {
        let path = format!("{agent}/machine/tape");
        let error = |e| format!("Tape unavailable · {e:?}");
        let len = s.shell.stat(&path).await.map_err(error)?.length;
        let mut end = request.through.unwrap_or(len);
        if end > len {
            return Err("Tape shortened. Refresh from latest.".into());
        }
        page.through = end;
        page.scope = format!("Tape · through byte {end}");
        let mut tail = Vec::new();
        while end > 0 {
            let start = end.saturating_sub(CHUNK);
            let mut bytes = s
                .shell
                .read_range_bounded(
                    &path,
                    start,
                    Some(end - start),
                    CHUNK,
                    Duration::from_secs(5),
                )
                .await
                .map_err(error)?;
            if bytes.len() as u64 != end - start {
                return Err("Tape changed while reading".into());
            }
            bytes.append(&mut tail);
            let split = consume(&mut page, &bytes, start, &needle);
            if page.rows.len() == RECORD_ROWS {
                break;
            }
            bytes.truncate(split);
            tail = bytes;
            end = start;
        }
    }
    if !needle.is_empty() {
        page.scope
            .push_str(&format!(" · matching “{}”", request.query.trim()));
    }
    Ok(page)
}

async fn action(s: &Session, agent: &str, id: &str) -> (Entry, Vec<String>) {
    let base = format!("{agent}/actions/{id}");
    let mut fields = Vec::new();
    let mut missing = Vec::new();
    for name in ["name", "status", "result", "output"] {
        fields.push(
            match s
                .shell
                .read_range_bounded(
                    &format!("{base}/{name}"),
                    0,
                    None,
                    4 * 1024 * 1024,
                    Duration::from_secs(4),
                )
                .await
            {
                Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                Err(e) => {
                    missing.push(format!("{name} ({e:?})"));
                    String::new()
                }
            },
        );
    }
    let a = ActionReceipt::from_files(id, &fields[0], &fields[1], &fields[2]);
    let mut body = format!("{} · {}\n{}", fields[0], fields[1], fields[2]);
    if !fields[3].is_empty() {
        body.push_str("\nOutput\n");
        body.push_str(&fields[3]);
    }
    (
        Entry {
            location: format!("actions/{id}"),
            label: id.to_owned(),
            summary: format!("{} · {}", a.status, a.title),
            body,
        },
        missing,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use alan_ap::{Fid, FileKind, FileServer, InProcessTransport, reference::MemFs};

    #[tokio::test]
    async fn retained_work_is_exhaustive_and_searchable_outside_live_budgets() {
        let fs = Arc::new(MemFs::writable());
        let agent = Fid::new(301);
        let machine = Fid::new(302);
        let tape = Fid::new(303);
        let action_dir = Fid::new(304);
        fs.create(Fid::ROOT, agent, "agent", FileKind::Dir)
            .await
            .unwrap();
        fs.create(agent, machine, "machine", FileKind::Dir)
            .await
            .unwrap();
        fs.create(machine, tape, "tape", FileKind::File)
            .await
            .unwrap();
        fs.create(agent, action_dir, "actions", FileKind::Dir)
            .await
            .unwrap();
        async fn add_receipts(fs: &MemFs, actions: Fid, range: std::ops::RangeInclusive<u64>) {
            for i in range {
                let child = Fid::new(305);
                fs.create(actions, child, &format!("a{i}"), FileKind::Dir)
                    .await
                    .unwrap();
                for name in ["name", "status", "result", "output"] {
                    fs.create(child, Fid::new(306), name, FileKind::File)
                        .await
                        .unwrap();
                    fs.clunk(Fid::new(306)).await.unwrap();
                }
                fs.clunk(child).await.unwrap();
            }
        }
        add_receipts(&fs, action_dir, 1..=55).await;
        for fid in [tape, machine, agent] {
            fs.clunk(fid).await.unwrap();
        }
        let s = Session {
            shell: alan_shell::Shell::new(InProcessTransport::new(fs.clone())),
            boot_id: "local".into(),
            runtime_dir: Default::default(),
        };
        let raw=(1..=421).map(|n|format!("{}\n",serde_json::json!({"kind":"message","role":"user","content":format!("样本{n:03} {}", "界".repeat(320))}))).collect::<String>();
        s.shell
            .write("/agent/machine/tape", raw.as_bytes())
            .await
            .unwrap();
        s.shell
            .write("/agent/actions/a1/result", br#"{"sample":"oldest"}"#)
            .await
            .unwrap();
        for (actions, n) in [(false, 421), (true, 55)] {
            let mut request = Request {
                actions,
                ..Default::default()
            };
            let latest = request.clone();
            let mut history = vec![latest.clone()];
            let first = read(&s, "/agent", latest.clone()).await.unwrap();
            first.remember(&mut history);
            let mut found = Vec::new();
            loop {
                let page = read(&s, "/agent", request.clone()).await.unwrap();
                found.extend(page.rows);
                if page.older.is_none() {
                    break;
                }
                request.through = page.older;
                assert!(found.len() < n);
            }
            assert_eq!(found.len(), n);
            for (i, r) in found.iter().rev().enumerate() {
                if actions {
                    assert_eq!(r.label, format!("a{}", i + 1));
                } else {
                    assert!(r.body.starts_with(&format!("样本{:03} ", i + 1)));
                }
            }
            request.through = None;
            request.query = if actions { "OLDEST" } else { "样本001" }.into();
            let hits = read(&s, "/agent", request).await.unwrap().rows;
            assert_eq!(hits, [found.pop().unwrap()]);

            history.push(Request {
                through: first.older,
                ..latest.clone()
            });
            let older = read(&s, "/agent", history[1].clone()).await.unwrap();
            older.remember(&mut history);
            if actions {
                add_receipts(&fs, action_dir, 56..=79).await;
            } else {
                let appended = format!("{raw}{raw}");
                s.shell
                    .write("/agent/machine/tape", appended.as_bytes())
                    .await
                    .unwrap();
            }
            history.pop();
            assert_eq!(
                read(&s, "/agent", history.pop().unwrap()).await.unwrap(),
                first
            );
            assert_ne!(read(&s, "/agent", latest).await.unwrap().rows, first.rows);
        }
        let output = format!("{} OUTPUT-ONLY", "long output ".repeat(1024));
        s.shell
            .write("/agent/actions/a1/output", output.as_bytes())
            .await
            .unwrap();
        let search = |q: &str| Request {
            actions: true,
            query: q.into(),
            ..Default::default()
        };
        let hits = read(&s, "/agent", search("output-only")).await.unwrap();
        assert!(hits.incomplete.is_none());
        assert_eq!(hits.rows.len(), 1);
        assert!(hits.rows[0].body.ends_with(&output));
        let broken = Fid::new(307);
        fs.create(action_dir, broken, "a80", FileKind::Dir)
            .await
            .unwrap();
        fs.clunk(broken).await.unwrap();
        let partial = read(&s, "/agent", search("never-present")).await.unwrap();
        assert!(partial.rows.is_empty());
        assert!(partial.incomplete.unwrap().contains("a80"));
        let hits = read(&s, "/agent", search("output-only")).await.unwrap();
        assert!(hits.incomplete.is_some());
        assert!(hits.rows[0].body.ends_with(&output));
        fs.clunk(action_dir).await.unwrap();
    }
}
