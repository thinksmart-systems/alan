# Simplify machine navigation

## Why

The desktop combined machine filters, project choice and a process's namespace.
The same boot can host unrelated projects and the same PID can exist on several
machines. Inferring a target from a directory risks opening the wrong Agent.

## What Changes

- Replace the Host and domain picker with a flat machine filter. Keep lifecycle
  controls explicit and the global decision queue reachable.
- Resolve creation from the target tile. Keep saved work out of execution counts.
- Open process mounts through the existing Files reader. Distinguish client
  visibility, Host grants, mount modes and service access.

## Impact

- Affected specs: alan-os-desktop-ux, alan-gui-pro-workbench.
- Affected code: Alan desktop, Quick Open, Files and continuity display text.
- Retain the existing disclosure control ID. Its scope kind is now all or host.
  No changes to the kernel, authority model, wire format or stored layout.
