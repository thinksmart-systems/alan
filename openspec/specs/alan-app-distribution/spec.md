# alan-app-distribution Specification

## Purpose
Distinguish the NSH workbench and its bundled CLI (ADR-0064) from the
retired terminal-host desktop (ADR-0054).

## Requirements

### Requirement: The release manifest selects the optional NSH companion
On a macOS target with a published app archive, the remote installer SHALL
support the verified Alan.app bundle and its CLI. Standalone CLI use SHALL
remain independent of the GUI. Installation SHALL NOT start a Host or grant
project access. This does not revive Sparkle, appcasts or the legacy shell.

#### Scenario: A published macOS app is selected
- **WHEN** the user installs the default app-enabled release on a supported target
- **THEN** the app includes the NSH executable and `Contents/Resources/bin/alan`
- **AND** the installer links the CLI entry point to that bundled binary

#### Scenario: CLI-only installation
- **WHEN** the user selects `--no-app` or the release has no matching app and no app is required
- **THEN** the standalone CLI archive can be installed without Alan.app

#### Scenario: The requested package is unavailable
- **WHEN** the user requires `--app` and the manifest has no matching app archive
- **THEN** installation refuses instead of silently selecting a CLI-only package
