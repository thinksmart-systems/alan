## Implementation

- [x] Remove domain navigation and reconcile the desktop and Dock by machine.
- [x] Resolve draft placement and project from focused work and guard explicit starts.
- [x] Preserve global requests, live Monitor rows and saved work discovery.
- [x] Expose process mounts through Files and distinguish Host grants and client access.
- [x] Synchronize ADR-0068, vocabulary, desktop guide and current requirements.

## Verification

- [x] Verify cross-machine focus, drafts, process identity, saved work and decisions.
- [x] Exercise native desktop controls with an isolated Host and no paid turns.
- [x] Run repository checks and document remaining platform boundaries.

### Evidence and limits

- The GUI harness checks project-bound drafts, identical PIDs on different
  boots, delayed Files responses, cross-machine decisions and archived work.
- A fresh macOS Alan Dev window on a disposable Host showed one idle Root.
  Opening its process mounts, filtering to a stopped VM and returning to
  All Machines preserved the process, Context tab and visible Resources tile.
  While empty the desktop reported no command target. The mount list and Raw
  view read the same file. The isolated Host and test profile were removed.
- The offline product gate covers cold launch, project decisions, scoped
  history, transfer and supervision with a scripted provider. The Host
  recovery test checks the reported Host mount count before and after revoke.
- Live VM execution, a second physical device, transport changes, remote
  export expiry and foreground Companion revocation were not exercised on
  hardware. Unknown mount provenance and lease status stay unknown.
