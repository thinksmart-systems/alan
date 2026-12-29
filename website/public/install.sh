#!/bin/sh
set -eu

# Alan standalone CLI installer (POSIX sh).
# Fetches release metadata (latest.json), verifies SHA-256 before modifying
# anything on disk, enforces .alan-cli-manifest ownership & .alan-cli-install.lock,
# and installs the standalone `alan` executable.

DEFAULT_MANIFEST_URL="https://alanworks.app/latest.json"
DEFAULT_BETA_MANIFEST_URL="https://alanworks.app/beta.json"
DEFAULT_RELEASE_BASE_URL="https://github.com/thinksmart-systems/alan/releases/download"

CHANNEL="${ALAN_CHANNEL:-stable}"

MANIFEST_URL="${ALAN_MANIFEST_URL:-${ALAN_RELEASE_MANIFEST_URL:-$DEFAULT_MANIFEST_URL}}"
MANIFEST_URL_EXPLICIT=0
if [ -n "${ALAN_MANIFEST_URL:-}" ] || [ -n "${ALAN_RELEASE_MANIFEST_URL:-}" ]; then
    MANIFEST_URL_EXPLICIT=1
fi

RELEASE_BASE_URL="${ALAN_RELEASE_BASE_URL:-$DEFAULT_RELEASE_BASE_URL}"
RELEASE_BASE_URL_EXPLICIT=0
if [ -n "${ALAN_RELEASE_BASE_URL:-}" ]; then
    RELEASE_BASE_URL_EXPLICIT=1
fi

REQUESTED_VERSION="${ALAN_VERSION:-}"
INSTALL_DIR="${ALAN_INSTALL_DIR:-}"
APP_DIR="${ALAN_APP_DIR:-}"
FORCE_APP=0
NO_APP=0
if [ "${ALAN_NO_APP:-0}" = "1" ]; then
    NO_APP=1
fi
FORCE=0
if [ "${ALAN_INSTALL_FORCE:-0}" = "1" ]; then
    FORCE=1
fi
DRY_RUN=0
NO_MODIFY_PATH=0
if [ "${ALAN_NO_MODIFY_PATH:-0}" = "1" ]; then
    NO_MODIFY_PATH=1
fi

STAGE_DIR=""
INSTALL_LOCK=""
LOCK_ACQUIRED=0
APP_LOCK=""
APP_LOCK_ACQUIRED=0
APP_STAGE_DIR=""
KEEP_STAGE=0
NEW_DIGEST=""
NEW_SYMLINK_TARGET=""
RETIREMENT_STARTED=0
MANAGED_DEV_BINARY=0

info() {
    printf '%s\n' "$*"
}

warn() {
    printf 'warning: %s\n' "$*" >&2
}

fail() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

usage() {
    cat <<'EOF'
Usage: install.sh [OPTIONS]

Install the standalone Alan CLI (`alan`) from verified release artifacts.

Options:
  --version <VER_OR_TAG>   Install a specific version (e.g. 0.1.0 or v0.1.0)
  --channel <CHANNEL>      Select release channel: stable or beta (default: stable)
  --install-dir <DIR>      Target CLI directory (default: ~/.local/bin)
  --app-dir <DIR>          Target Alan.app directory (default: /Applications or ~/Applications)
  --app                    Require installing Alan.app when available in manifest
  --no-app                 Skip installing Alan.app
  --manifest-url <URL>     Override release manifest URL
  --force                  Overwrite an unowned or modified existing binary or app bundle
  --dry-run                Validate target and manifest without changing the filesystem
  --no-modify-path         Do not add the install directory to shell startup files
  -h, --help               Show this help message

Environment variables:
  ALAN_VERSION             Same as --version
  ALAN_CHANNEL             Same as --channel (stable or beta; beta uses https://alanworks.app/beta.json)
  ALAN_INSTALL_DIR         Same as --install-dir
  ALAN_APP_DIR             Same as --app-dir
  ALAN_NO_APP=1            Same as --no-app
  ALAN_MANIFEST_URL        Same as --manifest-url (default: https://alanworks.app/latest.json)
  ALAN_RELEASE_BASE_URL    Release download base URL for --version lookups
  ALAN_INSTALL_FORCE=1     Same as --force
  ALAN_NO_MODIFY_PATH=1    Same as --no-modify-path
  ALAN_TARGET              Explicit Rust target triple override
EOF
}

validate_channel() {
    case "$1" in
        stable|beta) ;;
        *) fail "unknown release channel '$1' (expected 'stable' or 'beta')" ;;
    esac
}

parse_args() {
    while [ "$#" -gt 0 ]; do
        case "$1" in
            --version)
                [ "$#" -ge 2 ] || fail "--version requires a value"
                REQUESTED_VERSION="$2"
                shift 2
                ;;
            --version=*)
                REQUESTED_VERSION="${1#--version=}"
                [ -n "$REQUESTED_VERSION" ] || fail "--version requires a non-empty value"
                shift
                ;;
            --channel)
                [ "$#" -ge 2 ] || fail "--channel requires a value"
                CHANNEL="$2"
                shift 2
                ;;
            --channel=*)
                CHANNEL="${1#--channel=}"
                [ -n "$CHANNEL" ] || fail "--channel requires a non-empty value"
                shift
                ;;
            --install-dir)
                [ "$#" -ge 2 ] || fail "--install-dir requires a value"
                INSTALL_DIR="$2"
                shift 2
                ;;
            --install-dir=*)
                INSTALL_DIR="${1#--install-dir=}"
                [ -n "$INSTALL_DIR" ] || fail "--install-dir requires a non-empty value"
                shift
                ;;
            --app-dir)
                [ "$#" -ge 2 ] || fail "--app-dir requires a value"
                APP_DIR="$2"
                shift 2
                ;;
            --app-dir=*)
                APP_DIR="${1#--app-dir=}"
                [ -n "$APP_DIR" ] || fail "--app-dir requires a non-empty value"
                shift
                ;;
            --app)
                FORCE_APP=1
                NO_APP=0
                shift
                ;;
            --no-app)
                NO_APP=1
                FORCE_APP=0
                shift
                ;;
            --manifest-url)
                [ "$#" -ge 2 ] || fail "--manifest-url requires a value"
                MANIFEST_URL="$2"
                MANIFEST_URL_EXPLICIT=1
                shift 2
                ;;
            --manifest-url=*)
                MANIFEST_URL="${1#--manifest-url=}"
                [ -n "$MANIFEST_URL" ] || fail "--manifest-url requires a non-empty value"
                MANIFEST_URL_EXPLICIT=1
                shift
                ;;
            --force)
                FORCE=1
                shift
                ;;
            --dry-run)
                DRY_RUN=1
                shift
                ;;
            --no-modify-path)
                NO_MODIFY_PATH=1
                shift
                ;;
            -h|--help)
                usage
                exit 0
                ;;
            *)
                fail "unknown option: $1 (run with --help for usage)"
                ;;
        esac
    done

    validate_channel "$CHANNEL"
    if [ "$MANIFEST_URL_EXPLICIT" = "0" ]; then
        if [ "$CHANNEL" = "beta" ]; then
            MANIFEST_URL="$DEFAULT_BETA_MANIFEST_URL"
        else
            MANIFEST_URL="$DEFAULT_MANIFEST_URL"
        fi
    fi

    if [ -z "$INSTALL_DIR" ]; then
        [ -n "${HOME:-}" ] || fail "HOME is unset; pass --install-dir <DIR>"
        INSTALL_DIR="${HOME%/}/.local/bin"
    else
        case "$INSTALL_DIR" in
            /) ;;
            *) INSTALL_DIR="${INSTALL_DIR%/}" ;;
        esac
    fi
}

cleanup() {
    if [ "$KEEP_STAGE" != "1" ] && [ -n "$STAGE_DIR" ] && [ -d "$STAGE_DIR" ]; then
        rm -rf "$STAGE_DIR"
    fi
    if [ -n "$APP_STAGE_DIR" ] && [ -d "$APP_STAGE_DIR" ]; then
        rm -rf "$APP_STAGE_DIR"
    fi
    if [ "$LOCK_ACQUIRED" = "1" ] && [ -n "$INSTALL_LOCK" ] && [ -d "$INSTALL_LOCK" ]; then
        rmdir "$INSTALL_LOCK" 2>/dev/null || true
    fi
    if [ "$APP_LOCK_ACQUIRED" = "1" ] && [ -n "$APP_LOCK" ] && [ -d "$APP_LOCK" ]; then
        rmdir "$APP_LOCK" 2>/dev/null || true
    fi
}

rollback() {
    _rb_failed=0
    if [ -n "$NEW_SYMLINK_TARGET" ] && [ -n "$STAGE_DIR" ] \
        && [ ! -L "$STAGE_DIR/new-cli-link" ] && [ -L "$INSTALL_DIR/alan" ]; then
        _rb_link="$(readlink "$INSTALL_DIR/alan" 2>/dev/null || printf '')"
        if [ "$_rb_link" = "$NEW_SYMLINK_TARGET" ]; then
            rm -f "$INSTALL_DIR/alan" || _rb_failed=1
        else
            _rb_failed=1
        fi
    elif [ -n "$STAGE_DIR" ] && [ ! -e "$STAGE_DIR/new-cli" ] && [ -e "$INSTALL_DIR/alan" ]; then
        if [ -f "$INSTALL_DIR/alan" ] && [ ! -L "$INSTALL_DIR/alan" ] \
            && [ -n "$NEW_DIGEST" ] \
            && [ "$(sha256_file "$INSTALL_DIR/alan")" = "$NEW_DIGEST" ]; then
            rm -f "$INSTALL_DIR/alan" || _rb_failed=1
        else
            _rb_failed=1
        fi
    fi

    if [ -n "$STAGE_DIR" ] && [ -d "$STAGE_DIR/old" ]; then
        for _rb_saved in \
            "$STAGE_DIR/old/alan" \
            "$STAGE_DIR/old/alan-os-host" \
            "$STAGE_DIR/old/alan-dev" \
            "$STAGE_DIR/old/alan-os-host-dev" \
            "$STAGE_DIR/old/.alan-cli-manifest" \
            "$STAGE_DIR/old/.alan-cli-manifest-stable" \
            "$STAGE_DIR/old/.alan-cli-manifest-dev"
        do
            [ -e "$_rb_saved" ] || [ -L "$_rb_saved" ] || continue
            _rb_dest="$INSTALL_DIR/${_rb_saved##*/}"
            if [ -e "$_rb_dest" ] || [ -L "$_rb_dest" ]; then
                _rb_failed=1
            elif ! mv "$_rb_saved" "$_rb_dest"; then
                _rb_failed=1
            fi
        done
    fi

    if [ "$_rb_failed" = "1" ]; then
        KEEP_STAGE=1
        printf 'error: rollback incomplete; recovery files retained at %s\n' "$STAGE_DIR" >&2
    else
        printf 'error: installation failed; previous executables and receipts restored\n' >&2
    fi
}

handle_signal() {
    _sig_status="$1"
    if [ "$RETIREMENT_STARTED" = "1" ] || { [ -n "$STAGE_DIR" ] && [ -e "$STAGE_DIR/new-manifest" ]; }; then
        rollback
    fi
    exit "$_sig_status"
}

detect_target() {
    if [ -n "${ALAN_TARGET:-}" ]; then
        case "$ALAN_TARGET" in
            aarch64-apple-darwin|x86_64-apple-darwin|x86_64-unknown-linux-gnu|aarch64-unknown-linux-gnu)
                printf '%s' "$ALAN_TARGET"
                return 0
                ;;
            *)
                fail "unsupported ALAN_TARGET '$ALAN_TARGET' (supported: aarch64-apple-darwin, x86_64-apple-darwin, x86_64-unknown-linux-gnu, aarch64-unknown-linux-gnu)"
                ;;
        esac
    fi

    _os="$(uname -s 2>/dev/null || printf 'unknown')"
    _arch="$(uname -m 2>/dev/null || printf 'unknown')"

    case "$_os" in
        Darwin)
            case "$_arch" in
                arm64|aarch64)
                    printf 'aarch64-apple-darwin'
                    ;;
                x86_64|amd64)
                    _rosetta="0"
                    if command -v sysctl >/dev/null 2>&1; then
                        _rosetta="$(sysctl -n sysctl.proc_translated 2>/dev/null || printf '0')"
                    fi
                    if [ "$_rosetta" = "1" ]; then
                        info "Detected Rosetta 2 translation on Apple Silicon; selecting native aarch64-apple-darwin." >&2
                        printf 'aarch64-apple-darwin'
                    else
                        printf 'x86_64-apple-darwin'
                    fi
                    ;;
                *)
                    fail "unsupported macOS architecture '$_arch' (supported: aarch64-apple-darwin, x86_64-apple-darwin)"
                    ;;
            esac
            ;;
        Linux)
            if [ -r /proc/version ] && grep -qiE 'microsoft|wsl' /proc/version 2>/dev/null; then
                _krel="$(uname -r 2>/dev/null || printf '')"
                if ! grep -qi 'wsl2' /proc/version 2>/dev/null && [ ! -d /run/WSL ]; then
                    case "$_krel" in
                        *-[Mm]icrosoft*)
                            fail "WSL1 is not supported by Alan; upgrade to WSL2 ('wsl --set-version <distro> 2') and re-run."
                            ;;
                    esac
                fi
                info "Detected WSL2; using Linux release artifacts." >&2
            fi
            if command -v ldd >/dev/null 2>&1; then
                if ldd --version 2>&1 | grep -qi 'musl'; then
                    warn "Detected musl libc; Alan Linux release binaries target glibc (*-unknown-linux-gnu)."
                fi
            fi
            case "$_arch" in
                x86_64|amd64)
                    printf 'x86_64-unknown-linux-gnu'
                    ;;
                aarch64|arm64)
                    printf 'aarch64-unknown-linux-gnu'
                    ;;
                *)
                    fail "unsupported Linux architecture '$_arch' (supported: x86_64-unknown-linux-gnu, aarch64-unknown-linux-gnu)"
                    ;;
            esac
            ;;
        MINGW*|MSYS*|CYGWIN*|Windows_NT)
            fail "native Windows shells ($_os) are not supported; run this installer inside WSL2 Linux instead."
            ;;
        *)
            fail "unsupported OS '$_os' ($_arch); supported targets: aarch64-apple-darwin, x86_64-apple-darwin, x86_64-unknown-linux-gnu, aarch64-unknown-linux-gnu"
            ;;
    esac
}

require_downloader() {
    if command -v curl >/dev/null 2>&1; then
        printf 'curl'
    elif command -v wget >/dev/null 2>&1; then
        printf 'wget'
    else
        fail "either 'curl' or 'wget' is required to download release artifacts"
    fi
}

download_file() {
    _dl_tool="$1"
    _dl_url="$2"
    _dl_out="$3"
    rm -f "$_dl_out"
    if [ "$_dl_tool" = "curl" ]; then
        curl -fsSL --retry 2 --connect-timeout 15 -o "$_dl_out" "$_dl_url" || return 1
    else
        wget -q -O "$_dl_out" "$_dl_url" || return 1
    fi
    [ -s "$_dl_out" ]
}

sha256_file() {
    _sha_path="$1"
    if command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$_sha_path" | awk '{print tolower($1)}'
    elif command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$_sha_path" | awk '{print tolower($1)}'
    elif command -v openssl >/dev/null 2>&1; then
        openssl dgst -sha256 "$_sha_path" | awk '{print tolower($NF)}'
    else
        fail "SHA-256 verification requires 'shasum', 'sha256sum', or 'openssl'"
    fi
}

is_sha256_hex() {
    case "$1" in
        *[!0-9a-fA-F]*) return 1 ;;
    esac
    [ "${#1}" -eq 64 ]
}

normalize_version() {
    _nv="$1"
    case "$_nv" in
        v?*) printf '%s' "${_nv#v}" ;;
        *) printf '%s' "$_nv" ;;
    esac
}

# Use one system parser on every host, including fresh macOS installations.
# Prints 16 lines: schema_version, product, version, tag, target_url, target_sha256, signed, notarized, channel, app_url, app_sha256, app_asset, app_signed, app_notarized, commit, target_sha.
parse_manifest_fields() {
    _pm_file="$1"
    _pm_target="$2"

    awk -v target="$_pm_target" '
    function skip_ws() {
        while (pos <= len) {
            c = substr(buf, pos, 1)
            if (c == " " || c == "\t" || c == "\n" || c == "\r") {
                pos++
            } else {
                break
            }
        }
    }
    function parse_string(    out, ch, esc) {
        if (substr(buf, pos, 1) != "\"") {
            err = "expected string at pos " pos
            return ""
        }
        pos++
        out = ""
        while (pos <= len) {
            ch = substr(buf, pos, 1)
            if (ch == "\"") {
                pos++
                return out
            }
            if (ch == "\\") {
                pos++
                esc = substr(buf, pos, 1)
                if (esc == "\"" || esc == "\\" || esc == "/") out = out esc
                else if (esc == "n") out = out "\n"
                else if (esc == "r") out = out "\r"
                else if (esc == "t") out = out "\t"
                else { err = "unsupported string escape"; return "" }
                pos++
            } else {
                out = out ch
                pos++
            }
        }
        err = "unterminated string"
        return ""
    }
    function parse_bare(    start, ch, value) {
        start = pos
        while (pos <= len) {
            ch = substr(buf, pos, 1)
            if (ch == "," || ch == "}" || ch == "]" || ch == " " || ch == "\t" || ch == "\n" || ch == "\r") {
                break
            }
            pos++
        }
        value = substr(buf, start, pos - start)
        if (value !~ /^(null|true|false|-?(0|[1-9][0-9]*)([.][0-9]+)?([eE][+-]?[0-9]+)?)$/) err = "invalid literal"
        return value
    }
    function parse_value(path,    ch, key, subp, idx) {
        if (err != "") return
        skip_ws()
        if (pos > len) {
            err = "unexpected EOF"
            return
        }
        ch = substr(buf, pos, 1)
        if (ch == "{") {
            pos++
            skip_ws()
            if (substr(buf, pos, 1) == "}") {
                pos++
                return
            }
            while (pos <= len) {
                skip_ws()
                key = parse_string()
                if (err != "") return
                skip_ws()
                if (substr(buf, pos, 1) != ":") {
                    err = "expected : after key " key
                    return
                }
                pos++
                if (key ~ /[.\[\][:cntrl:]]/ || key == "") { err = "invalid field name"; return }
                subp = (path == "" ? key : path "." key)
                if (subp in seen) { err = "duplicate key"; return }
                seen[subp] = 1
                parse_value(subp)
                if (err != "") return
                skip_ws()
                ch = substr(buf, pos, 1)
                if (ch == ",") {
                    pos++
                } else if (ch == "}") {
                    pos++
                    return
                } else {
                    err = "expected , or } in object"
                    return
                }
            }
        } else if (ch == "[") {
            pos++
            skip_ws()
            if (substr(buf, pos, 1) == "]") {
                pos++
                return
            }
            idx = 0
            while (pos <= len) {
                parse_value(path "[" idx "]")
                if (err != "") return
                idx++
                skip_ws()
                ch = substr(buf, pos, 1)
                if (ch == ",") {
                    pos++
                } else if (ch == "]") {
                    pos++
                    return
                } else {
                    err = "expected , or ] in array"
                    return
                }
            }
        } else if (ch == "\"") {
            kv[path] = parse_string()
            if (kv[path] ~ /[[:cntrl:]]/) err = "invalid control character"
        } else {
            kv[path] = parse_bare()
            literal[path] = 1
        }
    }
    BEGIN { buf = "" }
    { buf = buf $0 "\n" }
    END {
        len = length(buf)
        pos = 1
        err = ""
        parse_value("")
        skip_ws()
        if (pos <= len && !err) err = "trailing data"
        if (err != "") {
            print "error: malformed JSON manifest (" err ")" > "/dev/stderr"
            exit 1
        }
        print kv["schema_version"]
        print kv["product"]
        print kv["version"]
        print kv["tag"]
        print kv["targets." target ".url"]
        print kv["targets." target ".sha256"]
        print (literal["targets." target ".signed"] && kv["targets." target ".signed"] == "true" ? "true" : "false")
        print (literal["targets." target ".notarized"] && kv["targets." target ".notarized"] == "true" ? "true" : "false")
        print (kv["channel"] != "" ? kv["channel"] : "stable")
        app_pfx = (kv["apps." target ".url"] != "" ? "apps." target : "targets." target ".app")
        print kv[app_pfx ".url"]
        print kv[app_pfx ".sha256"]
        print kv[app_pfx ".asset"]
        print (literal[app_pfx ".signed"] && kv[app_pfx ".signed"] == "true" ? "true" : "false")
        print (literal[app_pfx ".notarized"] && kv[app_pfx ".notarized"] == "true" ? "true" : "false")
        print kv["commit"]
        print kv["target_sha"]
    }
    ' "$_pm_file"
}

load_manifest_vars() {
    _lm_file="$1"
    _lm_target="$2"
    _lm_out="$(parse_manifest_fields "$_lm_file" "$_lm_target")" || return 1

    MANIFEST_SCHEMA="$(printf '%s\n' "$_lm_out" | sed -n '1p')"
    MANIFEST_PRODUCT="$(printf '%s\n' "$_lm_out" | sed -n '2p')"
    MANIFEST_VERSION="$(printf '%s\n' "$_lm_out" | sed -n '3p')"
    MANIFEST_TAG="$(printf '%s\n' "$_lm_out" | sed -n '4p')"
    ARCHIVE_URL="$(printf '%s\n' "$_lm_out" | sed -n '5p')"
    ARCHIVE_SHA256="$(printf '%s\n' "$_lm_out" | sed -n '6p' | tr 'A-F' 'a-f')"
    TARGET_SIGNED="$(printf '%s\n' "$_lm_out" | sed -n '7p')"
    TARGET_NOTARIZED="$(printf '%s\n' "$_lm_out" | sed -n '8p')"
    MANIFEST_CHANNEL="$(printf '%s\n' "$_lm_out" | sed -n '9p')"
    APP_URL="$(printf '%s\n' "$_lm_out" | sed -n '10p')"
    APP_SHA256="$(printf '%s\n' "$_lm_out" | sed -n '11p' | tr 'A-F' 'a-f')"
    APP_ASSET="$(printf '%s\n' "$_lm_out" | sed -n '12p')"
    APP_SIGNED="$(printf '%s\n' "$_lm_out" | sed -n '13p')"
    APP_NOTARIZED="$(printf '%s\n' "$_lm_out" | sed -n '14p')"
    MANIFEST_COMMIT="$(printf '%s\n' "$_lm_out" | sed -n '15p')"
    MANIFEST_TARGET_SHA="$(printf '%s\n' "$_lm_out" | sed -n '16p')"

    if [ -n "$MANIFEST_SCHEMA" ] && [ "$MANIFEST_SCHEMA" != "1" ]; then
        fail "unsupported release manifest schema_version '$MANIFEST_SCHEMA'"
    fi
    if [ -n "$MANIFEST_PRODUCT" ] && [ "$MANIFEST_PRODUCT" != "alan" ]; then
        fail "unexpected release manifest product '$MANIFEST_PRODUCT'"
    fi
    if [ -n "$MANIFEST_CHANNEL" ] && [ "$MANIFEST_CHANNEL" != "stable" ] && [ "$MANIFEST_CHANNEL" != "beta" ]; then
        fail "unexpected release manifest channel '$MANIFEST_CHANNEL'"
    fi
    if [ "$MANIFEST_URL_EXPLICIT" = "0" ] && [ -z "$REQUESTED_VERSION" ] && [ -n "$MANIFEST_CHANNEL" ] && [ "$MANIFEST_CHANNEL" != "$CHANNEL" ]; then
        fail "release manifest channel '$MANIFEST_CHANNEL' does not match requested channel '$CHANNEL'"
    fi
}

parse_checksum_for_asset() {
    _pc_file="$1"
    _pc_asset="$2"
    awk -v asset="$_pc_asset" '
    {
        digest = tolower($1)
        if (NF == 1 && digest ~ /^[0-9a-f]{64}$/) {
            print digest
            exit 0
        }
        name = $NF
        sub(/^.*\//, "", name)
        if ((name == asset || $2 == asset || $2 == ("*" asset)) && digest ~ /^[0-9a-f]{64}$/) {
            print digest
            exit 0
        }
    }
    ' "$_pc_file"
}

resolve_release_artifact() {
    _rr_dl="$1"
    _rr_work="$2"
    _rr_target="$3"
    _rr_manifest_file="$_rr_work/latest.json"

    if [ -z "$REQUESTED_VERSION" ]; then
        download_file "$_rr_dl" "$MANIFEST_URL" "$_rr_manifest_file" \
            || fail "failed to fetch release manifest from $MANIFEST_URL"
        load_manifest_vars "$_rr_manifest_file" "$_rr_target"
        [ -n "$ARCHIVE_URL" ] || fail "release manifest at $MANIFEST_URL has no artifact for target $_rr_target"
        is_sha256_hex "$ARCHIVE_SHA256" || fail "release manifest has invalid sha256 for target $_rr_target"
        RESOLVED_VERSION="${MANIFEST_VERSION:-$(normalize_version "${MANIFEST_TAG:-unknown}")}"
        return 0
    fi

    _req_ver="$(normalize_version "$REQUESTED_VERSION")"
    _req_tag="v$_req_ver"

    if [ "$MANIFEST_URL_EXPLICIT" = "1" ]; then
        download_file "$_rr_dl" "$MANIFEST_URL" "$_rr_manifest_file" \
            || fail "failed to fetch release manifest from $MANIFEST_URL"
        load_manifest_vars "$_rr_manifest_file" "$_rr_target"
        _m_ver="$(normalize_version "${MANIFEST_VERSION:-$MANIFEST_TAG}")"
        if [ "$_m_ver" = "$_req_ver" ] || [ "$MANIFEST_TAG" = "$_req_tag" ]; then
            [ -n "$ARCHIVE_URL" ] || fail "release manifest at $MANIFEST_URL has no artifact for target $_rr_target"
            is_sha256_hex "$ARCHIVE_SHA256" || fail "release manifest has invalid sha256 for target $_rr_target"
            RESOLVED_VERSION="$_req_ver"
            return 0
        fi
        if [ "$RELEASE_BASE_URL_EXPLICIT" != "1" ]; then
            fail "manifest at $MANIFEST_URL provides version '${_m_ver:-unknown}', not requested '$_req_ver'"
        fi
    fi

    _tagged_base="${RELEASE_BASE_URL%/}/$_req_tag"
    _tagged_manifest="$_tagged_base/latest.json"
    if download_file "$_rr_dl" "$_tagged_manifest" "$_rr_manifest_file" 2>/dev/null; then
        load_manifest_vars "$_rr_manifest_file" "$_rr_target"
        [ -n "$ARCHIVE_URL" ] || fail "release manifest at $_tagged_manifest has no artifact for target $_rr_target"
        is_sha256_hex "$ARCHIVE_SHA256" || fail "release manifest at $_tagged_manifest has invalid sha256 for target $_rr_target"
        RESOLVED_VERSION="${MANIFEST_VERSION:-$_req_ver}"
        return 0
    fi

    _asset="alan-${_req_ver}-${_rr_target}.tar.gz"
    ARCHIVE_URL="$_tagged_base/$_asset"
    _sha_file="$_rr_work/asset.sha256"
    ARCHIVE_SHA256=""
    if download_file "$_rr_dl" "${ARCHIVE_URL}.sha256" "$_sha_file" 2>/dev/null; then
        ARCHIVE_SHA256="$(parse_checksum_for_asset "$_sha_file" "$_asset" || true)"
    elif download_file "$_rr_dl" "$_tagged_base/checksums.txt" "$_sha_file" 2>/dev/null; then
        ARCHIVE_SHA256="$(parse_checksum_for_asset "$_sha_file" "$_asset" || true)"
    fi
    is_sha256_hex "$ARCHIVE_SHA256" \
        || fail "could not resolve verified SHA-256 checksum for $_asset from $_tagged_base"
    RESOLVED_VERSION="$_req_ver"
    MANIFEST_TAG="$_req_tag"
    MANIFEST_CHANNEL="$CHANNEL"
    MANIFEST_COMMIT=""
    MANIFEST_TARGET_SHA=""
    TARGET_SIGNED="false"
    TARGET_NOTARIZED="false"
    APP_URL=""
    APP_SHA256=""
    APP_ASSET=""
    APP_SIGNED="false"
    APP_NOTARIZED="false"
}

resolve_app_dir() {
    if [ -n "$APP_DIR" ]; then
        case "$APP_DIR" in
            /) ;;
            *) APP_DIR="${APP_DIR%/}" ;;
        esac
        return 0
    fi
    if [ "$(uname -s 2>/dev/null || printf '')" = "Darwin" ] && [ -d "/Applications" ] && [ -w "/Applications" ]; then
        APP_DIR="/Applications"
        return 0
    fi
    [ -n "${HOME:-}" ] || fail "HOME is unset; pass --app-dir <DIR>"
    APP_DIR="${HOME%/}/Applications"
}

check_extracted_app_symlinks() {
    _ces_root="$1"
    _ces_real="$2"
    _ces_list="$(find "$_ces_root" -type l)"
    [ -n "$_ces_list" ] || return 0
    _ces_old_ifs="$IFS"
    IFS='
'
    for _ces_lnk in $_ces_list; do
        _ces_tgt="$(readlink "$_ces_lnk" 2>/dev/null || printf '')"
        case "$_ces_tgt" in
            ""|/*|\\*|*\\*)
                IFS="$_ces_old_ifs"
                fail "refusing unsafe symlink in Alan.app: $_ces_lnk -> $_ces_tgt"
                ;;
        esac
        _ces_lnk_dir="${_ces_lnk%/*}"
        _ces_tgt_dir="${_ces_tgt%/*}"
        if [ "$_ces_tgt_dir" = "$_ces_tgt" ]; then
            _ces_tgt_dir="."
        fi
        _ces_resolved="$(cd "$_ces_lnk_dir" && cd "$_ces_tgt_dir" 2>/dev/null && pwd -P || printf '')"
        case "$_ces_resolved" in
            "$_ces_real"|"$_ces_real"/*) ;;
            *)
                IFS="$_ces_old_ifs"
                fail "refusing escaping symlink in Alan.app: $_ces_lnk -> $_ces_tgt"
                ;;
        esac
    done
    IFS="$_ces_old_ifs"
}

validate_and_unpack_app_zip() {
    _az_zip="$1"
    _az_unpack="$2"

    command -v unzip >/dev/null 2>&1 || fail "'unzip' is required to inspect Alan.app archive"
    _az_list="$(unzip -Z1 "$_az_zip")" || fail "failed to inspect Alan.app archive $_az_zip"
    _az_has_gui=0
    _az_has_cli=0
    _az_has_plist=0
    _az_count=0

    _az_old_ifs="$IFS"
    IFS='
'
    set -f
    for _az_entry in $_az_list; do
        _az_count=$((_az_count + 1))
        case "$_az_entry" in
            /*|\\*|*\\*)
                set +f; IFS="$_az_old_ifs"
                fail "refusing unsafe path in Alan.app archive: $_az_entry"
                ;;
            ..|../*|*/../*|*/..)
                set +f; IFS="$_az_old_ifs"
                fail "refusing path traversal in Alan.app archive: $_az_entry"
                ;;
        esac
        _az_norm="${_az_entry#./}"
        _az_norm="${_az_norm%/}"
        [ -n "$_az_norm" ] || continue
        case "$_az_norm" in
            Alan.app|Alan.app/*|__MACOSX|__MACOSX/._Alan.app|__MACOSX/Alan.app|__MACOSX/Alan.app/*) ;;
            *)
                set +f; IFS="$_az_old_ifs"
                fail "refusing entry outside Alan.app/: $_az_entry"
                ;;
        esac
        case "$_az_norm" in
            Alan.app/Contents/MacOS/Alan) _az_has_gui=1 ;;
            Alan.app/Contents/Resources/bin/alan) _az_has_cli=1 ;;
            Alan.app/Contents/Info.plist) _az_has_plist=1 ;;
        esac
    done
    set +f
    IFS="$_az_old_ifs"

    [ "$_az_count" -gt 0 ] || fail "Alan.app archive is empty"
    if [ "$_az_has_gui" != "1" ] || [ "$_az_has_cli" != "1" ] || [ "$_az_has_plist" != "1" ]; then
        fail "Alan.app archive missing required bundle contents"
    fi

    mkdir -p "$_az_unpack"
    if [ "$(uname -s 2>/dev/null || printf '')" = "Darwin" ] && command -v ditto >/dev/null 2>&1; then
        ditto -xk "$_az_zip" "$_az_unpack" || fail "ditto failed extracting Alan.app"
    else
        unzip -q "$_az_zip" -d "$_az_unpack" || fail "unzip failed extracting Alan.app"
    fi

    _az_app="$_az_unpack/Alan.app"
    [ -d "$_az_app" ] && [ ! -L "$_az_app" ] || fail "extracted Alan.app is not a directory"
    _az_app_real="$(cd "$_az_app" && pwd -P)"
    check_extracted_app_symlinks "$_az_app" "$_az_app_real"
    _az_plist_flat="$(tr '\n\r\t' '   ' <"$_az_app/Contents/Info.plist")"
    case "$_az_plist_flat" in
        *"<key>CFBundleIdentifier</key>"*"<string>systems.thinksmart.alan</string>"*) ;;
        *) fail "extracted Alan.app has unexpected CFBundleIdentifier" ;;
    esac
    if [ "$(uname -s 2>/dev/null || printf '')" = "Darwin" ] && [ "${APP_SIGNED:-false}" = "true" ]; then
        command -v codesign >/dev/null 2>&1 || fail "'codesign' is required to verify signed Alan.app"
        codesign --verify --deep --strict "$_az_app" >/dev/null 2>&1 \
            || fail "codesign verification failed for extracted Alan.app"
    fi
    printf '%s' "$_az_app"
}

preflight_app_dest() {
    _pad_dest="$1"
    [ -e "$_pad_dest" ] || [ -L "$_pad_dest" ] || return 0
    if [ -L "$_pad_dest" ] || [ ! -d "$_pad_dest" ]; then
        [ "$FORCE" = "1" ] || fail "refusing to overwrite non-bundle path at $_pad_dest (re-run with --force)"
        return 0
    fi
    if [ ! -f "$_pad_dest/Contents/Info.plist" ]; then
        [ "$FORCE" = "1" ] || fail "existing $_pad_dest is missing Contents/Info.plist (re-run with --force)"
        return 0
    fi
    _pad_flat="$(tr '\n\r\t' '   ' <"$_pad_dest/Contents/Info.plist")"
    case "$_pad_flat" in
        *"<key>CFBundleIdentifier</key>"*"<string>systems.thinksmart.alan</string>"*) ;;
        *) [ "$FORCE" = "1" ] || fail "existing $_pad_dest is not owned by systems.thinksmart.alan (re-run with --force)" ;;
    esac
}

install_app_bundle() {
    _iab_dl="$1"
    [ -n "$APP_URL" ] || return 0
    is_sha256_hex "$APP_SHA256" || fail "release manifest has invalid app sha256"

    resolve_app_dir
    mkdir -p "$APP_DIR"
    _canon_app_dir="$(cd "$APP_DIR" && pwd -P)"
    preflight_app_dest "$_canon_app_dir/Alan.app"

    APP_LOCK="$_canon_app_dir/.alan-app-install.lock"
    mkdir "$APP_LOCK" 2>/dev/null \
        || fail "app installation lock exists at $APP_LOCK; stop any running installer before recovering"
    APP_LOCK_ACQUIRED=1

    APP_STAGE_DIR="$(mktemp -d "$_canon_app_dir/.Alan.app.stage.XXXXXX")"
    mkdir -p "$APP_STAGE_DIR/dl" "$APP_STAGE_DIR/unpack"

    info "Downloading Alan.app $RESOLVED_VERSION..."
    _app_zip="$APP_STAGE_DIR/dl/Alan.zip"
    download_file "$_iab_dl" "$APP_URL" "$_app_zip" \
        || fail "failed to download Alan.app archive from $APP_URL"
    _actual_app_sha="$(sha256_file "$_app_zip")"
    if [ "$_actual_app_sha" != "$APP_SHA256" ]; then
        fail "SHA-256 checksum mismatch for $_app_zip (expected $APP_SHA256, got $_actual_app_sha)"
    fi
    info "Verified Alan.app SHA-256 checksum ($_actual_app_sha)."

    _staged_app="$(validate_and_unpack_app_zip "$_app_zip" "$APP_STAGE_DIR/unpack")"
    _app_dest="$_canon_app_dir/Alan.app"
    _app_pub="$_canon_app_dir/.Alan.app.staging.$$"
    _app_bak="$_canon_app_dir/.Alan.app.backup.$$"
    rm -rf "$_app_pub" "$_app_bak"
    if [ "$(uname -s 2>/dev/null || printf '')" = "Darwin" ] && command -v ditto >/dev/null 2>&1; then
        ditto "$_staged_app" "$_app_pub" || fail "ditto failed staging Alan.app"
    else
        cp -R "$_staged_app" "$_app_pub" || fail "failed staging Alan.app"
    fi

    _had_prior=0
    if [ -e "$_app_dest" ] || [ -L "$_app_dest" ]; then
        _had_prior=1
        mv "$_app_dest" "$_app_bak" || { rm -rf "$_app_pub"; fail "unable to back up existing $_app_dest"; }
    fi
    if ! mv "$_app_pub" "$_app_dest"; then
        [ "$_had_prior" = "0" ] || mv "$_app_bak" "$_app_dest" 2>/dev/null || true
        rm -rf "$_app_pub"
        fail "unable to publish $_app_dest"
    fi
    rm -rf "$_app_bak" "$APP_STAGE_DIR"
    APP_STAGE_DIR=""
    rmdir "$APP_LOCK" 2>/dev/null || true
    APP_LOCK_ACQUIRED=0
    INSTALLED_APP_PATH="$_app_dest"
}

# Match scripts/install-ownership.sh verbatim.
manifest_digest() {
    _md_manifest="$1"
    _md_wanted="$2"
    _md_found=""
    _md_seen="|"

    [ -e "$_md_manifest" ] || [ -L "$_md_manifest" ] || { printf ''; return 0; }
    [ -f "$_md_manifest" ] && [ ! -L "$_md_manifest" ] || fail "non-regular manifest at $_md_manifest"

    while IFS='|' read -r _md_name _md_digest _md_extra || [ -n "${_md_name:-}${_md_digest:-}${_md_extra:-}" ]; do
        [ -z "${_md_name:-}${_md_digest:-}${_md_extra:-}" ] && continue
        case "${_md_manifest##*/}:${_md_name}" in
            .alan-cli-manifest:alan | .alan-cli-manifest-stable:alan | \
            .alan-cli-manifest-stable:alan-os-host | .alan-cli-manifest-dev:alan-dev | \
            .alan-cli-manifest-dev:alan-os-host-dev) ;;
            *) fail "invalid ownership entry in $_md_manifest" ;;
        esac
        is_sha256_hex "${_md_digest:-}" && [ -z "${_md_extra:-}" ] \
            || fail "invalid ownership digest in $_md_manifest"
        case "$_md_seen" in
            *"|$_md_name|"*) fail "duplicate ownership entry in $_md_manifest" ;;
        esac
        _md_seen="${_md_seen}${_md_name}|"
        [ "$_md_name" != "$_md_wanted" ] || _md_found="$(printf '%s' "$_md_digest" | tr 'A-F' 'a-f')"
    done <"$_md_manifest"

    printf '%s' "$_md_found"
}

is_owned_app_symlink() {
    _os_path="$1"
    [ -L "$_os_path" ] || return 1
    command -v readlink >/dev/null 2>&1 || return 1
    _os_target="$(readlink "$_os_path" 2>/dev/null || printf '')"
    case "$_os_target" in
        /*) ;;
        *) return 1 ;;
    esac
    case "/$_os_target/" in
        */../*) return 1 ;;
    esac
    case "$_os_target" in
        */Alan.app/Contents/Resources/bin/alan)
            _os_app="${_os_target%/Contents/Resources/bin/alan}"
            ;;
        */Alan.app/Contents/MacOS/alan)
            _os_app="${_os_target%/Contents/MacOS/alan}"
            ;;
        *)
            return 1
            ;;
    esac
    if [ -e "$_os_app" ] || [ -L "$_os_app" ]; then
        [ -d "$_os_app" ] && [ ! -L "$_os_app" ] || return 1
        [ -f "$_os_app/Contents/Info.plist" ] || return 1
        _os_flat="$(tr '\n\r\t' '   ' <"$_os_app/Contents/Info.plist")"
        case "$_os_flat" in
            *"<key>CFBundleIdentifier</key>"*"<string>systems.thinksmart.alan</string>"*)
                _os_after_key="${_os_flat#*<key>CFBundleIdentifier</key>}"
                _os_trimmed="$(printf '%s' "$_os_after_key" | sed 's/^ *//')"
                case "$_os_trimmed" in
                    "<string>systems.thinksmart.alan</string>"*) return 0 ;;
                    *) return 1 ;;
                esac
                ;;
            *) return 1 ;;
        esac
    fi
    return 0
}

preflight_owned_path() {
    _po_path="$1"
    _po_expected="$2"
    _po_allow_force="${3:-0}"
    _po_allow_app_symlink="${4:-0}"

    [ -e "$_po_path" ] || [ -L "$_po_path" ] || return 0
    if [ -d "$_po_path" ] && [ ! -L "$_po_path" ]; then
        fail "directory exists at $_po_path"
    fi
    if [ "$_po_allow_force" = "1" ]; then
        return 0
    fi
    if [ "$_po_allow_app_symlink" = "1" ] && [ -L "$_po_path" ] && is_owned_app_symlink "$_po_path"; then
        return 0
    fi
    [ -f "$_po_path" ] && [ ! -L "$_po_path" ] || fail "non-regular file at $_po_path"
    [ -n "$_po_expected" ] || fail "unowned file at $_po_path (re-run with --force to overwrite)"
    [ "$(sha256_file "$_po_path")" = "$_po_expected" ] \
        || fail "modified owned file at $_po_path (re-run with --force to overwrite)"
}

lookup_expected_digest() {
    _le_name="$1"
    _le_expected=""
    for _le_receipt in \
        "$INSTALL_DIR/.alan-cli-manifest" \
        "$INSTALL_DIR/.alan-cli-manifest-stable" \
        "$INSTALL_DIR/.alan-cli-manifest-dev"
    do
        if [ "$FORCE" = "1" ] && [ "$_le_receipt" = "$INSTALL_DIR/.alan-cli-manifest" ]; then
            if [ -e "$_le_receipt" ] && { [ ! -f "$_le_receipt" ] || [ -L "$_le_receipt" ]; }; then
                continue
            fi
            if ! _le_digest="$(manifest_digest "$_le_receipt" "$_le_name" 2>/dev/null)"; then
                continue
            fi
        else
            _le_digest="$(manifest_digest "$_le_receipt" "$_le_name")"
        fi
        if [ -n "$_le_digest" ]; then
            if [ -n "$_le_expected" ]; then
                if [ "$FORCE" = "1" ] && [ "$_le_name" = "alan" ]; then
                    continue
                fi
                fail "conflicting ownership receipts for $INSTALL_DIR/$_le_name"
            fi
            _le_expected="$_le_digest"
        fi
    done
    printf '%s' "$_le_expected"
}

parse_dev_provenance_sha256() {
    _pd_file="$1"
    awk '
    function skip_ws() {
        while (pos <= len) {
            c = substr(buf, pos, 1)
            if (c == " " || c == "\t" || c == "\n" || c == "\r") pos++
            else break
        }
    }
    function parse_string(    out, ch, esc) {
        if (substr(buf, pos, 1) != "\"") { err = "expected string"; return "" }
        pos++
        out = ""
        while (pos <= len) {
            ch = substr(buf, pos, 1)
            if (ch == "\"") { pos++; return out }
            if (ch == "\\") {
                pos++
                esc = substr(buf, pos, 1)
                if (esc == "\"" || esc == "\\" || esc == "/") out = out esc
                else if (esc == "n") out = out "\n"
                else if (esc == "r") out = out "\r"
                else if (esc == "t") out = out "\t"
                else if (esc == "b") out = out "\b"
                else if (esc == "f") out = out "\f"
                else if (esc == "u" && substr(buf, pos + 1, 4) ~ /^[0-9a-fA-F]{4}$/) {
                    out = out "\\" substr(buf, pos, 5)
                    pos += 4
                } else { err = "unsupported escape"; return "" }
                pos++
            } else {
                out = out ch
                pos++
            }
        }
        err = "unterminated string"
        return ""
    }
    function parse_bare(    start, ch, value) {
        start = pos
        while (pos <= len) {
            ch = substr(buf, pos, 1)
            if (ch == "," || ch == "}" || ch == "]" || ch == " " || ch == "\t" || ch == "\n" || ch == "\r") break
            pos++
        }
        value = substr(buf, start, pos - start)
        if (value !~ /^(null|true|false|-?(0|[1-9][0-9]*)([.][0-9]+)?([eE][+-]?[0-9]+)?)$/) err = "invalid literal"
        return value
    }
    function parse_value(path,    ch, key, subp, idx) {
        if (err != "") return
        skip_ws()
        if (pos > len) { err = "unexpected EOF"; return }
        ch = substr(buf, pos, 1)
        if (ch == "{") {
            pos++
            skip_ws()
            if (substr(buf, pos, 1) == "}") { pos++; return }
            while (pos <= len) {
                skip_ws()
                key = parse_string()
                if (err != "") return
                skip_ws()
                if (substr(buf, pos, 1) != ":") { err = "expected :"; return }
                pos++
                if (key ~ /[.\[\][:cntrl:]]/ || key == "") { err = "invalid key"; return }
                subp = (path == "" ? key : path "." key)
                if (subp in seen) { err = "duplicate key"; return }
                seen[subp] = 1
                parse_value(subp)
                if (err != "") return
                skip_ws()
                ch = substr(buf, pos, 1)
                if (ch == ",") pos++
                else if (ch == "}") { pos++; return }
                else { err = "expected , or }"; return }
            }
        } else if (ch == "[") {
            pos++
            skip_ws()
            if (substr(buf, pos, 1) == "]") { pos++; return }
            idx = 0
            while (pos <= len) {
                parse_value(path "[" idx "]")
                if (err != "") return
                idx++
                skip_ws()
                ch = substr(buf, pos, 1)
                if (ch == ",") pos++
                else if (ch == "]") { pos++; return }
                else { err = "expected , or ]"; return }
            }
        } else if (ch == "\"") {
            kv[path] = parse_string()
            if (kv[path] ~ /[[:cntrl:]]/) err = "control char"
        } else {
            kv[path] = parse_bare()
            literal[path] = 1
        }
    }
    BEGIN { buf = "" }
    { buf = buf $0 "\n" }
    END {
        len = length(buf)
        pos = 1
        err = ""
        parse_value("")
        skip_ws()
        if (pos <= len && !err) err = "trailing data"
        if (err != "") exit 1
        if (literal["schema_version"] && kv["schema_version"] == "1" \
            && !literal["binary"] && kv["binary"] == "alan-dev" \
            && !literal["sha256"] && kv["sha256"] ~ /^[0-9a-fA-F]{64}$/) {
            print tolower(kv["sha256"])
            exit 0
        }
        exit 1
    }
    ' "$_pd_file"
}

is_managed_dev_binary() {
    [ ! -e "$INSTALL_DIR/.alan-cli-manifest-dev" ] && [ ! -L "$INSTALL_DIR/.alan-cli-manifest-dev" ] || return 1
    [ -f "$INSTALL_DIR/.alan-dev-provenance.json" ] && [ ! -L "$INSTALL_DIR/.alan-dev-provenance.json" ] || return 1
    [ -f "$INSTALL_DIR/alan-dev" ] && [ ! -L "$INSTALL_DIR/alan-dev" ] || return 1
    _md_expected="$(parse_dev_provenance_sha256 "$INSTALL_DIR/.alan-dev-provenance.json" 2>/dev/null || true)"
    [ -n "$_md_expected" ] && is_sha256_hex "$_md_expected" || return 1
    [ "$(sha256_file "$INSTALL_DIR/alan-dev")" = "$(printf '%s' "$_md_expected" | tr 'A-F' 'a-f')" ]
}

preflight_all_install_paths() {
    _pf_alan_expected="$(lookup_expected_digest alan)"
    preflight_owned_path "$INSTALL_DIR/alan" "$_pf_alan_expected" "$FORCE" 1

    MANAGED_DEV_BINARY=0
    if is_managed_dev_binary; then
        MANAGED_DEV_BINARY=1
    fi

    for _pf_legacy in alan-os-host alan-dev alan-os-host-dev; do
        if [ "$_pf_legacy" = "alan-dev" ] && [ "$MANAGED_DEV_BINARY" = "1" ]; then
            continue
        fi
        _pf_legacy_expected="$(lookup_expected_digest "$_pf_legacy")"
        preflight_owned_path "$INSTALL_DIR/$_pf_legacy" "$_pf_legacy_expected" 0 0
    done

    DIGEST_ALAN="$_pf_alan_expected"
    DIGEST_LEGACY_HOST="$(lookup_expected_digest alan-os-host)"
    if [ "$MANAGED_DEV_BINARY" = "1" ]; then
        DIGEST_LEGACY_DEV=""
    else
        DIGEST_LEGACY_DEV="$(lookup_expected_digest alan-dev)"
    fi
    DIGEST_LEGACY_DEV_HOST="$(lookup_expected_digest alan-os-host-dev)"
}

acquire_install_lock() {
    mkdir -p "$INSTALL_DIR"
    INSTALL_LOCK="$INSTALL_DIR/.alan-cli-install.lock"
    _lock_attempt=0
    while ! mkdir "$INSTALL_LOCK" 2>/dev/null; do
        _lock_attempt=$((_lock_attempt + 1))
        if [ "$_lock_attempt" -ge 3 ]; then
            fail "installation lock exists at $INSTALL_LOCK; stop any installer before recovering an interrupted installation"
        fi
        sleep 1
    done
    LOCK_ACQUIRED=1
}

validate_and_unpack_archive() {
    _va_archive="$1"
    _va_unpack="$2"

    command -v tar >/dev/null 2>&1 || fail "'tar' is required to unpack release archives"

    _va_list="$(tar -tzf "$_va_archive")" || fail "failed to inspect release archive $_va_archive"
    _va_found_alan=""

    _va_old_ifs="$IFS"
    IFS='
'
    set -f
    for _va_entry in $_va_list; do
        case "$_va_entry" in
            /*)
                set +f
                IFS="$_va_old_ifs"
                fail "refusing unsafe absolute path in archive: $_va_entry"
                ;;
            ..|../*|*/../*|*/..)
                set +f
                IFS="$_va_old_ifs"
                fail "refusing path traversal entry in archive: $_va_entry"
                ;;
            ./alan|alan)
                _va_found_alan="$_va_entry"
                ;;
        esac
    done
    set +f
    IFS="$_va_old_ifs"

    [ -n "$_va_found_alan" ] || fail "release archive does not contain the 'alan' executable"

    mkdir -p "$_va_unpack"
    tar -xzf "$_va_archive" -C "$_va_unpack" "$_va_found_alan" \
        || fail "failed to extract $_va_found_alan from release archive"

    _va_bin="$_va_unpack/alan"
    [ -f "$_va_bin" ] && [ ! -L "$_va_bin" ] \
        || fail "extracted 'alan' entry is not a regular file"

    printf '%s' "$_va_bin"
}

path_contains_dir() {
    _pc_dir="${1%/}"
    [ -n "$_pc_dir" ] || _pc_dir="/"
    _pc_old_ifs="$IFS"
    IFS=':'
    for _pc_item in ${PATH:-}; do
        _pc_norm="${_pc_item%/}"
        [ -n "$_pc_norm" ] || _pc_norm="/"
        if [ "$_pc_norm" = "$_pc_dir" ]; then
            IFS="$_pc_old_ifs"
            return 0
        fi
    done
    IFS="$_pc_old_ifs"
    return 1
}

maybe_update_shell_path() {
    if path_contains_dir "$INSTALL_DIR"; then
        return 0
    fi
    if [ "$NO_MODIFY_PATH" = "1" ] || [ -z "${HOME:-}" ]; then
        return 1
    fi

    _rc_file=""
    _shell_name="${SHELL:-}"
    case "$_shell_name" in
        zsh|*/zsh)
            _rc_file="${ZDOTDIR:-$HOME}/.zshrc"
            ;;
        bash|*/bash)
            if [ "$(uname -s 2>/dev/null || printf '')" = "Darwin" ] && [ -f "$HOME/.bash_profile" ]; then
                _rc_file="$HOME/.bash_profile"
            elif [ -f "$HOME/.bashrc" ]; then
                _rc_file="$HOME/.bashrc"
            elif [ "$(uname -s 2>/dev/null || printf '')" = "Darwin" ]; then
                _rc_file="$HOME/.bash_profile"
            else
                _rc_file="$HOME/.bashrc"
            fi
            ;;
        fish|*/fish)
            _rc_file="$HOME/.config/fish/config.fish"
            ;;
        *)
            _rc_file="$HOME/.profile"
            ;;
    esac

    _rc_dir="${_rc_file%/*}"
    if [ -n "$_rc_dir" ] && [ ! -d "$_rc_dir" ]; then
        mkdir -p "$_rc_dir" 2>/dev/null || return 1
    fi

    _display_dir="$INSTALL_DIR"
    if [ "$INSTALL_DIR" = "${HOME%/}/.local/bin" ]; then
        # shellcheck disable=SC2016
        _display_dir='$HOME/.local/bin'
    fi

    if [ -f "$_rc_file" ]; then
        if grep -Fq "$INSTALL_DIR" "$_rc_file" 2>/dev/null \
            || grep -Fq "$_display_dir" "$_rc_file" 2>/dev/null; then
            return 0
        fi
    fi

    case "$_rc_file" in
        */config.fish)
            {
                printf '\n# Added by Alan installer\n'
                printf 'fish_add_path "%s"\n' "$INSTALL_DIR"
            } >>"$_rc_file" 2>/dev/null || return 1
            ;;
        *)
            {
                printf '\n# Added by Alan installer\n'
                # shellcheck disable=SC2016
                printf 'export PATH="%s:$PATH"\n' "$_display_dir"
            } >>"$_rc_file" 2>/dev/null || return 1
            ;;
    esac

    MODIFIED_RC_FILE="$_rc_file"
    return 0
}

json_escape_string() {
    awk -v s="$1" 'BEGIN {
        gsub(/\\/, "\\\\", s)
        gsub(/"/, "\\\"", s)
        gsub(/\t/, "\\t", s)
        gsub(/\r/, "\\r", s)
        gsub(/\n/, "\\n", s)
        printf "%s", s
    }'
}

is_git_commit_hex() {
    case "$1" in
        *[!0-9a-fA-F]*) return 1 ;;
    esac
    [ "${#1}" -ge 7 ] && [ "${#1}" -le 40 ]
}

resolve_updater_dir() {
    _rud_os="$(uname -s 2>/dev/null || printf '')"
    if [ "$_rud_os" = "Darwin" ]; then
        [ -n "${HOME:-}" ] || return 1
        printf '%s' "${HOME%/}/Library/Application Support/Alan/System Store/services/updater"
        return 0
    fi
    case "${XDG_DATA_HOME:-}" in
        /*)
            printf '%s' "${XDG_DATA_HOME%/}/Alan/System Store/services/updater"
            return 0
            ;;
    esac
    [ -n "${HOME:-}" ] || return 1
    printf '%s' "${HOME%/}/.local/share/Alan/System Store/services/updater"
}

write_install_receipt() {
    _wr_dir="$(resolve_updater_dir)" || return 0
    _wr_receipt="$_wr_dir/install-receipt.json"
    if [ -L "$_wr_receipt" ] || [ -d "$_wr_receipt" ]; then
        return 0
    fi
    mkdir -p "$_wr_dir" 2>/dev/null || return 0

    _wr_channel="$CHANNEL"
    case "${MANIFEST_CHANNEL:-}" in
        stable|beta) _wr_channel="$MANIFEST_CHANNEL" ;;
    esac

    _wr_tag="${MANIFEST_TAG:-}"
    if [ -z "$_wr_tag" ]; then
        if [ "$_wr_channel" = "beta" ]; then
            _wr_tag="beta"
        else
            _wr_tag="v$RESOLVED_VERSION"
        fi
    fi

    _wr_commit="${MANIFEST_COMMIT:-${MANIFEST_TARGET_SHA:-}}"
    if [ -n "$_wr_commit" ] && ! is_git_commit_hex "$_wr_commit"; then
        _wr_commit=""
    fi

    _wr_archive_sha="$ARCHIVE_SHA256"
    _wr_bin_sha="$NEW_DIGEST"
    if [ -n "$INSTALLED_APP_PATH" ]; then
        _wr_archive_sha="$APP_SHA256"
        if [ -f "$INSTALLED_APP_PATH/Contents/Resources/bin/alan" ]; then
            _wr_bin_sha="$(sha256_file "$INSTALLED_APP_PATH/Contents/Resources/bin/alan")"
        fi
    fi

    _wr_now=""
    if command -v date >/dev/null 2>&1; then
        _wr_now="$(date -u +%Y-%m-%dT%H:%M:%SZ 2>/dev/null || printf '')"
    fi

    _wr_tmp="$_wr_dir/.install-receipt.json.tmp.$$"
    {
        printf '{\n'
        printf '  "schema_version": 1,\n'
        printf '  "version": "%s",\n' "$(json_escape_string "$RESOLVED_VERSION")"
        printf '  "channel": "%s",\n' "$(json_escape_string "$_wr_channel")"
        printf '  "tag": "%s"' "$(json_escape_string "$_wr_tag")"
        if [ -n "$_wr_commit" ]; then
            printf ',\n  "commit": "%s"' "$(json_escape_string "$_wr_commit")"
        fi
        if [ -n "$_wr_archive_sha" ]; then
            printf ',\n  "archive_sha256": "%s"' "$(json_escape_string "$_wr_archive_sha")"
        fi
        if [ -n "$_wr_bin_sha" ]; then
            printf ',\n  "binary_sha256": "%s"' "$(json_escape_string "$_wr_bin_sha")"
        fi
        if [ -n "$INSTALLED_APP_PATH" ]; then
            printf ',\n  "app_bundle_path": "%s"' "$(json_escape_string "$INSTALLED_APP_PATH")"
        fi
        printf ',\n  "cli_path": "%s"' "$(json_escape_string "$INSTALL_DIR/alan")"
        if [ -n "$_wr_now" ]; then
            printf ',\n  "installed_at_rfc3339": "%s"' "$(json_escape_string "$_wr_now")"
        fi
        printf '\n}\n'
    } >"$_wr_tmp" 2>/dev/null || { rm -f "$_wr_tmp" 2>/dev/null || true; return 0; }
    mv -f "$_wr_tmp" "$_wr_receipt" 2>/dev/null || { rm -f "$_wr_tmp" 2>/dev/null || true; return 0; }

    if [ -n "$INSTALLED_APP_PATH" ]; then
        _wr_app_receipt="$_wr_dir/app-install-receipt.json"
        if [ ! -L "$_wr_app_receipt" ] && [ ! -d "$_wr_app_receipt" ]; then
            _wr_app_tmp="$_wr_dir/.app-install-receipt.json.tmp.$$"
            cp "$_wr_receipt" "$_wr_app_tmp" 2>/dev/null \
                && mv -f "$_wr_app_tmp" "$_wr_app_receipt" 2>/dev/null \
                || rm -f "$_wr_app_tmp" 2>/dev/null || true
        fi
    fi

    if [ -f "$_wr_dir/last-check.json" ] && [ ! -L "$_wr_dir/last-check.json" ]; then
        rm -f "$_wr_dir/last-check.json" 2>/dev/null || true
    fi
    if [ -z "$REQUESTED_VERSION" ] && [ "$MANIFEST_URL_EXPLICIT" = "0" ] \
        && [ -f "$_wr_dir/channel.json" ] && [ ! -L "$_wr_dir/channel.json" ]; then
        _wr_chan_tmp="$_wr_dir/.channel.json.tmp.$$"
        printf '{\n  "channel": "%s"\n}\n' "$(json_escape_string "$_wr_channel")" >"$_wr_chan_tmp" 2>/dev/null \
            && mv -f "$_wr_chan_tmp" "$_wr_dir/channel.json" 2>/dev/null \
            || rm -f "$_wr_chan_tmp" 2>/dev/null || true
    fi
}

main() {
    [ "${ALAN_INSTALL_CHANNEL+x}" != "x" ] \
        || fail "ALAN_INSTALL_CHANNEL is retired; unset it and install alan"

    parse_args "$@"
    trap cleanup EXIT

    TARGET="$(detect_target)"
    DOWNLOADER="$(require_downloader)"

    if [ "$DRY_RUN" = "1" ]; then
        STAGE_DIR="$(mktemp -d "${TMPDIR:-/tmp}/alan-install-dryrun.XXXXXX")"
        resolve_release_artifact "$DOWNLOADER" "$STAGE_DIR" "$TARGET"
        if [ "$FORCE_APP" = "1" ] && [ -z "$APP_URL" ]; then
            fail "release manifest has no Alan.app artifact for target $TARGET"
        fi
        preflight_all_install_paths
        info "[dry-run] Channel:       $CHANNEL"
        info "[dry-run] Target:        $TARGET"
        info "[dry-run] Version:       $RESOLVED_VERSION"
        info "[dry-run] Manifest URL:  $MANIFEST_URL"
        if [ "$NO_APP" != "1" ] && [ -n "$APP_URL" ]; then
            resolve_app_dir
            preflight_app_dest "$APP_DIR/Alan.app"
            info "[dry-run] App URL:       $APP_URL"
            info "[dry-run] App SHA-256:   $APP_SHA256"
            info "[dry-run] App dir:       $APP_DIR"
            info "[dry-run] Install dir:   $INSTALL_DIR"
            info "[dry-run] CLI symlink:   $INSTALL_DIR/alan -> $APP_DIR/Alan.app/Contents/Resources/bin/alan"
        else
            info "[dry-run] Archive URL:   $ARCHIVE_URL"
            info "[dry-run] SHA-256:       $ARCHIVE_SHA256"
            info "[dry-run] Install dir:   $INSTALL_DIR"
            info "[dry-run] Manifest file: $INSTALL_DIR/.alan-cli-manifest"
        fi
        if ! path_contains_dir "$INSTALL_DIR" && [ "$NO_MODIFY_PATH" != "1" ]; then
            info "[dry-run] Note: $INSTALL_DIR is not on PATH (would update shell rc unless --no-modify-path)"
        fi
        return 0
    fi

    acquire_install_lock
    preflight_all_install_paths

    STAGE_DIR="$(mktemp -d "$INSTALL_DIR/.alan-cli-install.XXXXXX")"
    mkdir -p "$STAGE_DIR/old" "$STAGE_DIR/dl" "$STAGE_DIR/unpack"

    trap 'handle_signal 130' INT
    trap 'handle_signal 129' HUP
    trap 'handle_signal 143' TERM

    resolve_release_artifact "$DOWNLOADER" "$STAGE_DIR/dl" "$TARGET"
    if [ "$FORCE_APP" = "1" ] && [ -z "$APP_URL" ]; then
        fail "release manifest has no Alan.app artifact for target $TARGET"
    fi

    INSTALLED_APP_PATH=""
    if [ "$NO_APP" != "1" ] && [ -n "$APP_URL" ]; then
        install_app_bundle "$DOWNLOADER"
        _staged_symlink_target="$INSTALLED_APP_PATH/Contents/Resources/bin/alan"
        [ -x "$_staged_symlink_target" ] \
            || fail "bundled CLI executable missing at $_staged_symlink_target"
        ln -s "$_staged_symlink_target" "$STAGE_DIR/new-cli-link" \
            || fail "unable to stage CLI symlink"
        NEW_SYMLINK_TARGET="$_staged_symlink_target"
    else
        info "Downloading Alan $RESOLVED_VERSION ($TARGET)..."
        _archive_path="$STAGE_DIR/dl/alan.tar.gz"
        download_file "$DOWNLOADER" "$ARCHIVE_URL" "$_archive_path" \
            || fail "failed to download release archive from $ARCHIVE_URL"

        _actual_archive_sha="$(sha256_file "$_archive_path")"
        if [ "$_actual_archive_sha" != "$ARCHIVE_SHA256" ]; then
            fail "SHA-256 checksum mismatch for $_archive_path (expected $ARCHIVE_SHA256, got $_actual_archive_sha)"
        fi
        info "Verified SHA-256 checksum ($_actual_archive_sha)."

        _unpacked_bin="$(validate_and_unpack_archive "$_archive_path" "$STAGE_DIR/unpack")"
        cp "$_unpacked_bin" "$STAGE_DIR/new-cli"
        chmod 0755 "$STAGE_DIR/new-cli"
        NEW_DIGEST="$(sha256_file "$STAGE_DIR/new-cli")"
        printf 'alan|%s\n' "$NEW_DIGEST" >"$STAGE_DIR/new-manifest"
    fi

    # Re-verify ownership right before retiring existing paths.
    if ! (
        preflight_owned_path "$INSTALL_DIR/alan" "$DIGEST_ALAN" "$FORCE" 1
        preflight_owned_path "$INSTALL_DIR/alan-os-host" "$DIGEST_LEGACY_HOST" 0 0
        if [ "$MANAGED_DEV_BINARY" = "1" ]; then
            is_managed_dev_binary || fail "managed alan-dev changed before retiring existing binaries"
        else
            preflight_owned_path "$INSTALL_DIR/alan-dev" "$DIGEST_LEGACY_DEV" 0 0
        fi
        preflight_owned_path "$INSTALL_DIR/alan-os-host-dev" "$DIGEST_LEGACY_DEV_HOST" 0 0
    ); then
        rollback
        fail "ownership changed before retiring existing binaries"
    fi

    RETIREMENT_STARTED=1
    for _retire_name in alan alan-os-host alan-dev alan-os-host-dev; do
        if [ "$_retire_name" = "alan-dev" ] && [ "$MANAGED_DEV_BINARY" = "1" ]; then
            continue
        fi
        _retire_path="$INSTALL_DIR/$_retire_name"
        if [ -e "$_retire_path" ] || [ -L "$_retire_path" ]; then
            mv "$_retire_path" "$STAGE_DIR/old/$_retire_name" \
                || { rollback; fail "unable to retire $_retire_path"; }
        fi
    done

    for _retire_manifest in \
        "$INSTALL_DIR/.alan-cli-manifest" \
        "$INSTALL_DIR/.alan-cli-manifest-stable" \
        "$INSTALL_DIR/.alan-cli-manifest-dev"
    do
        if [ -e "$_retire_manifest" ] || [ -L "$_retire_manifest" ]; then
            mv "$_retire_manifest" "$STAGE_DIR/old/${_retire_manifest##*/}" \
                || { rollback; fail "unable to retire $_retire_manifest"; }
        fi
    done

    if [ -n "$NEW_SYMLINK_TARGET" ]; then
        mv "$STAGE_DIR/new-cli-link" "$INSTALL_DIR/alan" \
            || { rollback; fail "unable to publish $INSTALL_DIR/alan"; }
    else
        mv "$STAGE_DIR/new-cli" "$INSTALL_DIR/alan" \
            || { rollback; fail "unable to publish $INSTALL_DIR/alan"; }
        mv "$STAGE_DIR/new-manifest" "$INSTALL_DIR/.alan-cli-manifest" \
            || { rollback; fail "unable to publish ownership receipt"; }
    fi

    write_install_receipt

    MODIFIED_RC_FILE=""
    _path_ok=1
    if ! path_contains_dir "$INSTALL_DIR"; then
        if ! maybe_update_shell_path; then
            _path_ok=0
        fi
    fi

    info ""
    if [ -n "$INSTALLED_APP_PATH" ]; then
        info "Installed Alan.app $RESOLVED_VERSION to $INSTALLED_APP_PATH."
        info "Linked Alan CLI $INSTALL_DIR/alan -> $NEW_SYMLINK_TARGET."
        if [ "${APP_SIGNED:-false}" = "true" ] && [ "${APP_NOTARIZED:-false}" = "true" ]; then
            info "Release artifact is Apple Developer ID signed and notarized."
        fi
    else
        info "Installed Alan $RESOLVED_VERSION to $INSTALL_DIR/alan."
        if [ "${TARGET_SIGNED:-false}" = "true" ] && [ "${TARGET_NOTARIZED:-false}" = "true" ]; then
            info "Release artifact is Apple Developer ID signed and notarized."
        fi
    fi
    if [ -n "$MODIFIED_RC_FILE" ]; then
        info "Added $INSTALL_DIR to PATH in $MODIFIED_RC_FILE (restart your shell or run: export PATH=\"$INSTALL_DIR:\$PATH\")."
    elif [ "$_path_ok" = "0" ]; then
        info "Add $INSTALL_DIR to your PATH:"
        info "  export PATH=\"$INSTALL_DIR:\$PATH\""
    fi
    info ""
    info "Next steps:"
    info "  alan login    # authenticate ChatGPT, OpenRouter, Vertex AI, or OpenAI"
    info "  alan          # start a foreground alan9 instance & terminal UI"
    info "  alan update   # check for and install future Alan releases"
}

main "$@"
