# Spec Delta

## ADDED Requirements

### Requirement: In-process `EmbeddedAlan` is deprecated for vertical app integration
In-process `EmbeddedAlan` (`crates/os-host/src/embed`) SHALL be deprecated for vertical application integration in favor of `alan-app-sdk` (`AlanRuntime` + `serve_fileserver_unix` over `aP` Unix sockets per ADR-0069) and retained strictly as an internal `alan` in-memory test harness.

#### Scenario: Vertical applications integrate via `alan-app-sdk` instead of linking `alan-os-host`
- **WHEN** a vertical Alan App (`M3`, `Cadio`, `Slowpage`) integrates with Alan
- **THEN** it depends on `alan-app-sdk` (`alan-ap` only) rather than linking `alan-os-host` or calling `EmbeddedAlan::boot`
- **AND** internal `alan` test suites may continue using `EmbeddedAlan` as an in-memory harness
