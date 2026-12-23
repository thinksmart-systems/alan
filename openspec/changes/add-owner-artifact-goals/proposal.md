## Why

A completed Agent turn may leave valid JSON at the wrong location. Compaction may also remove an earlier correction. The owner needs a stable objective and a way to check the actual output independently of the answer.

## What Changes

- Add owner commands to create, show, replace and check a saved goal.
- Let a scoped MCP caller explicitly reference an objective at submission.
- Keep artifact evidence separate from model answers and from hidden evaluation scores.

## Capabilities

### New Capabilities
- `project-artifact-goals` covers revision-bound goals and local artifact inspection.

## Impact

Alan CLI, MCP submit, read-only Host Mount exports, System Store and opt-in supervised harness. No new background service or automatic work.
