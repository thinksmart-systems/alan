#!/usr/bin/env bash
# Use on a disposable Linux CI runner with the namespace launcher enabled.
# Only the fixture toolchain installation uses the network.
set -euo pipefail

test "$(uname -s)" = Linux
test -x target/debug/alan
fixture="$(mktemp -d "${RUNNER_TEMP:?}/alan-native.XXXXXXXX")"
mkdir -p "$fixture"/{home,proxy,git/bin,git/lib,git/share,unselected}
cp -L "$(command -v rustup)" "$fixture/proxy/rustup"
for tool in cargo rustc rustdoc; do
  ln "$fixture/proxy/rustup" "$fixture/proxy/$tool"
done
(
  export RUSTUP_HOME="$fixture/rustup" CARGO_HOME="$fixture/cargo"
  unset RUSTUP_TOOLCHAIN
  "$fixture/proxy/rustup" toolchain install 1.97.0 --profile minimal --no-self-update
  "$fixture/proxy/rustup" default 1.97.0
)
cp -L /usr/bin/git "$fixture/git/bin/git"
cp -a "$(/usr/bin/git --exec-path)" "$fixture/git/lib/git-core"
cp -a /usr/share/git-core "$fixture/git/share/git-core"

export ALAN_LINUX_QUALIFICATION_RUST_PROXY_DIR="$fixture/proxy"
export ALAN_LINUX_QUALIFICATION_RUST_RUNTIME="$fixture/rustup/toolchains/1.97.0-x86_64-unknown-linux-gnu"
export ALAN_LINUX_QUALIFICATION_GIT_ROOT="$fixture/git"
test -x "$ALAN_LINUX_QUALIFICATION_RUST_RUNTIME/bin/rustc"

# Compare the public diagnostic with the exact tool inputs the test admits,
# then with the same unsupported PATH shape that the test requires to fail.
diagnose() {
  env -i HOME="$fixture/home" RUSTUP_HOME="$fixture/rustup" PATH="$1" \
    "$PWD/target/debug/alan" doctor --json | jq -e '.environment | {sandbox_backend, linux_reification}'
}
tool_path="$fixture/proxy:/usr/bin:/bin:/usr/sbin:/sbin"
diagnose "$tool_path" | jq -e '
  .sandbox_backend == "linux_reified_namespace" and
  .linux_reification.kernel_status == "available" and
  .linux_reification.unavailable_requirements == []'
diagnose "$fixture/unselected:$tool_path" | jq -e '
  .sandbox_backend != "linux_reified_namespace" and
  (.linux_reification.unavailable_requirements | index("toolchain_smoke")) != null'

cargo test --locked -p alan-agent-engine --lib -- --ignored --exact --nocapture \
  tools::sandbox::tests::development_tests::native_development_build_diff_authority_and_lifecycle \
  2>&1 | tee "$fixture/qualification.log"
grep -F 'kernel probe batches=1 selected=linux_reified_namespace' "$fixture/qualification.log"
grep -F 'native development unavailable' "$fixture/qualification.log"
grep -F 'test result: ok. 1 passed' "$fixture/qualification.log"
