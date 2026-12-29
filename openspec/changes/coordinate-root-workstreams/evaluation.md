# Local P3 evaluation

The goal is to keep coordination with the Root Agent and let reviewers inspect authorized original evidence. The workload uses temporary System Stores and real Host processes on an Apple Silicon Mac. Provider requests go to deterministic loopback scripts. The scripted roles force specific claims, counterclaims and actions. These checks measure routing, isolation and the information available to a decision maker. They do not measure independent model judgment.

## Reproduction

Use a clean checkout on macOS with a desktop login, the repository toolchains, `cargo-nextest` and the release history. Run the build-heavy checks serially. The self-eval clock includes compiling both snapshots.

```sh
just openspec-check
just formal-check
just quality
# Isolate the CLI and test executables from concurrent builds in other worktrees.
run=$(mktemp -d "$PWD/target/p3-check.XXXXXX")
node scripts/build_artifacts.mjs run --purpose task --target-dir "$run/cargo-target" \
    --evidence-dir "$run/evidence" -- bash -eu -c '
just verify-fast a93a19a2f
cargo test --locked --offline -p alan-agent-engine --lib -- project_startup:: subagent_tool::multiagent_contract_tests:: first_ledger_read_waits_for_publication --nocapture --test-threads=1
cargo test --locked --offline -p alan --test workstream_memory_host --test async_workstreams_integration_test -- --nocapture --test-threads=1
for trial in 1 2 3 4 5
do
    cargo test --locked --offline -p alan --test workstream_memory_host -- coordination:: --nocapture
    cargo test --locked --offline -p alan-service-manager --lib -- cron_and_client_contend_across_processes
done
'
cat "$run/evidence/build.log"
NSH_AGENT_BACKGROUND=1 just product-gate
just self-eval-ci
```
