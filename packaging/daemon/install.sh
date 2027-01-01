#!/bin/sh
set -eu

API_BASE="${MORINO_INSTALL_API_URL:-https://api.github.com/repos/TexasOct/Morino}"
DOWNLOAD_BASE="${MORINO_INSTALL_DOWNLOAD_BASE:-https://github.com/TexasOct/Morino/releases/download}"
DOWNLOADER="${MORINO_INSTALL_DOWNLOADER:-auto}"
HEALTH_ATTEMPTS="${MORINO_INSTALL_HEALTH_ATTEMPTS:-40}"
HEALTH_DELAY="${MORINO_INSTALL_HEALTH_DELAY:-0.5}"

CHANNEL=stable
VERSION_INPUT=
VERSION_TAG=
VERSION_NIGHTLY_STAMP=
TARGET=auto
NO_SERVICE=0
REMOTE_LISTEN=
ALLOW_INSECURE_REMOTE=0
DRY_RUN=0
CHECKSUM=
ACTION=install
PURGE=0
YES=0

OS=
ARCH=
TAG=
ASSET=
RELEASE_SHA=
HTTP=
SERVICE_MANAGER=
SERVICE_PATH=
ENV_DIR=
ENV_PATH=
SOCKET_PATH=
BIN=
SUPERVISOR_BIN=
BUILD_META_PATH=
SUPERVISOR_DIR=
tmp=
KEEP_TMP=0
TRANSACTION=0
HAD_BIN=0
HAD_SUPERVISOR=0
HAD_BUILD_META=0
HAD_SERVICE=0
CREATED_ENV=0
HOT_UPGRADE=0

info() {
    printf '%s\n' "$*"
}

warn() {
    printf 'warning: %s\n' "$*" >&2
}

die() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

cleanup() {
    if [ "$KEEP_TMP" -ne 1 ] && [ -n "$tmp" ] && [ -d "$tmp" ]; then
        rm -rf "$tmp"
    fi
    if [ -n "$BIN" ]; then
        rm -f "$BIN.new.$$" "$BIN.rollback.$$" 2>/dev/null || true
    fi
    if [ -n "$SUPERVISOR_BIN" ]; then
        rm -f "$SUPERVISOR_BIN.new.$$" "$SUPERVISOR_BIN.rollback.$$" 2>/dev/null || true
    fi
    if [ -n "$BUILD_META_PATH" ]; then
        rm -f "$BUILD_META_PATH.new.$$" "$BUILD_META_PATH.rollback.$$" 2>/dev/null || true
    fi
    if [ -n "$SERVICE_PATH" ]; then
        rm -f "$SERVICE_PATH.new.$$" "$SERVICE_PATH.rollback.$$" 2>/dev/null || true
    fi
}

on_signal() {
    trap - HUP INT TERM
    if [ "$TRANSACTION" -eq 1 ]; then
        rollback || true
    fi
    exit 130
}

have() {
    command -v "$1" >/dev/null 2>&1
}

usage() {
    cat <<'EOF'
Usage: install.sh [options]

Install the Morino standalone daemon for the current non-root user.

Release selection:
  --channel stable|nightly     Install the newest release in a channel (default: stable)
  --version TAG|VERSION        Pin an exact release tag or version identity
  --target auto|TARGET         Override platform detection:
                               linux-amd64, linux-arm64, macos-arm64
  --checksum SHA256            Require this exact SHA-256 for the daemon archive
  --dry-run                    Resolve and print the plan without writing files

Service:
  --no-service                 Install only the binary; do not register systemd/launchd
  --listen-remote ADDR         Configure the test-only remote listener
  --allow-insecure-remote      Permit a non-loopback --listen-remote address

Maintenance:
  --uninstall                  Stop and remove the service and binary; keep data/config
  --purge                      Also delete daemon data and config; requires --yes
  --yes                        Confirm --purge without prompting

Other:
  -h, --help                   Show this help

Do not run this script as root or with sudo.
EOF
}

select_downloader() {
    case "$DOWNLOADER" in
        auto)
            if have curl; then
                HTTP=curl
            elif have wget; then
                HTTP=wget
            else
                die "curl or wget is required"
            fi
            ;;
        curl)
            have curl || die "curl was requested but is not available"
            HTTP=curl
            ;;
        wget)
            have wget || die "wget was requested but is not available"
            HTTP=wget
            ;;
        *)
            die "MORINO_INSTALL_DOWNLOADER must be auto, curl, or wget"
            ;;
    esac
}

api_get() {
    case "$HTTP" in
        curl)
            curl -fsSL --retry 3 --connect-timeout 15 \
                -H 'Accept: application/vnd.github+json' "$1"
            ;;
        wget)
            wget -qO- --header='Accept: application/vnd.github+json' "$1"
            ;;
    esac
}

download_to() {
    case "$HTTP" in
        curl)
            curl -fsSL --retry 3 --connect-timeout 15 -o "$2" "$1"
            ;;
        wget)
            wget -q -O "$2" "$1"
            ;;
    esac
}

sha256_of() {
    if have sha256sum; then
        sha256sum "$1" | awk '{print $1}'
    elif have shasum; then
        shasum -a 256 "$1" | awk '{print $1}'
    else
        die "sha256sum or shasum is required"
    fi
}

validate_sha256() {
    printf '%s' "$1" | grep -Eq '^[0-9a-f]{64}$' ||
        die "expected a 64-character hexadecimal SHA-256 checksum"
}

normalize_version() {
    input=$1
    VERSION_TAG=
    VERSION_NIGHTLY_STAMP=
    case "$input" in
        v[0-9]*.[0-9]*.[0-9]*)
            candidate=$input
            ;;
        nightly-[0-9]*)
            candidate=$input
            ;;
        *-nightly.*+*)
            candidate=$(printf '%s' "$input" |
                sed -n 's/^[0-9][0-9]*\.[0-9][0-9]*\.[0-9][0-9]*-nightly\.\([0-9][0-9]*\)+\([0-9a-f][0-9a-f]*\)$/nightly-\1-\2/p')
            ;;
        *-nightly.*)
            stamp=$(printf '%s' "$input" |
                sed -n 's/^[0-9][0-9]*\.[0-9][0-9]*\.[0-9][0-9]*-nightly\.\([0-9][0-9]*\)$/\1/p')
            if printf '%s' "$stamp" | grep -Eq '^[0-9]{12}$'; then
                VERSION_NIGHTLY_STAMP=$stamp
                return 0
            fi
            candidate=$input
            ;;
        [0-9]*.[0-9]*.[0-9]*)
            candidate="v$input"
            ;;
        *)
            candidate=$input
            ;;
    esac
    if ! printf '%s' "$candidate" |
        grep -Eq '^(v[0-9]+\.[0-9]+\.[0-9]+|nightly-[0-9]{12}-[0-9a-f]{12})$'; then
        die "invalid --version '$input'; expected vX.Y.Z, X.Y.Z, a nightly tag, or X.Y.Z-nightly.STAMP"
    fi
    VERSION_TAG=$candidate
}

validate_remote_listen() {
    [ -n "$REMOTE_LISTEN" ] || return 0

    if ! printf '%s' "$REMOTE_LISTEN" |
        grep -Eq '^((tcp|morino)://)?(\[[0-9A-Fa-f:]+\]|[A-Za-z0-9.-]+):[0-9]+$'; then
        die "invalid --listen-remote '$REMOTE_LISTEN'; expected host:port or tcp://host:port"
    fi

    addr=$REMOTE_LISTEN
    case "$addr" in
        *://*)
            addr=${addr#*://}
            ;;
    esac
    case "$addr" in
        \[*\]:*)
            host=${addr#\[}
            host=${host%%\]*}
            port=${addr##*:}
            ;;
        *)
            host=${addr%:*}
            port=${addr##*:}
            ;;
    esac
    if [ "$port" -lt 1 ] || [ "$port" -gt 65535 ]; then
        die "--listen-remote port must be between 1 and 65535"
    fi
    case "$host" in
        127.*|localhost|::1)
            ;;
        *)
            if [ "$ALLOW_INSECURE_REMOTE" -ne 1 ]; then
                die "refusing non-loopback --listen-remote: the current remote listener uses unauthenticated RemoteNoAuth. Use a loopback address with an SSH tunnel, or pass --allow-insecure-remote only on an isolated trusted test network."
            fi
            warn "--listen-remote $REMOTE_LISTEN is not loopback and has no remote authentication"
            ;;
    esac
}

detect_platform() {
    OS=$(uname -s 2>/dev/null || true)
    ARCH=$(uname -m 2>/dev/null || true)
    case "$OS" in
        Linux|Darwin)
            ;;
        *)
            die "unsupported operating system '$OS'; supported targets: Linux and macOS arm64"
            ;;
    esac

    if [ "$OS" = Darwin ] && [ "$ARCH" = x86_64 ]; then
        rosetta_arm=0
        if have sysctl &&
            [ "$(sysctl -in sysctl.proc_translated 2>/dev/null || true)" = 1 ] &&
            [ "$(sysctl -in hw.optional.arm64 2>/dev/null || true)" = 1 ]; then
            rosetta_arm=1
        fi
        if [ "$rosetta_arm" -ne 1 ]; then
            die "macOS x86_64 is not supported; Apple Silicon arm64 is required"
        fi
    fi

    if [ "$TARGET" != auto ]; then
        return 0
    fi
    case "$OS:$ARCH" in
        Linux:x86_64|Linux:amd64)
            TARGET=linux-amd64
            ;;
        Linux:aarch64|Linux:arm64)
            TARGET=linux-arm64
            ;;
        Darwin:arm64)
            TARGET=macos-arm64
            ;;
        Darwin:x86_64)
            TARGET=macos-arm64
            ;;
        *)
            die "unsupported platform '$OS $ARCH'; use --target to select linux-amd64, linux-arm64, or macos-arm64"
            ;;
    esac
}

set_layout() {
    BIN="$HOME/.local/bin/morino-daemon"
    SUPERVISOR_BIN="$HOME/.local/bin/morino-supervisor"
    BUILD_META_PATH="$HOME/.local/bin/morino-daemon.build.json"
    if [ "$ACTION" = uninstall ]; then
        case "$OS" in
            Linux)
                SERVICE_MANAGER=systemd
                ;;
            Darwin)
                SERVICE_MANAGER=launchd
                ;;
            *)
                die "unsupported operating system '$OS'"
                ;;
        esac
    elif [ "$NO_SERVICE" -eq 1 ]; then
        SERVICE_MANAGER=none
    else
        case "$OS" in
            Linux)
                SERVICE_MANAGER=systemd
                ;;
            Darwin)
                SERVICE_MANAGER=launchd
                ;;
            *)
                die "unsupported operating system '$OS'"
                ;;
        esac
    fi

    case "$SERVICE_MANAGER" in
        systemd)
            SERVICE_PATH="$HOME/.config/systemd/user/morino-daemon.service"
            ENV_DIR="$HOME/.config/morino-daemon"
            ENV_PATH="$ENV_DIR/daemon.env"
            runtime_dir=${XDG_RUNTIME_DIR:-/run/user/$(id -u)}
            SOCKET_PATH="$runtime_dir/morino-daemon/daemon.sock"
            SUPERVISOR_DIR="$runtime_dir/morino-daemon/sup"
            ;;
        launchd)
            SERVICE_PATH="$HOME/Library/LaunchAgents/app.morino.daemon.plist"
            SOCKET_PATH="$HOME/.morino-standalone/run/daemon.sock"
            SUPERVISOR_DIR="$HOME/.morino-standalone/sup"
            ;;
        none)
            SOCKET_PATH="$HOME/.morino-standalone/run/daemon.sock"
            SUPERVISOR_DIR="$HOME/.morino-standalone/sup"
            ;;
    esac
}

preflight_service() {
    case "$SERVICE_MANAGER" in
        systemd)
            have systemctl || die "systemctl is required for the systemd user service; rerun with --no-service to install only the binary"
            systemctl --user show-environment >/dev/null 2>&1 ||
                die "systemd user session is unavailable; log in as the target user or rerun with --no-service"
            ;;
        launchd)
            have launchctl || die "launchctl is required for the LaunchAgent; rerun with --no-service to install only the binary"
            ;;
    esac
}

resolve_release() {
    select_downloader
    if [ -n "$VERSION_TAG" ]; then
        TAG=$VERSION_TAG
    else
        releases_url="$API_BASE/releases?per_page=50"
        body=$(api_get "$releases_url") || {
            die "could not query GitHub Releases at $API_BASE"
        }
        tags=$(printf '%s\n' "$body" |
            grep -oE '"tag_name": *"[^"]+"' |
            sed -E 's/.*"tag_name": *"//; s/"$//' || true)
        [ -n "$tags" ] || die "no published releases were found"
        if [ -n "$VERSION_NIGHTLY_STAMP" ]; then
            TAG=$(printf '%s\n' "$tags" |
                grep -E "^nightly-${VERSION_NIGHTLY_STAMP}-[0-9a-f]{12}\$" |
                head -n 1 || true)
            [ -n "$TAG" ] || die "no published nightly release was found for timestamp $VERSION_NIGHTLY_STAMP"
        else
            case "$CHANNEL" in
                stable)
                    TAG=$(printf '%s\n' "$tags" |
                        grep -E '^v[0-9]+\.[0-9]+\.[0-9]+$' |
                        head -n 1 || true)
                    ;;
                nightly)
                    TAG=$(printf '%s\n' "$tags" |
                        grep -E '^nightly-[0-9]{12}-[0-9a-f]{12}$' |
                        head -n 1 || true)
                    ;;
            esac
            [ -n "$TAG" ] || die "no published $CHANNEL release was found; use --version to pin one"
        fi
    fi

    release_url="$API_BASE/releases/tags/$TAG"
    release=$(api_get "$release_url") || {
        die "release $TAG was not found at $API_BASE"
    }
    asset_matches=$(printf '%s\n' "$release" |
        grep -oE '"name": *"morino-daemon-[^"]*-'"$TARGET"'\.tar\.gz"' |
        sed -E 's/.*"name": *"//; s/"$//' || true)
    asset_count=$(printf '%s\n' "$asset_matches" | grep -c . || true)
    [ "$asset_count" -eq 1 ] ||
        die "expected one $TARGET daemon archive in release $TAG, found $asset_count"
    ASSET=$asset_matches
    printf '%s' "$ASSET" | grep -Eq '^[A-Za-z0-9._+-]+$' ||
        die "release contained an unexpected asset name"

    sums_file="$tmp/SHA256SUMS"
    download_to "$DOWNLOAD_BASE/$TAG/SHA256SUMS" "$sums_file" || {
        die "could not download SHA256SUMS for $TAG"
    }
    RELEASE_SHA=$(awk -v name="$ASSET" '
        {
            file = $2
            sub(/^\*/, "", file)
            if (file == name) {
                print $1
                exit
            }
        }
    ' "$sums_file")
    [ -n "$RELEASE_SHA" ] || die "SHA256SUMS for $TAG does not list $ASSET"
    validate_sha256 "$RELEASE_SHA"
    if [ -n "$CHECKSUM" ]; then
        validate_sha256 "$CHECKSUM"
        [ "$CHECKSUM" = "$RELEASE_SHA" ] ||
            die "release SHA256SUMS does not match --checksum for $ASSET"
    fi
}

print_plan() {
    planned_service=none
    case "$SERVICE_MANAGER" in
        systemd)
            planned_service="systemd user service ($SERVICE_PATH)"
            ;;
        launchd)
            planned_service="LaunchAgent ($SERVICE_PATH)"
            ;;
    esac
    info "tag: $TAG"
    info "target: $TARGET"
    info "asset: $ASSET"
    info "url: $DOWNLOAD_BASE/$TAG/$ASSET"
    info "sha256: $RELEASE_SHA"
    info "binary: $BIN"
    info "service: $planned_service"
    if [ -n "$REMOTE_LISTEN" ]; then
        info "remote_listen: $REMOTE_LISTEN"
    fi
}

rollback_cold() {
    failed=0
    if [ "$SERVICE_MANAGER" = systemd ]; then
        systemctl --user stop morino-daemon.service >/dev/null 2>&1 || true
        if [ "$HAD_SERVICE" -eq 0 ]; then
            systemctl --user disable --now morino-daemon.service >/dev/null 2>&1 || true
        fi
        if [ "$HAD_BIN" -eq 1 ]; then
            if cp -p "$tmp/backup/morino-daemon" "$BIN.rollback.$$" &&
                chmod 755 "$BIN.rollback.$$" &&
                mv -f "$BIN.rollback.$$" "$BIN"; then
                :
            else
                failed=1
            fi
        else
            rm -f "$BIN" || failed=1
        fi
        if [ "$HAD_SUPERVISOR" -eq 1 ]; then
            if cp -p "$tmp/backup/morino-supervisor" "$SUPERVISOR_BIN.rollback.$$" &&
                chmod 755 "$SUPERVISOR_BIN.rollback.$$" &&
                mv -f "$SUPERVISOR_BIN.rollback.$$" "$SUPERVISOR_BIN"; then
                :
            else
                failed=1
            fi
        else
            rm -f "$SUPERVISOR_BIN" || failed=1
        fi
        if [ "$HAD_BUILD_META" -eq 1 ]; then
            if cp -p "$tmp/backup/morino-daemon.build.json" "$BUILD_META_PATH.rollback.$$" &&
                chmod 644 "$BUILD_META_PATH.rollback.$$" &&
                mv -f "$BUILD_META_PATH.rollback.$$" "$BUILD_META_PATH"; then
                :
            else
                failed=1
            fi
        else
            rm -f "$BUILD_META_PATH" || failed=1
        fi
        if [ "$HAD_SERVICE" -eq 1 ]; then
            if cp -p "$tmp/backup/morino-daemon.service" "$SERVICE_PATH.rollback.$$" &&
                mv -f "$SERVICE_PATH.rollback.$$" "$SERVICE_PATH"; then
                :
            else
                failed=1
            fi
        else
            rm -f "$SERVICE_PATH" || failed=1
        fi
        if [ "$CREATED_ENV" -eq 1 ]; then
            rm -f "$ENV_PATH" || failed=1
            rmdir "$ENV_DIR" 2>/dev/null || true
        fi
        systemctl --user daemon-reload >/dev/null 2>&1 || true
        if [ "$HAD_SERVICE" -eq 1 ]; then
            systemctl --user enable --now morino-daemon.service >/dev/null 2>&1 ||
                failed=1
        fi
    else
        launchctl bootout "gui/$(id -u)/app.morino.daemon" >/dev/null 2>&1 || true
        if [ "$HAD_BIN" -eq 1 ]; then
            if cp -p "$tmp/backup/morino-daemon" "$BIN.rollback.$$" &&
                chmod 755 "$BIN.rollback.$$" &&
                mv -f "$BIN.rollback.$$" "$BIN"; then
                :
            else
                failed=1
            fi
        else
            rm -f "$BIN" || failed=1
        fi
        if [ "$HAD_SUPERVISOR" -eq 1 ]; then
            if cp -p "$tmp/backup/morino-supervisor" "$SUPERVISOR_BIN.rollback.$$" &&
                chmod 755 "$SUPERVISOR_BIN.rollback.$$" &&
                mv -f "$SUPERVISOR_BIN.rollback.$$" "$SUPERVISOR_BIN"; then
                :
            else
                failed=1
            fi
        else
            rm -f "$SUPERVISOR_BIN" || failed=1
        fi
        if [ "$HAD_BUILD_META" -eq 1 ]; then
            if cp -p "$tmp/backup/morino-daemon.build.json" "$BUILD_META_PATH.rollback.$$" &&
                chmod 644 "$BUILD_META_PATH.rollback.$$" &&
                mv -f "$BUILD_META_PATH.rollback.$$" "$BUILD_META_PATH"; then
                :
            else
                failed=1
            fi
        else
            rm -f "$BUILD_META_PATH" || failed=1
        fi
        if [ "$HAD_SERVICE" -eq 1 ]; then
            if cp -p "$tmp/backup/app.morino.daemon.plist" \
                "$SERVICE_PATH.rollback.$$" &&
                mv -f "$SERVICE_PATH.rollback.$$" "$SERVICE_PATH"; then
                :
            else
                failed=1
            fi
            launchctl bootstrap "gui/$(id -u)" "$SERVICE_PATH" >/dev/null 2>&1 ||
                failed=1
        else
            rm -f "$SERVICE_PATH" || failed=1
        fi
    fi
    return "$failed"
}

rollback() {
    failed=0
    if [ "$HOT_UPGRADE" -eq 1 ]; then
        if [ "$HAD_BIN" -eq 1 ]; then
            if cp -p "$tmp/backup/morino-daemon" "$BIN.rollback.$$" &&
                chmod 755 "$BIN.rollback.$$" &&
                mv -f "$BIN.rollback.$$" "$BIN"; then
                :
            else
                failed=1
            fi
        fi
        if [ "$HAD_SUPERVISOR" -eq 1 ]; then
            if cp -p "$tmp/backup/morino-supervisor" "$SUPERVISOR_BIN.rollback.$$" &&
                chmod 755 "$SUPERVISOR_BIN.rollback.$$" &&
                mv -f "$SUPERVISOR_BIN.rollback.$$" "$SUPERVISOR_BIN"; then
                :
            else
                failed=1
            fi
        fi
        if [ "$HAD_BUILD_META" -eq 1 ]; then
            if cp -p "$tmp/backup/morino-daemon.build.json" "$BUILD_META_PATH.rollback.$$" &&
                chmod 644 "$BUILD_META_PATH.rollback.$$" &&
                mv -f "$BUILD_META_PATH.rollback.$$" "$BUILD_META_PATH"; then
                :
            else
                failed=1
            fi
        else
            rm -f "$BUILD_META_PATH" || failed=1
        fi
        if [ "$failed" -eq 0 ] && "$SUPERVISOR_BIN" reload --state-dir "$SUPERVISOR_DIR" >/dev/null 2>&1; then
            TRANSACTION=0
            return 0
        fi
        HOT_UPGRADE=0
        if ! rollback_cold; then
            failed=1
        fi
    else
        if ! rollback_cold; then
            failed=1
        fi
    fi
    TRANSACTION=0
    if [ "$failed" -ne 0 ]; then
        KEEP_TMP=1
        printf 'warning: rollback was incomplete; previous files are kept in %s/backup\n' "$tmp" >&2
        return 1
    fi
    return 0
}

wait_healthy() {
    attempt=1
    while [ "$attempt" -le "$HEALTH_ATTEMPTS" ]; do
        if "$BIN" health --socket "$SOCKET_PATH" >/dev/null 2>&1; then
            return 0
        fi
        if [ "$attempt" -lt "$HEALTH_ATTEMPTS" ]; then
            sleep "$HEALTH_DELAY" 2>/dev/null || true
        fi
        attempt=$((attempt + 1))
    done
    return 1
}

install_daemon() {
    tmp=$(mktemp -d "${TMPDIR:-/tmp}/morino-install.XXXXXX")
    chmod 700 "$tmp"
    resolve_release
    if [ "$DRY_RUN" -eq 1 ]; then
        print_plan
        return 0
    fi
    preflight_service

    archive="$tmp/$ASSET"
    download_to "$DOWNLOAD_BASE/$TAG/$ASSET" "$archive" || {
        die "could not download $ASSET"
    }
    actual_sha=$(sha256_of "$archive")
    [ "$actual_sha" = "$RELEASE_SHA" ] || {
        die "checksum mismatch for $ASSET (expected $RELEASE_SHA, got $actual_sha)"
    }

    if tar -tzf "$archive" | grep -Eq '(^/|(^|/)\.\.(/|$))'; then
        die "archive $ASSET contains an unsafe path"
    fi
    mkdir -p "$tmp/extract"
    tar -xzf "$archive" -C "$tmp/extract" || {
        die "could not extract $ASSET"
    }
    binaries=$(find "$tmp/extract" -type f -name morino-daemon -print || true)
    binary_count=$(printf '%s\n' "$binaries" | grep -c . || true)
    [ "$binary_count" -eq 1 ] || die "archive $ASSET does not contain exactly one daemon binary"
    case "$binaries" in
        */bin/morino-daemon)
            ;;
        *)
            die "archive $ASSET has an unexpected daemon binary path"
            ;;
    esac
    root=${binaries%/bin/morino-daemon}
    supervisor_bin="$root/bin/morino-supervisor"
    [ -f "$supervisor_bin" ] || die "archive $ASSET is missing bin/morino-supervisor"
    [ -x "$supervisor_bin" ] || die "archive $ASSET supervisor binary is not executable"
    [ -f "$root/build.json" ] || die "archive $ASSET is missing build.json"
    [ -x "$binaries" ] || die "archive $ASSET daemon binary is not executable"

    binary_sha=$(sha256_of "$binaries")
    recorded_sha=$(grep -oE '"binary_sha256": *"[0-9a-f]{64}"' "$root/build.json" |
        sed -E 's/.*"binary_sha256": *"//; s/"$//' || true)
    [ -n "$recorded_sha" ] || die "archive build.json does not record binary_sha256"
    [ "$binary_sha" = "$recorded_sha" ] ||
        die "daemon binary checksum does not match build.json"

    supervisor_sha=$(sha256_of "$supervisor_bin")
    recorded_supervisor_sha=$(grep -oE '"supervisor_sha256": *"[0-9a-f]{64}"' "$root/build.json" |
        sed -E 's/.*"supervisor_sha256": *"//; s/"$//' || true)
    [ -n "$recorded_supervisor_sha" ] || die "archive build.json does not record supervisor_sha256"
    [ "$supervisor_sha" = "$recorded_supervisor_sha" ] ||
        die "supervisor binary checksum does not match build.json"

    case "$TARGET" in
        linux-amd64)
            expected_triple=x86_64-unknown-linux-gnu
            ;;
        linux-arm64)
            expected_triple=aarch64-unknown-linux-gnu
            ;;
        macos-arm64)
            expected_triple=aarch64-apple-darwin
            ;;
    esac
    grep -Eq "\"target\": *\"$expected_triple\"" "$root/build.json" ||
        die "archive build.json target does not match $TARGET"

    "$binaries" --help >/dev/null 2>&1 || {
        die "downloaded daemon binary cannot run on this host; check --target"
    }
    "$supervisor_bin" --help >/dev/null 2>&1 || {
        die "downloaded supervisor binary cannot run on this host; check --target"
    }

    mkdir -p "$HOME/.local/bin"
    [ ! -d "$BIN" ] || die "$BIN is a directory"
    [ ! -d "$SUPERVISOR_BIN" ] || die "$SUPERVISOR_BIN is a directory"
    [ ! -d "$BUILD_META_PATH" ] || die "$BUILD_META_PATH is a directory"

    if [ "$SERVICE_MANAGER" = none ]; then
        cp "$binaries" "$BIN.new.$$"
        chmod 755 "$BIN.new.$$"
        mv -f "$BIN.new.$$" "$BIN"
        cp "$supervisor_bin" "$SUPERVISOR_BIN.new.$$"
        chmod 755 "$SUPERVISOR_BIN.new.$$"
        mv -f "$SUPERVISOR_BIN.new.$$" "$SUPERVISOR_BIN"
        cp "$root/build.json" "$BUILD_META_PATH.new.$$"
        chmod 644 "$BUILD_META_PATH.new.$$"
        mv -f "$BUILD_META_PATH.new.$$" "$BUILD_META_PATH"
        info "installed morino-daemon $TAG ($TARGET) to $BIN"
        info "installed morino-supervisor $TAG ($TARGET) to $SUPERVISOR_BIN"
        info "service not configured (--no-service)"
        return 0
    fi

    mkdir -p "$tmp/backup"
    if [ -e "$BIN" ] || [ -L "$BIN" ]; then
        cp -p "$BIN" "$tmp/backup/morino-daemon"
        HAD_BIN=1
    fi
    if [ -e "$SUPERVISOR_BIN" ] || [ -L "$SUPERVISOR_BIN" ]; then
        cp -p "$SUPERVISOR_BIN" "$tmp/backup/morino-supervisor"
        HAD_SUPERVISOR=1
    fi
    if [ -e "$BUILD_META_PATH" ] || [ -L "$BUILD_META_PATH" ]; then
        cp -p "$BUILD_META_PATH" "$tmp/backup/morino-daemon.build.json"
        HAD_BUILD_META=1
    fi
    if [ -e "$SERVICE_PATH" ] || [ -L "$SERVICE_PATH" ]; then
        [ ! -d "$SERVICE_PATH" ] || die "$SERVICE_PATH is a directory"
        cp -p "$SERVICE_PATH" "$tmp/backup/$(basename "$SERVICE_PATH")"
        HAD_SERVICE=1
    fi

    if [ "$SERVICE_MANAGER" = systemd ]; then
        mkdir -p "$(dirname "$SERVICE_PATH")" "$ENV_DIR"
        if [ -n "$REMOTE_LISTEN" ]; then
            awk -v addr="$REMOTE_LISTEN" '
                /^ExecStart=/ {
                    sub(/(--unix-only )?--listen %t\/morino-daemon\/daemon\.sock/, "--listen %t/morino-daemon/daemon.sock --listen-remote " addr)
                    print
                    next
                }
                { print }
            ' "$root/config/morino-daemon.service" > "$tmp/morino-daemon.service"
            grep -q '^ExecStart=.*--listen-remote ' "$tmp/morino-daemon.service" ||
                die "could not render the systemd unit from the daemon archive"
        else
            cp "$root/config/morino-daemon.service" "$tmp/morino-daemon.service"
        fi
        rendered_service="$tmp/morino-daemon.service"
    else
        mkdir -p "$(dirname "$SERVICE_PATH")"
        xml_home=$(printf '%s' "$HOME" | sed 's/&/\&amp;/g; s/</\&lt;/g; s/>/\&gt;/g')
        escaped_home=$(printf '%s' "$xml_home" | sed 's/[\\&|]/\\&/g')
        sed "s|/Users/REPLACE_ME|$escaped_home|g" \
            "$root/config/app.morino.daemon.plist" > "$tmp/app.morino.daemon.plist"
        if grep -q '/Users/REPLACE_ME' "$tmp/app.morino.daemon.plist"; then
            die "could not render the LaunchAgent plist from the daemon archive"
        fi
        if [ -n "$REMOTE_LISTEN" ]; then
            awk -v addr="$REMOTE_LISTEN" '
                /<string>--unix-only<\/string>/ {
                    print "        <string>--listen-remote</string>"
                    print "        <string>" addr "</string>"
                    inserted = 1
                    next
                }
                /<string>--listen<\/string>/ && !inserted {
                    print "        <string>--listen-remote</string>"
                    print "        <string>" addr "</string>"
                    inserted = 1
                }
                { print }
            ' "$tmp/app.morino.daemon.plist" > "$tmp/app.morino.daemon.plist.new"
            mv "$tmp/app.morino.daemon.plist.new" "$tmp/app.morino.daemon.plist"
            grep -q '<string>--listen-remote</string>' "$tmp/app.morino.daemon.plist" ||
                die "could not render the LaunchAgent plist from the daemon archive"
        fi
        rendered_service="$tmp/app.morino.daemon.plist"
    fi

    HOT_UPGRADE=0
    if [ "$HAD_SERVICE" -eq 1 ] && [ -S "$SUPERVISOR_DIR/control.sock" ] && cmp -s "$SERVICE_PATH" "$rendered_service"; then
        HOT_UPGRADE=1
    fi

    TRANSACTION=1
    if [ "$HOT_UPGRADE" -eq 0 ]; then
        if [ "$SERVICE_MANAGER" = systemd ]; then
            systemctl --user stop morino-daemon.service >/dev/null 2>&1 || true
        else
            launchctl bootout "gui/$(id -u)/app.morino.daemon" >/dev/null 2>&1 || true
        fi
    fi

    if ! {
        cp "$binaries" "$BIN.new.$$" &&
        chmod 755 "$BIN.new.$$" &&
        mv -f "$BIN.new.$$" "$BIN" &&
        cp "$supervisor_bin" "$SUPERVISOR_BIN.new.$$" &&
        chmod 755 "$SUPERVISOR_BIN.new.$$" &&
        mv -f "$SUPERVISOR_BIN.new.$$" "$SUPERVISOR_BIN" &&
        cp "$root/build.json" "$BUILD_META_PATH.new.$$" &&
        chmod 644 "$BUILD_META_PATH.new.$$" &&
        mv -f "$BUILD_META_PATH.new.$$" "$BUILD_META_PATH"
    }; then
        rollback || true
        die "could not install the daemon binaries"
    fi

    if [ "$HOT_UPGRADE" -eq 1 ]; then
        if ! "$SUPERVISOR_BIN" reload --state-dir "$SUPERVISOR_DIR" >/dev/null 2>&1; then
            rollback || true
            die "supervisor reload failed at $SUPERVISOR_DIR; previous installation restored"
        fi
    elif [ "$SERVICE_MANAGER" = systemd ]; then
        if [ ! -e "$ENV_PATH" ] && [ ! -L "$ENV_PATH" ]; then
            cp "$root/config/daemon.env.example" "$ENV_PATH.new.$$" &&
                chmod 600 "$ENV_PATH.new.$$" &&
                mv -f "$ENV_PATH.new.$$" "$ENV_PATH" || {
                rollback || true
                die "could not install $ENV_PATH"
            }
            CREATED_ENV=1
        fi
        cp "$tmp/morino-daemon.service" "$SERVICE_PATH.new.$$" &&
            chmod 644 "$SERVICE_PATH.new.$$" &&
            mv -f "$SERVICE_PATH.new.$$" "$SERVICE_PATH" || {
            rollback || true
            die "could not install $SERVICE_PATH"
        }
        systemctl --user daemon-reload || {
            rollback || true
            die "systemctl --user daemon-reload failed"
        }
        systemctl --user enable --now morino-daemon.service || {
            rollback || true
            die "could not enable and start morino-daemon.service"
        }
    else
        cp "$tmp/app.morino.daemon.plist" "$SERVICE_PATH.new.$$" &&
            chmod 644 "$SERVICE_PATH.new.$$" &&
            mv -f "$SERVICE_PATH.new.$$" "$SERVICE_PATH" || {
            rollback || true
            die "could not install $SERVICE_PATH"
        }
        launchctl bootstrap "gui/$(id -u)" "$SERVICE_PATH" || {
            rollback || true
            die "launchctl bootstrap failed"
        }
    fi

    if ! wait_healthy; then
        if [ "$SERVICE_MANAGER" = systemd ]; then
            logs_hint="journalctl --user -u morino-daemon.service"
        else
            logs_hint="launchctl print gui/$(id -u)/app.morino.daemon"
        fi
        rollback || true
        die "daemon did not become healthy at $SOCKET_PATH; previous installation restored (check $logs_hint)"
    fi
    TRANSACTION=0
    info "installed morino-daemon $TAG ($TARGET) to $BIN"
    if [ "$HOT_UPGRADE" -eq 1 ]; then
        info "upgrade: hot-reloaded via morino-supervisor"
    fi
    case "$SERVICE_MANAGER" in
        systemd)
            info "service: systemd user unit ($SERVICE_PATH)"
            info "health: ok ($SOCKET_PATH)"
            ;;
        launchd)
            info "service: LaunchAgent ($SERVICE_PATH)"
            info "health: ok ($SOCKET_PATH)"
            ;;
    esac
    if [ -n "$REMOTE_LISTEN" ]; then
        info "remote listener: $REMOTE_LISTEN (unauthenticated development transport)"
    fi
}

uninstall_daemon() {
    if [ "$PURGE" -eq 1 ]; then
        data_root="$HOME/.morino-standalone"
        config_root="$HOME/.config/morino-daemon"
        [ ! -L "$data_root" ] || die "refusing to purge symlinked $data_root"
        [ ! -L "$config_root" ] || die "refusing to purge symlinked $config_root"
    fi
    if [ "$DRY_RUN" -eq 1 ]; then
        info "[dry-run] would stop and remove the service and binary"
        case "$OS" in
            Linux)
                info "[dry-run] systemd user unit: $SERVICE_PATH"
                ;;
            Darwin)
                info "[dry-run] LaunchAgent: $SERVICE_PATH"
                ;;
        esac
        info "[dry-run] binary: $BIN"
        if [ "$PURGE" -eq 1 ]; then
            info "[dry-run] would purge $HOME/.morino-standalone and $HOME/.config/morino-daemon"
        else
            info "[dry-run] would keep daemon data, logs, and daemon.env"
        fi
        return 0
    fi
    if [ "$PURGE" -eq 1 ]; then
        [ "$YES" -eq 1 ] || die "--purge deletes daemon data and requires --yes"
    fi

    if [ "$OS" = Linux ]; then
        if have systemctl && [ -f "$SERVICE_PATH" ]; then
            if ! systemctl --user disable --now morino-daemon.service >/dev/null 2>&1; then
                warn "could not stop or disable morino-daemon.service via systemctl --user"
            fi
            systemctl --user daemon-reload >/dev/null 2>&1 || true
        fi
    elif [ "$OS" = Darwin ]; then
        if have launchctl; then
            launchctl bootout "gui/$(id -u)/app.morino.daemon" >/dev/null 2>&1 || true
        fi
    fi

    if [ -n "$SERVICE_PATH" ]; then
        rm -f "$SERVICE_PATH"
    fi
    rm -f "$BIN" "$SUPERVISOR_BIN" "$BUILD_META_PATH"
    info "removed standalone daemon service and binaries"
    if [ "$PURGE" -eq 1 ]; then
        rm -rf "$HOME/.morino-standalone" "$HOME/.config/morino-daemon"
        info "purged $HOME/.morino-standalone and $HOME/.config/morino-daemon"
    else
        info "kept daemon data, logs, and daemon.env"
    fi
}

parse_args() {
    while [ $# -gt 0 ]; do
        case "$1" in
            --channel)
                [ $# -ge 2 ] || die "--channel requires a value"
                CHANNEL=$2
                [ -n "$CHANNEL" ] || die "--channel requires a non-empty value"
                shift 2
                ;;
            --channel=*)
                CHANNEL=${1#--channel=}
                [ -n "$CHANNEL" ] || die "--channel requires a non-empty value"
                shift
                ;;
            --version)
                [ $# -ge 2 ] || die "--version requires a value"
                VERSION_INPUT=$2
                [ -n "$VERSION_INPUT" ] || die "--version requires a non-empty value"
                shift 2
                ;;
            --version=*)
                VERSION_INPUT=${1#--version=}
                [ -n "$VERSION_INPUT" ] || die "--version requires a non-empty value"
                shift
                ;;
            --target)
                [ $# -ge 2 ] || die "--target requires a value"
                TARGET=$2
                [ -n "$TARGET" ] || die "--target requires a non-empty value"
                shift 2
                ;;
            --target=*)
                TARGET=${1#--target=}
                [ -n "$TARGET" ] || die "--target requires a non-empty value"
                shift
                ;;
            --checksum)
                [ $# -ge 2 ] || die "--checksum requires a value"
                CHECKSUM=$2
                [ -n "$CHECKSUM" ] || die "--checksum requires a non-empty value"
                shift 2
                ;;
            --checksum=*)
                CHECKSUM=${1#--checksum=}
                [ -n "$CHECKSUM" ] || die "--checksum requires a non-empty value"
                shift
                ;;
            --listen-remote)
                [ $# -ge 2 ] || die "--listen-remote requires a value"
                REMOTE_LISTEN=$2
                [ -n "$REMOTE_LISTEN" ] || die "--listen-remote requires a non-empty value"
                shift 2
                ;;
            --listen-remote=*)
                REMOTE_LISTEN=${1#--listen-remote=}
                [ -n "$REMOTE_LISTEN" ] || die "--listen-remote requires a non-empty value"
                shift
                ;;
            --no-service)
                NO_SERVICE=1
                shift
                ;;
            --allow-insecure-remote)
                ALLOW_INSECURE_REMOTE=1
                shift
                ;;
            --dry-run)
                DRY_RUN=1
                shift
                ;;
            --uninstall)
                ACTION=uninstall
                shift
                ;;
            --purge)
                PURGE=1
                ACTION=uninstall
                shift
                ;;
            --yes|-y)
                YES=1
                shift
                ;;
            -h|--help)
                usage
                exit 0
                ;;
            --)
                shift
                [ $# -eq 0 ] || die "unexpected argument: $1"
                ;;
            *)
                die "unknown option or argument: $1 (try --help)"
                ;;
        esac
    done

    case "$CHANNEL" in
        stable|nightly)
            ;;
        *)
            die "--channel must be stable or nightly"
            ;;
    esac
    case "$TARGET" in
        auto|linux-amd64|linux-arm64|macos-arm64)
            ;;
        *)
            die "--target must be auto, linux-amd64, linux-arm64, or macos-arm64"
            ;;
    esac
    if [ -n "$CHECKSUM" ]; then
        CHECKSUM=$(printf '%s' "$CHECKSUM" | tr 'A-F' 'a-f')
        validate_sha256 "$CHECKSUM"
    fi
    case "$HEALTH_ATTEMPTS" in
        ''|*[!0-9]*)
            die "MORINO_INSTALL_HEALTH_ATTEMPTS must be a positive integer"
            ;;
    esac
    [ "$HEALTH_ATTEMPTS" -ge 1 ] || die "MORINO_INSTALL_HEALTH_ATTEMPTS must be positive"
    if ! printf '%s' "$HEALTH_DELAY" | grep -Eq '^[0-9]+(\.[0-9]+)?$'; then
        die "MORINO_INSTALL_HEALTH_DELAY must be a non-negative number"
    fi
}

main() {
    trap cleanup EXIT
    trap on_signal HUP INT TERM
    parse_args "$@"
    if [ "$(id -u)" -eq 0 ]; then
        die "do not run as root or with sudo; install as the target user"
    fi
    [ -n "${HOME:-}" ] || die "HOME must be set"
    case "$HOME" in
        /*)
            ;;
        *)
            die "HOME must be an absolute path"
            ;;
    esac
    if [ -n "$VERSION_INPUT" ]; then
        normalize_version "$VERSION_INPUT"
    fi
    if [ -n "$REMOTE_LISTEN" ]; then
        validate_remote_listen
        [ "$NO_SERVICE" -eq 0 ] ||
            die "--listen-remote cannot be combined with --no-service"
    fi

    detect_platform
    set_layout

    if [ "$ACTION" = uninstall ]; then
        uninstall_daemon
        return 0
    fi
    install_daemon
}

main "$@"
