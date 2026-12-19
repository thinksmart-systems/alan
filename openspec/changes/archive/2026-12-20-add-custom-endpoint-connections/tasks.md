## 1. OpenSpec & Architecture Documentation
- [x] 1.1 Create `openspec/changes/add-custom-endpoint-connections/` (`proposal.md`, `design.md`, `tasks.md`, and delta specs for `connection-service`, `provider-connection-contract`, and `file-tree-native-alan-gui`).
- [x] 1.2 Update `CONTEXT.md` to clarify the boundary between first-party provider presets, direct custom endpoints over the four built-in wire protocol drivers, and Quartermaster `q` provider packages.
- [x] 1.3 Add a concise amendment note to `docs/adr/0065-file-native-provider-accounts-quotas-and-routing.md` covering direct custom endpoints, local no-auth, and non-secret `custom_headers`.
- [x] 1.4 Run `just openspec-check` and fix any spec or current-surface guard issues.

## 2. Protocol Drivers, Store, No-Auth & Custom Headers Core
- [x] 2.1 Unblock all four built-in generation wire protocols (`openai_chat`, `openai_responses`, `anthropic_messages`, `gemini_generate_content`) in `resolve_provider_selection` while preserving `pkg:<id>` Quartermaster packages.
- [x] 2.2 Add Gemini custom `base_url` + API-key support across `Config`, `connection_profile.rs`, and `crates/llm/src/factory.rs` without requiring Vertex `project_id`.
- [x] 2.3 Allow `credential_id: None` for loopback or `auth_mode = "none"` `OpenAiChatCompletionsCompatible` and `OpenAiResponses` endpoints and omit empty `Authorization` headers.
- [x] 2.4 Add `custom_headers` JSON map support in `ConnectionProfile.settings` with strict HTTP header validation forbidding auth headers (`Authorization`, `Proxy-Authorization`, `x-api-key`, `x-goog-api-key`, `Cookie`), and propagate `custom_headers` to all four wire clients and `test_connectivity.rs`.
- [x] 2.5 Update `test_connectivity.rs` (Gemini custom `base_url`, no-auth, `custom_headers`, graceful `404`/`405` vs fatal `401`/`403`) and `alan-llmfs` catalog fallback to configured model.
- [x] 2.6 Add behavior-driven unit tests across `alan-llm`, `alan-llmfs`, `alan-agent-engine`, `alan-service-manager`, and `alan-os-host`.

## 3. CLI & TUI Custom Endpoint UX
- [x] 3.1 Implement `alan account add custom` (`--protocol`, `--base-url`, `--model`, `--account`, `--label`, `--header`, `--api-key-stdin` | `--no-auth`, `--default`) and `alan login custom`.
- [x] 3.2 Add `Custom API Endpoint` option and flow to TUI `/login`.
- [x] 3.3 Add CLI/TUI tests covering custom endpoint creation, `--api-key-stdin`, `--no-auth`, and `--header` validation.

## 4. Alan GUI (`apps/alan-gui`) Custom Endpoint Form & Stdin Pipe
- [x] 4.1 Add `run_alan_sync_with_stdin` in `apps/alan-gui/src/cli_bridge.rs` so API keys are piped over child process stdin and never passed in argv or written to GUI files.
- [x] 4.2 Add `+ Custom Endpoint` form in `apps/alan-gui/src/settings/routing.rs` (protocol selector, base URL validation/warning, model ID, masked API key + local no-auth toggle, profile ID/label, repeatable custom headers rejecting forbidden auth headers, `Set as default`, `Save & Test`, secret clearing) and render `driver=` / `endpoint=` metadata in `parsed_profile_row`.
- [x] 4.3 Add unit tests in `apps/alan-gui` verifying argv never contains secrets, forbidden auth header rejection, and `parsed_profile_row` rendering.

## 5. Verification, Review & Archive Readiness
- [x] 5.1 Run `just openspec-check`, `just quality`, targeted workspace `cargo test`, and `apps/alan-gui` offline `cargo test --offline --locked` + `cargo clippy --all-targets --offline --locked -- -D warnings`.
- [x] 5.2 Open PRs (#1425, #1426, #1428, #1429, #1427) with `Operated runtime:` declarations and pass CI; `@codex review` replaced by documented self-review under a user-authorized override while Codex review quota was exhausted.
- [x] 5.3 After merge, sync delta specs into `openspec/specs/{connection-service,provider-connection-contract,file-tree-native-alan-gui}/spec.md` and archive this change under `openspec/changes/archive/YYYY-MM-DD-add-custom-endpoint-connections/`.
