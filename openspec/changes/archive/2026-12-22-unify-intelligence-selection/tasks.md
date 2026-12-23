## Implementation
- [x] Capture an input-local choice without installing a new default
- [x] Share model selection and manage pools through Connection CLI
- [x] Verify admission, configuration readback and desktop layouts

## Verification
- Ran protocol, engine, process binding, CLI and GUI tests and the repository quality gate.
- In Alan Dev, created and reordered a pool, assigned it to a role and checked deletion protection. Verified the saved role through the CLI.
- Sent two turns from one chat against loopback test providers. The pool and direct selections reached different models, and the global default stayed unchanged.
- Verified ordered and quota-aware routes with configured accounts and short, bounded live requests. Sent synthetic HTTP 429 responses from an unauthenticated loopback primary. Observed the cooldown, fallback and selection events, real same-model and cross-model replies, a second request skipping the cooling account, and rejection when cross-model fallback was disabled.
- Sent a pool-selected user input through the local Host. After a controlled 429 the alternate account served the requested reply. The rollout retained the pool binding and the assistant text. The llmfs selection event identified the actual provider and model. Verified removal of temporary accounts and pools and equality of the original role bindings. Live credit exhaustion and mid-stream provider outages were not induced.
