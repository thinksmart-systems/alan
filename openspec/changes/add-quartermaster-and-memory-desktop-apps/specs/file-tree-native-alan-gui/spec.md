## MODIFIED Requirements

### Requirement: Alan GUI projects exclusively over aP without private runtime state
`Alan.app` SHALL operate purely as a native `aP` projection under
`AgentActorView::Client`—including `Quartermaster` (`/mnt/package`) and
`Memory` (`/mnt/mem`)—with no private business database, embedded PTY, ambient
daemon, direct System Store access, or `cli_bridge.rs` package-management
subprocesses. Secret input SHALL stay on the Host credential stdin adapter.

#### Scenario: Closing window vs quitting host-managed App
- **WHEN** a user closes the `Alan.app` window (`⌘W` or close button) vs
  explicitly quitting `Alan.app` (`⌘Q`)
- **THEN** closing the window keeps `Alan.app` and its app-hosted
  `alan host serve` projects running (`keep_alive_on_close`)
- **AND** quitting prompts if any managed project is actively running, then
  closes managed `host serve` stdin pipes for graceful checkpoint/shutdown while
  only detaching externally owned terminal instances without claiming
  persistence if shutdown fails

#### Scenario: Terminal attach targets active Focus via host runtime directory
- **WHEN** the user invokes terminal handoff for the active Focus
  (`/agent/root` or `/agent/<pid>`)
- **THEN** the GUI prepares `alan attach --runtime-dir <dir> --agent <path>`
  from validated Host metadata rather than interpolating projected text into a
  shell or relying on an unsupported socket flag

#### Scenario: Quartermaster tile operates over /mnt/package without CLI subprocesses
- **WHEN** the user opens `Quartermaster`, toggles a package binding, or reads
  a package manual
- **THEN** `Alan.app` performs all reads, event streaming, and commit-on-clunk
  control mutations over the attached `/mnt/package` `aP` tree
- **AND** no `alan q` subprocess is spawned to list, enable, disable,
  uninstall, or install packages
