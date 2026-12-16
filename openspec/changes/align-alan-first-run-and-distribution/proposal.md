## Why

The desktop opens on a project picker before a person can write down the task. A first command should work without a model and connecting a model should leave the task unsent.

## What Changes

- Start with the ordinary draft tile. Keep the same draft across project selection and provider setup.
- Reuse CLI-owned browser sign-in and ephemeral Quick Chat. Keep the actual project access visible.
- Verify the installed entry points separately from a development build.

## Impact

- Affected specs: alan-os-desktop-ux
- Affected code: apps/alan-gui, existing host and connection CLI clients
- External delegation, registration and Live Apps remain out of scope.
