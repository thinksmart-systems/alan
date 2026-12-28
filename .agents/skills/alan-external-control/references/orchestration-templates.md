# Native Alan MCP calls

Use the tool names below in one client session. Substitute returned IDs and paths.

1. `alan_start {}`
2. `alan_inspect {"instance_id":"ID","path":"TARGET/machine/ui/activity"}`
3. For authorized model work only, after delegation, `alan_submit {"instance_id":"ID","prompt":"Describe the requested change and verification."}`
4. `alan_wait {"instance_id":"ID","until":"settled","timeout_ms":30000}`. On timeout call wait again. Match submission IDs at turn boundaries. For goals verify artifact_check.accepted separately. For a yield use alan_respond_yield with the returned request_id and an authorized response. Escalate human decisions.
5. Record the result before `alan_stop {"instance_id":"ID"}`. Never stop the workstation Host to clean up a client.

## Example milestone

Use a new unique path for each entry. Compare the returned digests. If the CLI is outside PATH, use the absolute executable registered with MCP.

```sh
note="topics/$(uuidgen).md"
alan memory edit --domain project:alan-dogfood "$note" --content 'Codex · local Mac · integration setup · verified both scoped targets on one boot · no model call · next verify handoff' --json
alan memory show --domain project:alan-dogfood "$note" --json
```

During handoff include the workstation, workstream and last verified checkpoint. A client-local instance ID does not transfer to a new MCP session. Reinspect before resuming. If the boot changed, do not replay a submission with an unknown outcome.
