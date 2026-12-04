# Alan.app v0.2 — live HITE companion (nsh 0.8.0)

A pure-Rust NSH 0.8.0 macOS workbench that attaches to `alan` instances you
already run in a terminal. The surface pairs tactile classic-Macintosh material
(warm paper with subtle grain, crisp hairlines, layered shadows, title-bar
pinstripes, Klein blue accent) with modern progressive disclosure: cross-instance
**Needs You** triage, inline decision cards with expandable `Details`,
`nsh_base::text_view` Markdown rendering, collapsed action receipts, and a
collapsible `alan9` X-Ray drawer.

## What it does

- **Lists, never auto-attaches.** `Scan` lists running instances by validating
  each `$TMPDIR/alan-*/Alan OS/host.json` and `/tmp/alan-*/…` exactly as
  `alan attach` does (owner, `0600`, `ready`, protocol ≥ 4, live pid). Attaching
  is always a click (or `alan-gui --attach <runtime-dir>`).
- **aP only.** Each attachment is the processless client attachment
  (`{"op":"attach_client"}` on `namespace.ap.sock`, boot-id verified). The only
  writes are the Client-view owner contracts: `io/input`, `machine/ctl`
  (`interrupt`) and `requests/<id>/response`. No private database, no daemon,
  no System Store or Host file reads.
- **Events are hints.** `events`, `requests/events` and `actions/events` are
  tailed from their live edge; any byte triggers one bounded, coalesced re-read
  of `machine/tape`, `machine/ui/*`, `requests/*` and `actions/*`. `io/output`
  streams live assistant Markdown until the Tape commits it.
- **Closing detaches.** Quitting or `Detach` drops the aP session; the instance
  keeps running in its terminal. `Open in terminal` copies
  `alan attach --runtime-dir <dir> --agent /agent/<pid>` to the clipboard.

| Zone | Source |
| --- | --- |
| Needs You | pending `requests/*` across attached instances |
| Sessions / Running in terminals | attachments · validated `host.json` listing |
| Decision card | `kind`, `prompt`, `options` (`Details` reveals `details.policy.reason`, capability, source path) |
| Transcript | `machine/tape` messages + live `io/output` rendered via `nsh_base::text_view` |
| Plan · Actions | `machine/ui/plan` · collapsed `actions/<id>/{name,status,result}` |
| X-Ray (`⌘I`) | `machine/ui/{activity,queue,usage,budget}`, `/mnt/host-mount/grants` |

Confirmations answer `{"choice":"<option>"}`; single-question forms answer
`{"<id>": <value>}`; free-text yields answer plain text — the same encodings
as the TUI. Multi-field forms show “answer in the terminal”. Host Mount approval
uses the Host's native command plane, not aP, so it stays in the terminal.

## Build and verify

From `apps/alan-gui/` (own Cargo workspace; links only `alan-ap`,
`alan-shell` and `alan-agent-protocol` by path):

```sh
cargo test --offline --locked
cargo clippy --offline --all-targets -- -D warnings
CARGO_NET_OFFLINE=true nsh check
cargo run --offline                       # window
cargo run --offline -- --probe            # headless projection of every listed instance
cargo run --offline --example live_smoke -- "<prompt>" [answer]   # live write path (costs tokens)
```

Shortcuts: `⌘K` command palette (`Esc` closes), `⌘I` toggle X-Ray, `⌘J` jump to
next decision, `⌘.` stop focused run, `⌘1–9` switch attached session, `⌘R` scan
for running instances, `⌘⇧C` copy `alan attach` command. See the
[OpenSpec change](../../openspec/changes/add-file-tree-native-alan-gui/design.md)
for gates that remain open.
