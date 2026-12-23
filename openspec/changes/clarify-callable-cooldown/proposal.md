## Why

A transient provider failure can block other Processes sharing the same callable. They currently receive an admission denial without knowing whether a bounded wait can help.

## What Changes

Expose an optional delay in the callable meter. The caller can wait after a definite rejection and must obtain fresh authorization on every retry. A blank model stop cannot acknowledge work.

## Capabilities

### Modified Capabilities

- `llm-file-server` specifies the temporary delay and its limits.

## Impact

Touches the v1 meter, Generation admission and turn recovery. No new credential or persisted state is required.
