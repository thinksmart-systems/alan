# File lifetime evidence for #1824

## Failure, release and accounting

A document is staged only by its owner. A rejected chunk poisons that fid even if the bytes already received are a complete message. No write and an explicit zero-byte write have separate tests. The owner still decides whether an empty document has meaning. A control action applied synchronously or an already completed create is outside rollback.

- #1827 moves offset and sequential documents to `alan_ap::Document`. ProcFs, AgentFS, RouteFS, LLM, BranchFS, EditFS, service control files, remote bootstrap, HostFS and Memory retain owner-specific validation. See the owner tests in `29b1c5f09..9fd1d9107` and the frame tests in `crates/ap/tests/wire_transport.rs`.
- #1834 uses a separate Discard operation at every FileServer and actor boundary. `write_v2` prevents either older writer/reader pairing from staging bytes. No retry with a different opcode. The legacy read fixture requires four successful direct releases and another three through the mounted view. Shell, SDK and namespace clients guard acquisition and abandon cancelled operations. Explicit publication is transferred once. Disconnect after dispatch can leave the outcome unknown.
- In `crates/ap/tests/export_lifecycle.rs`, two connections use the same client fid on a shared owner. An abandoned valid prefix is discarded and the explicit control commits once. Separate cases interrupt a submitted commit and a pending document, and inject a malformed frame. MountFs teardown releases uncommitted handles. The Iroh integration case uses the real attachment and checks visible input and reacquisition after reconnect.
- #1835 reserves private bindings before allocating, checks identity after waits and releases only the matching reservation. The wire exporter bounds concurrent calls (256), pending bindings (128), live slots (4096) and retained document and directory bytes (128 MiB) per connection. The byte charge is for logical content including sparse gaps, not process RSS. Temporary IO, allocator slack and framing have separate costs. An eight-byte test shares the grant between cached directory pages and a sparse document, then reuses the grant after drop. One live peer parks three reads, releases and reuses the number, then checks that only the new reader observes the append.
- The MountFs lifecycle Quint model and Rust conformance cases cover reservation, cancellation and later reuse. The iOS test delays a successful walk reply and checks both the wire Discard and resulting owner state. A headless controller test does not qualify the device UI.

## #1827 document owners

Source locations below are relative to `crates/` at `c8f379da5`. Subsequent budget work is listed separately.

`ap/src/document.rs:85–170` centralizes seeding, offset checks, failure, append and finish. A terminal error prevents publication even if a service returns success for cleanup. `ap/tests/wire_transport.rs:698,850` exercise accepted-prefix failures and empty, short and impossible counts. `ap/tests/reference.rs:307,433,556` cover overflowing and sparse offsets and replacement. `routefs/tests/routefs.rs:657–709` repeats the same valid JSON prefix through the actor directly and through a real tagged export/import, checks an exact 1 MiB success, one byte over, retry, discard, duplicate release and exactly one successful route.

| Owner | Regression or evidence |
| --- | --- |
| AgentFS and delegated actor | `agentfs/src/lib.rs:181` and `src/actor_view.rs:119`. See `tests/agent_files/io_and_action_contracts.inc.rs:729,750` and `tests/actor_view.rs:977` for no turn, no empty turn on discard and no restart after an out-of-order chunk. |
| ProcFs | `kernel/src/procfs.rs:121`. See `tests/procfs/lifecycle_and_io_contract.inc.rs:423` for input and `observation_and_namespace_contract.inc.rs:970` for reclaiming a private clone. |
| LLM | `llmfs/src/lib.rs:133`. See `tests/generation/connection_and_request_contract.inc.rs:840–855` and `lifecycle_and_failure_contract.inc.rs:890` for valid prefix, terminal oversize error and no generation on discard. |
| Route, Branch, Edit | `routefs/src/actor.rs:101`, `branchfs/src/state.rs:43`, `editfs/src/lib.rs:160`. See the route test above and rule reservation test immediately after it, `branchfs/tests/branchfs.rs:620` and `editfs/tests/editfs.rs:302`. |
| Host and Memory | `hostfs/src/tests.rs:231,245,689,954` and `memfs/tests/memfs.rs:260,389` cover sparse/seed limits, pre-existing contents, failed multi-chunk writes and discard. The additional Memory budget regression is in `7e14df77d`. |
| Service controls | Within `service-manager/src/`, see `control_fs.rs:683`, `host_mount/file_server.rs:620`, `mcpfs/actor.rs:282`, `local_entry.rs:734–750` and `package/tests/file_surface.rs:66` for failed commands, no mount, sticky failure, no drain and no package dispatch. |
| Remote and GitHub | Within `service-manager/src/`, see `remote_access/tests.rs:905`, `remote_access/security_tests.rs:482,709` and `githubfs/tests.rs:103,166` for failed vs untouched vs empty input, inner-fid cleanup and the overflowing control write. |
| Other users of the same implementation | `service-manager/src/{browserfs/tree.rs:79,desktopfs/tree.rs:182,gdrivefs/tree.rs:64,flat_fs.rs:46}` and `sysfs/src/server.rs:120,282,338` use the shared Document. The inventory found no separate prefix-overflow-retry test per listed owner. Count these as shared primitive and consumer-suite coverage. No claim of a direct × framed cross-product for every owner. |

## Retained snapshots and late completion

The five services with mutable snapshots, the three open-time snapshots in catalog, package and flat services, MCP results, SysFs reads, AgentFS history, Memory queries and one-shot handoffs retain a charge while bytes remain on the fid. A refusal does not consume a pending handoff. Replacing a stale page first returns its existing reservation. The tests at `5a514304b` check full-budget refresh, over-limit refusal and subsequent reuse. MemFs at `7e14df77d` charges the original read-write seed and sparse growth through Document. Real attachment tests filled the 128 MiB budget and showed failure on the prior implementation. AgentFS tests at `04d917641` apply the same checks to paged history. Direct tests using existing dependencies passed 11 aP, 16 MemFs and 53 AgentFS cases. They exclude external providers.

At `6d7c55e9b` both the formal trace and the Rust tests cover an old walk or create returning success after its public fid was cancelled and reused. The result must leave the new binding intact. Three conformance tests passed and the late-reply test passed another 50 iterations. The normal formal gate now runs the MountFs trace as well as its invariants.

## #1845 read measurements

Run the ignored `imported_binary_read_cost` in `crates/shell/tests/read_cost.rs` alone under `/usr/bin/time -l`. The local result and the result through Shell, ImportedFileServer and the framed duplex transport must both equal the original 524,295 bytes including non-UTF-8 values. The artificial delay applies to each request. Compare `241446052` with only the measurement fixture copied in, against `0976b893a`. Both use the same debug build settings on one macOS arm64 workstation.

| ABBA | Reads | Total frames | Wire bytes | Max frame bytes | No delay ms | 5 ms per request ms | Process peak RSS bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| A | 130 | 266 | 1891210 | 14684 | 270.559 | 1249.209 | 8093696 |
| B | 10 | 26 | 1873781 | 234043 | 229.679 | 466.259 | 12894208 |
| B | 10 | 26 | 1873781 | 234043 | 288.020 | 422.243 | 11960320 |
| A | 130 | 266 | 1891210 | 14684 | 207.847 | 1389.702 | 8667136 |

Median latency with delay fell from 1319.456 to 444.251 ms. Without delay it rose from 239.203 to 258.850 ms. Peak RSS increased about 4 MiB in this process. The measurement supports fewer round trips for delayed links. It does not establish lower local latency or lower memory usage. These figures precede the successful-read Clunk compatibility follow-up. JSON framing and the encoded frame ceiling remain unchanged. Union listing tests count scans across pages and check shadowing, generation and revocation.

### Candidate rerun

A second comparison used the very same measurement function from the Shell test (through the end of `imported_binary_read_cost`) in two directly compiled Rust test binaries. Both builds used the same third-party dependencies, compiler and flags. A is `241446052` and B is `411ba7d71`, including the final successful-read close behavior. Each row ran in a new process and checked every byte against both local and remote reads.

| Trial | No delay ms | 5 ms per request ms | Peak RSS bytes |
| --- | ---: | ---: | ---: |
| 1 A | 379.625 | 1228.88 | 8699904 |
| 2 B | 241.728 | 441.177 | 11681792 |
| 3 B | 202.137 | 387.431 | 12075008 |
| 4 A | 290.724 | 1285.465 | 8192000 |
| 5 A | 635.749 | 1542.95 | 7684096 |
| 6 B | 355.919 | 676.974 | 12926976 |
| 7 B | 266.61 | 778.344 | 12779520 |
| 8 A | 531.65 | 1221.594 | 8175616 |

All four A runs took 130 reads and 266 frames (1,891,210 bytes, largest frame 14,684 bytes). All four B runs took 10 reads and 26 frames (1,873,777 bytes, largest frame 234,043 bytes). Delayed median time fell from 1257.17 to 559.08 ms. The no-delay medians were 455.64 and 254.17 ms. The direction changed between experiments on this shared host. Median peak RSS rose from 8,183,808 to 12,427,264 bytes.

A test-only follow-up at `0591b5b33` exercises the one-MiB boundary, one oversized contributing directory, an oversized union of valid sources and cancellation during a second contributor. The original handle can retry and temporary fids are released. All 36 MountFs tests passed and the cancellation test passed 25 further runs. This follow-up used the candidate production sources.

## #1846 duplication and compatibility

The review uses the candidate at 6a6486dd7. CLI optional ranges and stream offsets have different contracts. The finite-slice test exercises an out-of-address-space offset, zero count, a binary subrange and an oversized count.

### Finite reads and Code Mode

`git diff --numstat 0ffde6e0b^ 0ffde6e0b` gives 91 additions and 141 deletions across 23 files under `crates/<crate>/src/`. The 13 private helpers and one public implementation are marked **H**. **I** marks inline copies. Other files supply the shared implementation, update callers or repair the catalog.

| Crate | File and +/− lines |
| --- | --- |
| agentfs | `lib.rs` 8/10 H, `root.rs` 8/7, `root/namespace.rs` 1/7 H |
| ap | `lib.rs` 20/0, `reference.rs` 1/3 I |
| branchfs | `lib.rs` 6/2, `state.rs` 1/7 H |
| editfs | `lib.rs` 5/7 H |
| hostfs | `lib.rs` 4/4, `secret_guard.rs` 0/6 H |
| kernel | `mountfs.rs` 1/7 H, `mountfs/listing.rs` 1/5 I, `procfs/file_server.rs` 7/9 H, `srvfs.rs` 1/3 I |
| llmfs | `server.rs` 3/3, `tree.rs` 1/7 H |
| memfs | `lib.rs` 2/8 H |
| routefs | `actor.rs` 2/8 H |
| service-manager | `companion_term/term_fs.rs` 3/11 H, `host_mount/file_server.rs` 6/8 H, `package/package_fs.rs` 2/10 H |
| sysfs | `util.rs` 2/8 H |
| tools | `codemode/limits.rs` 6/1 |

A source comparison against `0ffde6e0b^` found 14 finite-slice definitions in the affected crates and one at the candidate. The public SysFS function signature and body match `ap/src/lib.rs:52` byte for byte. `sysfs/src/util.rs:38` preserves the public import through a re-export. `service-manager/src/fileserver_util.rs:3–5` still supplies `browserfs/mod.rs:601,640` and `desktopfs/mod.rs:729,762`. Direct production readers include `kernel/src/procfs/file_server.rs:332,357` and `branchfs/src/lib.rs:640`. The finite-read boundary test is `ap/src/lib.rs:61`.

All 13 enum variants had distinct serde strings before the change. Only `TypeError` was missing from the 12-entry lookup list. Comparing those declarations with the candidate found the same 13 strings, all matching `as_str` and all present once in the list. See `tools/src/codemode/limits.rs:166–253,357`. In `e0e556a2d^` the only read of the private `GrepOptions.case_sensitive` field was `let _ = opts.case_sensitive`. Removing the field, initializer and dummy read cost three lines within `e0e556a2d`’s `tools/src/exploration_tools.rs` +35/−80. The public option still builds the regex at lines 70, 174 and 181. Both boolean values and the other filters have assertions in `exploration_tools_tests.rs:61,80,478`.

### Caller and release details

The following are selected **whole-file** additions/deletions from `git diff --numstat 241446052 6a6486dd7`, including related lifecycle work. They span a different range from the table above.

- `Document::write` replaces staging in `routefs/src/actor.rs:445` (33/38) and `kernel/src/procfs/file_server.rs:394,420` (181/209). `FidBuffer::refresh` replaces snapshot assignment in `service-manager/src/browserfs/mod.rs:624` (18/4) and `desktopfs/mod.rs:799` (19/6). The shared `ap/src/document.rs` added 231 lines.
- The two Host consumers are request events and general events. `service-manager/src/host_mount.rs:310–311` (9/73) constructs both. `host_mount/file_server.rs:126–127,302–303` (108/116) binds and reads them separately. Global and PID feeds are scopes of each consumer. `ap/src/stream.rs` (141/85) retains ordinary lossless `Stream`.
- `OwnedFid::write_document` replaces manual cleanup in `shell/src/lib.rs:239` (52/149) and `app-sdk/src/ap_client.rs:85,108` (51/118). `ap/src/server/owned.rs` added 129 lines. `write_chunks` replaces independent splitting in `ap/src/server.rs:735` (132/70) and `service-manager/src/fileserver_service/proxy.rs:98` (9/20). See `ap/tests/wire_transport.rs:698,850` for failures and short counts.
- `export_file_server_until` replaces the SDK’s private `ConnectionScopedFileServer` in `app-sdk/src/export.rs:110` (11/276) and the remote `ABORT_UNCOMMITTED_WRITES` switch in `service-manager/src/remote_access/mod.rs:296` (26/49) and `file_server.rs` (128/146). `ap/src/server/export.rs` added 368 lines. Local and VM exports now rely on the exporter for per-peer release in `os-host/src/local.rs:814` (15/40) and `workstation_vm/host_projection.rs:292,345` (7/12).
- The read loops in shell/src/lib.rs (107,118), shell/src/bounded_read.rs (120) and app-sdk/src/ap_client.rs (59) now use the shared READ_CHUNK_BYTES bound. Two more users of OwnedFid are agent-engine/src/runtime/memory_proposals.rs (395,406) and service-manager/src/process_spawn.rs (94).
- `FileServer` and `FileServerActor` implementers must supply `discard` (`ap/src/server.rs:128` and `actor.rs:95`, the latter 24/2). The former public `MountFs::clunk_all` became `discard_all` in `kernel/src/mountfs.rs:292` (227/326). Whole-view callers are `os-host/src/cow_workspaces/guest.rs:490` (130/55) and `linux_guest.rs:173` (5/5). No references to the retired names remain in `crates`, `apps` or `scripts`. Compare the wire contract in `specs/ap-wire-transport/spec.md` with `ap/tests/export_lifecycle.rs:116,142,168,209`, `ap/tests/wire.rs:219` and `shell/tests/read_cost.rs:76`.

The canonical `editable-buffer-file-server` and `alan-shell` specs still require EditFS and StdioDriver (lines 10 and 85). Both remain public at `editfs/src/lib.rs:174` and `shell/src/lib.rs:464`. Their contracts justify retention independently of default CLI wiring. Active readers in `agent-engine/src/runtime/transition/namespace_environment/` include `tape_files.rs:159` for the current checkpoint, `agent_files.rs:177` for runtime events and `process_files.rs:125` for Process IO events.

Candidate receipts show `just fast-check` passed 7 suites including architecture and dead exports, `just openspec-check` passed 35/35 and `just formal-check` passed 5/5. The comparisons above reconstruct the pre-change dependency surface from Git. They do not establish when the checks first ran, compatibility with out-of-tree Rust implementations or interoperability with released legacy binaries. Full quality, runtime test and E2E outcomes belong to the SHA-specific #1847 record.

## Integration follow-ups

- The old read vocabulary is checked directly and through a union mount. Missing paths bind nothing. An ambiguous IO failure remains subject to cleanup. A successful private read reaches EOF and closes with Clunk. Abandonment uses Discard. A partial frame cancellation test held an extra reference to the import, so cleanup could not rely on dropping the whole client. The original fixture timed out. With the transport close change it passed 30 successive times.
- The iOS controller joins the root lookup, agent list and boot identity. Its cancellation fixture drains independent frames until EOF, requiring exactly one Discard of the held directory and no Clunk on it. Six relinked controller tests passed after correcting a test assumption about sibling frame order. A subsequent Cargo run passed all 133 headless library tests.
- #1836 at `f833f8f57` passed the 170 selected Cargo tests. Finite streams seal and waiters observe final bytes before EOF. Stale offsets on bounded feeds return OffsetExpired. Host event feeds retain 1 MiB per feed, audit retains 1,024 records, the replay window retains 4,096 entries and pending notification delivery is bounded at 256. Processes with open fids remain readable. Recent full history is limited to 128 exited processes. Older compact exit records live for the boot. Lossless process output is not truncated by the event retention policy. This test set does not measure long-running resident memory.
