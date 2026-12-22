## Implementation
- [x] Capture an input-local choice without installing a new default
- [ ] Share model selection and manage pools through Connection CLI
- [ ] Verify admission, configuration readback and desktop layouts

## Verification on the integrated desktop branch
- Ran protocol, engine, process binding, CLI and GUI tests and the repository quality gate.
- In Alan Dev, created and reordered a pool, assigned it to a role and checked deletion protection. Verified the saved role through the CLI.
- Sent two turns from one chat against loopback test providers. The pool and direct selections reached different models, and the global default stayed unchanged. No paid inference or live quota failover was tested.
