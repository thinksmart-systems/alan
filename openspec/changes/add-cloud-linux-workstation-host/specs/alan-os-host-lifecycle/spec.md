## ADDED Requirements

### Requirement: Supervisor-managed foreground host supports explicit `--no-stdin-eof` opt-in
`alan host serve` SHALL keep stdin-EOF shutdown by default and SHALL support an
explicit `--no-stdin-eof` flag for service supervisors with `/dev/null` stdin.
With `--no-stdin-eof`, the host SHALL ignore stdin EOF and shut down cleanly on
`SIGINT`, `SIGTERM`, or `SIGHUP` without spawning a background daemon.

#### Scenario: Default `alan host serve` still exits cleanly on stdin EOF
- **WHEN** a parent process launches `alan host serve` without `--no-stdin-eof` and closes its stdin pipe
- **THEN** `alan host serve` flushes checkpoints, stops owned children, cleans up runtime handles, and exits cleanly

#### Scenario: Supervisor-managed `alan host serve --no-stdin-eof` stays alive on `/dev/null` stdin
- **WHEN** a service supervisor starts `alan host serve --remote --no-stdin-eof` with stdin attached to `/dev/null`
- **THEN** the host remains running and serves `namespace.ap.sock` and Iroh `aP` after stdin immediately reaches EOF
- **AND** sending `SIGTERM` triggers orderly checkpointing, remote lease teardown, and clean process exit
