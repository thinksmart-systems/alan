## MODIFIED Requirements

### Requirement: Standalone desktop package builds offline outside CLI workspace
The `apps/alan-gui/` Rust package SHALL build and verify offline against the package’s pinned `nsh` macOS crates without adding GUI dependencies to Alan's root `Cargo.toml`, `Cargo.lock`, or `crates/`.

#### Scenario: Offline checks pass cleanly on macOS without root workspace changes
- **WHEN** a developer runs `cargo check --offline --locked`, `cargo test --offline --locked`, and `CARGO_NET_OFFLINE=true nsh check` inside `apps/alan-gui/`
- **THEN** all checks succeed with dependencies provisioned and without network access without linking the GUI into the CLI workspace. The repository size gate also checks the standalone GUI
