#!/usr/bin/env bash
set -euo pipefail

# Self-hosted Cloud Linux Workstation bootstrap script (Debian 13+ / Ubuntu 24.04+, glibc >= 2.39, x86_64 & aarch64).
# Usage:
#   sudo ./bootstrap.sh [--version <latest|beta|vX.Y.Z>] [--local-bin /path/to/alan] [--data-dir /var/lib/alan]

REPO="${ALAN_GITHUB_REPO:-thinksmart-systems/alan}"
VERSION="latest"
LOCAL_BIN=""
DATA_DIR="/var/lib/alan"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --version)
      VERSION="${2:?missing value for --version}"
      shift 2
      ;;
    --local-bin)
      LOCAL_BIN="${2:?missing value for --local-bin}"
      shift 2
      ;;
    --data-dir)
      DATA_DIR="${2:?missing value for --data-dir}"
      shift 2
      ;;
    -h|--help)
      sed -n '3,6p' "$0"
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      exit 1
      ;;
  esac
done

if [[ "$(id -u)" -ne 0 ]]; then
  echo "Run as root (sudo ./bootstrap.sh ...)." >&2
  exit 1
fi

if [[ "$DATA_DIR" != /* ]] || [[ "$DATA_DIR" == *$'\n'* ]] || [[ "$DATA_DIR" == *$'\r'* ]] || [[ "$DATA_DIR" =~ [[:space:]] ]]; then
  echo "Invalid --data-dir '$DATA_DIR': must be an absolute path without whitespace or newlines." >&2
  exit 1
fi
DATA_DIR="${DATA_DIR%/}"
if [[ -z "$DATA_DIR" ]]; then
  echo "Invalid --data-dir '/': must be a non-root absolute path." >&2
  exit 1
fi

ARCH="$(uname -m)"
case "$ARCH" in
  x86_64|amd64)
    TARGET="x86_64-unknown-linux-gnu"
    ;;
  aarch64|arm64)
    TARGET="aarch64-unknown-linux-gnu"
    ;;
  *)
    echo "Unsupported Linux architecture: $ARCH" >&2
    exit 1
    ;;
esac

echo "[1/5] Installing base dependencies, Chromium, and rootless sandbox tooling ($TARGET)..."
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y -qq --no-install-recommends \
  ca-certificates curl jq git tar xz-utils bubblewrap podman uidmap slirp4netns

CHROMIUM_BIN=""
if apt-cache show chromium >/dev/null 2>&1; then
  apt-get install -y -qq --no-install-recommends chromium
  CHROMIUM_BIN="$(command -v chromium || true)"
elif apt-cache show chromium-browser >/dev/null 2>&1; then
  apt-get install -y -qq --no-install-recommends chromium-browser
  CHROMIUM_BIN="$(command -v chromium-browser || true)"
else
  echo "Warning: distro chromium package not found; install Chromium manually and set ALAN_BROWSERFS_CHROMIUM_BIN." >&2
fi

echo "[2/5] Creating dedicated non-root 'alan' user and persistent directories under $DATA_DIR..."
if ! id -u alan >/dev/null 2>&1; then
  useradd --system --create-home --home-dir "$DATA_DIR" --shell /bin/bash alan
fi
install -d -m 0700 -o alan -g alan \
  "$DATA_DIR" \
  "$DATA_DIR/data" \
  "$DATA_DIR/workspace" \
  "$DATA_DIR/.config"
install -d -m 0750 -o root -g alan /etc/alan-workstation

ENV_FILE="/etc/alan-workstation/env"
if [[ ! -f "$ENV_FILE" ]]; then
  {
    echo "# Optional environment overrides for alan-workstation.service"
    echo "ALAN_BROWSERFS_HEADLESS=1"
    if [[ -n "$CHROMIUM_BIN" ]]; then
      echo "ALAN_BROWSERFS_CHROMIUM_BIN=$CHROMIUM_BIN"
    fi
    echo "# To use a self-hosted iroh-relay, set relay_urls in:"
    echo "#   ${DATA_DIR}/data/Alan/Host Store/remote/config.json"
    echo "#   (e.g. {\"relay_urls\": [\"https://relay.example.com\"]})"
    echo "# or pass --relay https://relay.example.com via a systemd drop-in override."
  } >"$ENV_FILE"
  chown root:alan "$ENV_FILE"
  chmod 0640 "$ENV_FILE"
fi

echo "[3/5] Installing alan binary..."
if [[ -n "$LOCAL_BIN" ]]; then
  install -m 0755 "$LOCAL_BIN" /usr/local/bin/alan
else
  TMP_DIR="$(mktemp -d)"
  trap 'rm -rf "$TMP_DIR"' EXIT
  if [[ "$VERSION" == "latest" ]]; then
    RELEASE_API="https://api.github.com/repos/${REPO}/releases/latest"
  else
    RELEASE_API="https://api.github.com/repos/${REPO}/releases/tags/${VERSION}"
  fi
  RELEASE_JSON="$(curl -fsSL "$RELEASE_API")"
  ARCHIVE="$(
    printf '%s\n' "$RELEASE_JSON" | jq -r --arg target "$TARGET" '
      [.assets[] | select(.name | test("^alan-[0-9].*-" + $target + "\\.tar\\.gz$"))]
      | sort_by(.updated_at // .created_at)
      | last
      | .name // empty
    '
  )"
  if [[ -z "$ARCHIVE" ]]; then
    echo "Failed to find release asset matching alan-*-${TARGET}.tar.gz for version '${VERSION}'." >&2
    exit 1
  fi
  ASSET_URL="$(
    printf '%s\n' "$RELEASE_JSON" | jq -r --arg name "$ARCHIVE" '
      .assets[] | select(.name == $name) | .browser_download_url
    ' | head -n 1
  )"
  SHA_URL="$(
    printf '%s\n' "$RELEASE_JSON" | jq -r --arg name "${ARCHIVE}.sha256" '
      .assets[] | select(.name == $name) | .browser_download_url
    ' | head -n 1
  )"
  if [[ -z "$ASSET_URL" || -z "$SHA_URL" ]]; then
    echo "Missing download URL or .sha256 checksum for ${ARCHIVE}." >&2
    exit 1
  fi
  echo "Downloading ${ARCHIVE} (version=${VERSION})..."
  curl -fsSL "$ASSET_URL" -o "${TMP_DIR}/${ARCHIVE}"
  curl -fsSL "$SHA_URL" -o "${TMP_DIR}/${ARCHIVE}.sha256"
  (cd "$TMP_DIR" && sha256sum -c "${ARCHIVE}.sha256")
  tar -xzf "${TMP_DIR}/${ARCHIVE}" -C "$TMP_DIR" ./alan
  install -m 0755 "${TMP_DIR}/alan" /usr/local/bin/alan
fi
/usr/local/bin/alan --version

echo "[4/5] Installing systemd unit alan-workstation.service and alan-cloud wrapper..."
UNIT_DEST="/etc/systemd/system/alan-workstation.service"
DATA_DIR_ESCAPED="$DATA_DIR" awk '
  BEGIN {
    from = "/var/lib/alan"
    from_len = length(from)
    dir = ENVIRON["DATA_DIR_ESCAPED"]
  }
  {
    if (dir != from && ($0 == "StateDirectory=alan" || $0 == "StateDirectoryMode=0700")) {
      next
    }
    if (dir == from) {
      print
      next
    }
    rest = $0
    out = ""
    while ((idx = index(rest, from)) > 0) {
      out = out substr(rest, 1, idx - 1) dir
      rest = substr(rest, idx + from_len)
    }
    print out rest
  }
' "${SCRIPT_DIR}/alan-workstation.service" >"${UNIT_DEST}"
chmod 0644 "${UNIT_DEST}"

cat > /usr/local/bin/alan-cloud <<WRAPPER
#!/usr/bin/env bash
set -euo pipefail
if [[ "\$(id -un)" == "alan" ]]; then
  exec env \\
    HOME="${DATA_DIR}" \\
    XDG_DATA_HOME="${DATA_DIR}/data" \\
    XDG_RUNTIME_DIR="/run/alan-workstation" \\
    /usr/local/bin/alan "\$@"
fi
exec sudo -u alan env \\
  HOME="${DATA_DIR}" \\
  XDG_DATA_HOME="${DATA_DIR}/data" \\
  XDG_RUNTIME_DIR="/run/alan-workstation" \\
  /usr/local/bin/alan "\$@"
WRAPPER
chmod 0755 /usr/local/bin/alan-cloud

systemctl daemon-reload
systemctl enable alan-workstation.service

echo "[5/5] Starting alan-workstation.service..."
systemctl restart alan-workstation.service
systemctl --no-pager --full status alan-workstation.service || true

cat <<EOF

Bootstrap complete (DATA_DIR=${DATA_DIR}). Next steps:
  1. Configure an LLM connection as user \`alan\`:
       alan-cloud login openai              # or: alan-cloud login chatgpt --no-browser
  2. Issue a short-lived pairing token/QR for Mac, Linux, or iPhone:
       alan-cloud remote pair
  3. Inspect logs:
       journalctl -u alan-workstation.service -f
EOF
