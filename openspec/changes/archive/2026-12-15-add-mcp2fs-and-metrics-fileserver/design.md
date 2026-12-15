# Design: `mcp2fs`, `/mnt/metrics`, and Per-Workstream Mount Allowlists

## Architecture

This change extends Alan's existing `kind = "fileserver"` and `aP` namespace contracts without introducing a separate `/dev` hierarchy or new package kind.

### 1. `mcp2fs` Bridge (`/mnt/mcp/<server>/`)

- Implemented as an `ActorFileServer` adapter in `crates/service-manager` wrapping an ordinary governed MCP server process.
- File layout per mounted MCP server `<server>`:
  - `README`: compact one-paragraph summary and directory index.
  - `status`: JSON health/connection state.
  - `tools/`: directory listing tool names. Each `tools/<name>/schema.json` returns the tool's JSON Schema on demand.
  - `call` accepts a bounded request with tool identity, schema revision, arguments and effect ID. Commit once on clunk. Correlate structured results and redacted receipts to the request and caller.
  - `events`: NDJSON stream of call completions and errors.
- Because schemas are read only when an agent inspects `tools/<name>/schema.json`, mounting servers injects no tool schemas into the initial prompt.

### 2. `/mnt/metrics` Telemetry FileServer

- Read-only `FileServer` hosted by `AlanOsHost` projecting live instance state:
  - `/mnt/metrics/summary.json`: aggregate tokens, cost, context utilization, active/idle workstream counts, and budget caps.
  - `/mnt/metrics/workstreams/<name>.json`: per-workstream usage, duration, status, and latest rollout metrics.
  - `/mnt/metrics/events`: live NDJSON telemetry stream suitable for `tail -f` and `Alan.app` / live `.nshpkg` dashboards.
- Scoping & retention:
  - The service lives in the Host for one Boot. Login Clients (`AgentActorView::Client` over `namespace.ap.sock`) see the Boot aggregate; each interactive Root sees its family; a delegated child gets a new private read-only instance before Agent startup (omitting `/mnt/metrics` excludes the service). Both documents and events are computed in that scope so no global sequence or hidden-row total crosses scopes.
  - `workstreams/<name>.json` opens the latest retained Process of that name (`@<pid>.json` for unnamed Processes). A walk binds the Process identity and open pins document bytes across pagination; exit closes the Process's own view and leaves an exited row with fixed duration in enclosing scopes.
  - `events` carries a scope-local increasing sequence and rotates at 256 KiB (`{"reopen":true}\n` + epoch bump; `Node::Events` Qid version stays stable across normal appends and advances only at rotation). Each view admits up to 128 handles and retains up to 256 Processes (evicting exited rows first, or announcing capacity loss and marking `partial: true`).
  - Missing measurements or overflow stay `null` and mark `partial: true` rather than fabricating zeroes; `slo_status` stays `null` without a configured SLO source. No prompts, tool arguments, credentials, or Host paths enter this projection.

### 3. Per-Workstream Mount Allowlists

- Workstream spawn parameters accept `allowed_mounts: Vec<String>` intersected with the caller’s delegable authority and child policy. Preserve mandatory runtime bindings and omit optional services unless explicitly delegated.
- `alan-kernel` constructs the child's namespace with only the explicitly granted `/mnt/<service>` mounts; accessing an unmounted service returns `NotFound` at the kernel namespace boundary.

Boot units can project `/mnt` read-only and then project an individual service
with its authorized access. The last declaration for the same source mount
and target replaces its earlier copy. Preserve separate union contributors,
aliases and narrower descendant access. An implicit duplicate must never
supply a second route to an omitted or narrowed service.

### 4. Vertex AI Catalog & Optional `/mnt/media`

- Keep `crates/llm/src/gemini_catalog.rs` dynamically discovering official `gemini-*` models while refreshing `VERTEX_BASELINE_MODEL_SLUGS` for offline/Express fallback.
- Optional `media-fileserver` (`/mnt/media`) runs as a standard `kind = "fileserver"` package on the Host, reusing the configured Vertex AI Connection profile so credentials never enter child workstreams or containers.

#### Vertex catalog refresh

The offline and Express fallback follows Google's [model lifecycle](https://docs.cloud.google.com/gemini/platform/models/model-versions) for stable general-purpose `generateContent` models. Recheck the [thinking levels](https://docs.cloud.google.com/gemini/platform/models/capabilities/thinking) when changing the default. In particular, `gemini-3.7-flash` and `gemini-3.8-flash` reject `minimal` thinking; the catalog and structured-output request encoder must agree on the lowest supported level (`low`).

Use `gemini-3.8-flash` for newly defaulted profiles. Keep configured slugs intact and permit live discovery of additional official models. Availability still depends on region and account; a fallback entry does not qualify access or silently replace a user's retired selection.

#### Optional `media-fileserver` (`/mnt/media`) package contract

`media-fileserver` is an optional `kind = "fileserver"` export with service ID `media`, activated on the Host. It is absent from the default namespace. Installing a package with that name confers no Connection authority. This specifies the contract for an implementation without shipping a speculative single-consumer media package or making external generation requests:

1. **Explicit binding & least privilege**: An operator binds the trusted package revision and a configured Vertex profile to a project. Require network authorization for the selected provider endpoint and an explicit `/mnt/media` grant. Only an authorized writer can submit; a missing mount returns `NotFound`. Read-only access permits discovery, never generation. No child inherits `/mnt/media` through a wildcard or acquires its parent's receipts.
2. **Inert discovery**: Read `README`, `status`, and `schema.json` without resolving credentials, calling a provider, or listing private profiles. The schema declares the operations and bounds available for this binding. No request may supply a profile override, key, URL, arbitrary Host path, or HTTP headers.
3. **Governed `call` & durable effect identity**: Write one bounded JSON request to `call` and clunk. The effect UUID, operation, selected media model, and arguments identify the requested work. Check schema, cost budget, policy, and any required HITE approval against that exact payload. Revalidate the caller, package, grant, and Connection selection before spending. Reserve the effect durably before sending; a retry through any adapter returns the recorded outcome, rejects changed arguments, or requires reconciliation of an unknown send.
4. **Host-owned credentials (ADR-0051)**: Following [ADR-0051](../../../docs/adr/0051-connection-service-owns-profiles-host-adapters-own-secrets.md), Connection Service resolves profile metadata and its bound Host adapter performs the authenticated request. A package process has no access to the secret store. Never copy tokens into environment variables, manifests, standard streams, Agent files, logs, or containers. Without an authorized Host adapter, refuse the request before dispatch.
5. **Bounded asset delivery & revocation**: The Host validates the returned media type and size and stores the asset under the caller's authority. The sole successful payload in this scope's `results` is an opaque asset reference correlated with the effect UUID; `events` carries redacted status and correlation data. No inline provider bytes, presigned URL, or raw error body is returned as a result. Opening a reference requires a separate current read grant, and grant loss revokes access on existing handles.

To qualify a future `media-fileserver` package implementation, exercise an isolated Connection and a counting provider: verify zero sends on unmounted, read-only, denied, expired, or mutated requests; one send and one reference on approval (including a duplicate via the command adapter); no resend on retry of an interrupted send with the same UUID; absence of test-secret and response-body markers in Agent views and receipts; and handle revocation on grant loss.

### 5. Discovery and execution

[OpenAI mcpfs](https://github.com/openai/mcpfs) separates a common virtual tree from FUSE and virtiofs adapters. Reuse the discovery pattern with Alan's own aP transport. Keep native domain trees such as `/mnt/github` independent. The outward `alan mcp-serve` control plane remains a separate direction.

Index visible `resources/`, `skills/` and tools on demand. Scope search, pagination, caches and negative results by server identity, connection, grant revision and catalog generation. Encode names reversibly, disambiguate collisions and reject traversal. Refresh after server change, reconnect or expiry. Treat descriptions and Skill content as untrusted data. Exposing a Skill never installs or activates it.

Optional `/bin` adapters use the identical call path. A read-only mount cannot by itself authorize running a command. Validate current visibility, schema, limits and approval before dispatch. Preserve durable effect identity on timeout and reconcile with the owner. Direct mode remains an explicit alternative without duplicate exposure.

## Child service selection

Use `spawn_subagent.allowed_mounts` on input and
`SpawnSpec.runtime_overrides.allowed_mounts` at the Process boundary.
An omitted list serializes as before. Accept up to 16 distinct exact
`/mnt/<service>` or `/mnt/mcp/<server>` paths. Reject aliases, reserved
runtime names, globs and overlaps with requested Host Mounts. Project
directories continue to require explicit Host grants. A syntactically valid
name proves no authority. The parent must have the exact mount, the child
must be allowed the requested access and the service owner must identify
the backing as a live delegable service before launch.

## Requesting a tool through the bridge

Enable discovery with `alan q enable fixture --mcp2fs`. To also accept
requests, explicitly add `--allow-calls` and launch a persistent bound
project Root. This mode replaces the direct projection on next launch.
A delegated child or additional interactive session only gets discovery
on its own connection. A local client submits to the primary Root, never
to whichever view currently has focus.

1. Read `/mnt/mcp/demo/tools/<entry>/metadata.json` and `schema.json`.
   Use the original name in metadata, including punctuation. The revision
   is the lowercase SHA-256 of the exact schema bytes.
2. Supply one JSON object of at most 64 KiB on stdin to either
   `alan ns write /mnt/mcp/demo/call` or `alan ns mcp-call demo`.
   Set `version` to 1, `effect_id` to a fresh non-nil UUID, `tool` to the
   original name, `schema_revision` to that revision and `arguments` to
   the input object. Preserve the ID and payload across retries.
3. Clunk queues one request. A successful write establishes queue
   admission only. The owning Machine evaluates its budget, policy,
   review and confirmation rules. A confirmation applies once. Recheck
   the project, package grant, connection and exact schema before
   dispatch. Decline ambiguous canonical policy names.
4. Follow `events` for redacted NDJSON by effect ID. Reopen on a rotation
   marker and check sequence numbers for gaps. Read the private
   `results` snapshot on the same attachment for untrusted data. It
   retains at most 16 recent result rows up to 64 KiB each. An oversized
   result is indicated on the receipt. Never activate embedded text.

The Host reserves the identity in durable metadata immediately before
sending. A different principal, grant, revision, tool or payload cannot
reuse the reservation. A duplicate can recover a terminal receipt
without replaying the operation or republishing result bytes. An
ambiguous transport, malformed result or interrupted send leaves
`unknown`. Seek evidence from the owning service before deciding on
any new effect. No adapter automatically resends an unknown effect.
`not_dispatched` only describes a specific rejected submission. It
cannot clear an earlier reservation. Receipts exclude arguments,
remote content, credentials and raw error text. Policy review still
receives the exact tool arguments.
