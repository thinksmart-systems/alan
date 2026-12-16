set -e
cd /workspace
test -d /deps
test "$(uname -s)" = Linux
test "$(awk 'NR>2 {print $1}' /proc/net/dev)" = lo:
grep -q '^CapEff:[[:space:]]*0*$' /proc/self/status
if touch /deps/.probe 2>/dev/null; then exit 1; fi
export CARGO_HOME=/workspace/.cache/cargo
export npm_config_store_dir=/workspace/.cache/pnpm
export PIP_CACHE_DIR=/workspace/.cache/pip
export PIP_NO_INDEX=1 PIP_FIND_LINKS=/deps CARGO_NET_OFFLINE=true
mkdir -p "$CARGO_HOME" "$npm_config_store_dir" "$PIP_CACHE_DIR"
printf 'alan-ready\n'
