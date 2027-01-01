## Why

Extract a function while developing Alan and a valid batch can fail at
64 rows. The error leaves the author guessing which helper to investigate.
A command author also needs the fields available at the actual use site.

## What Changes

- Preserve bounded evaluation when extracting batch helpers.
- Locate incorrect definitions and examples without copying their inputs.
- Describe the data that a command really sees. Keep ordinary JavaScript
  reusable across one-off and saved work. Offer an existing rule in source
  form only after comparing it with the original.

## Capabilities

### Modified Capabilities

- `alan-os-desktop-ux` covers reusable commands and their checks.

## Impact

The shared evaluator, authoring tools and consuming clients. Keep all
previous revisions readable. No new syntax, runtime, installation rights
or automatic adoption. The [qualification plan](../2026-12-31-qualify-alan-self-hosting/roadmap.md#five-problems-to-give-alan)
owns the separate claim about who produced the changes.
