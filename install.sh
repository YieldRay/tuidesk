#!/bin/sh
# Install tuidesk from GitHub Releases into ~/.local/bin (or $TUIDESK_INSTALL_DIR).
#
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/YieldRay/tuidesk/main/install.sh | sh
#   curl -fsSL https://raw.githubusercontent.com/YieldRay/tuidesk/main/install.sh | sh -s -- --snapshot
#   curl -fsSL https://raw.githubusercontent.com/YieldRay/tuidesk/main/install.sh | sh -s -- v0.1.0
#
# Options:
#   --snapshot           Install the latest rolling snapshot release (v0.0.0)
#   -h, --help           Show this help message
#
# Environment variables:
#   TUIDESK_INSTALL_DIR  Destination directory for the binary (default: $HOME/.local/bin)
#   TUIDESK_VERSION      Release tag to install (e.g. v0.1.0, v0.0.0; default: latest release)
#   TUIDESK_LIBC         Linux libc override: musl or gnu (default: musl)
#   GITHUB_REPO          Override owner/repo (default: YieldRay/tuidesk)
#   GITHUB_TOKEN         Optional GitHub token to avoid API rate limits

set -eu

REPO="${GITHUB_REPO:-YieldRay/tuidesk}"
BIN_NAME="tuidesk"
SNAPSHOT_TAG="v0.0.0"
INSTALL_DIR="${TUIDESK_INSTALL_DIR:-$HOME/.local/bin}"
REQUESTED_VERSION="${TUIDESK_VERSION:-}"

say() {
    printf '%s\n' "$*"
}

err() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

need_cmd() {
    if ! command -v "$1" >/dev/null 2>&1; then
        err "required command '$1' was not found in PATH"
    fi
}

usage() {
    cat <<EOF
Install ${BIN_NAME} from GitHub Releases into ~/.local/bin (or \$TUIDESK_INSTALL_DIR).

Usage:
  install.sh [OPTIONS] [VERSION]

Options:
  --snapshot      Install the latest rolling snapshot release (${SNAPSHOT_TAG})
  -h, --help      Show this help message

Arguments:
  VERSION         Release tag to install (e.g. v0.1.0; default: latest release)

Environment variables:
  TUIDESK_INSTALL_DIR  Destination directory (default: \$HOME/.local/bin)
  TUIDESK_VERSION      Release tag to install (overridden by arguments)
  TUIDESK_LIBC         Linux libc override: musl or gnu (default: musl)
  GITHUB_REPO          Override owner/repo (default: YieldRay/tuidesk)
  GITHUB_TOKEN         Optional GitHub token to avoid API rate limits
EOF
}

parse_args() {
    snapshot=0
    positional=""

    while [ "$#" -gt 0 ]; do
        case "$1" in
            --snapshot)
                snapshot=1
                ;;
            -h|--help)
                usage
                exit 0
                ;;
            --)
                shift
                if [ "$#" -gt 1 ]; then
                    err "unexpected extra arguments"
                fi
                if [ "$#" -eq 1 ]; then
                    if [ -n "$positional" ]; then
                        err "unexpected extra argument: $1"
                    fi
                    positional="$1"
                fi
                break
                ;;
            -*)
                err "unknown option: $1 (run with --help for usage)"
                ;;
            *)
                if [ -n "$positional" ]; then
                    err "unexpected extra argument: $1"
                fi
                positional="$1"
                ;;
        esac
        shift
    done

    if [ "$snapshot" -eq 1 ] && [ -n "$positional" ]; then
        err "cannot combine --snapshot with an explicit version ($positional)"
    fi

    if [ "$snapshot" -eq 1 ]; then
        REQUESTED_VERSION="$SNAPSHOT_TAG"
    elif [ -n "$positional" ]; then
        REQUESTED_VERSION="$positional"
    fi
}

# Downloads a URL to stdout or a destination file (`fetch URL [DEST]`).
# Only attaches GITHUB_TOKEN to GitHub API endpoints so release-asset redirects
# to external storage hosts never leak credentials or fail with 400/401.
fetch() {
    url="$1"
    dest="${2:-}"
    use_token=0
    case "$url" in
        https://api.github.com/*)
            if [ -n "${GITHUB_TOKEN:-}" ]; then
                use_token=1
            fi
            ;;
    esac
    if command -v curl >/dev/null 2>&1; then
        if [ -n "$dest" ]; then
            if [ "$use_token" -eq 1 ]; then
                curl -fsSL -H "Authorization: Bearer $GITHUB_TOKEN" -o "$dest" "$url"
            else
                curl -fsSL -o "$dest" "$url"
            fi
        else
            if [ "$use_token" -eq 1 ]; then
                curl -fsSL -H "Authorization: Bearer $GITHUB_TOKEN" "$url"
            else
                curl -fsSL "$url"
            fi
        fi
    elif command -v wget >/dev/null 2>&1; then
        if [ -n "$dest" ]; then
            if [ "$use_token" -eq 1 ]; then
                wget -q --header="Authorization: Bearer $GITHUB_TOKEN" -O "$dest" "$url"
            else
                wget -q -O "$dest" "$url"
            fi
        else
            if [ "$use_token" -eq 1 ]; then
                wget -q --header="Authorization: Bearer $GITHUB_TOKEN" -O - "$url"
            else
                wget -q -O - "$url"
            fi
        fi
    else
        err "either 'curl' or 'wget' is required to download $BIN_NAME"
    fi
}

detect_target() {
    os="$(uname -s)"
    arch="$(uname -m)"

    case "$os" in
        Darwin)
            # Detect Apple Silicon even when invoked under Rosetta 2.
            if [ "$arch" = "x86_64" ] && [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || printf 0)" = "1" ]; then
                arch="arm64"
            fi
            case "$arch" in
                arm64|aarch64) printf '%s' "aarch64-apple-darwin" ;;
                x86_64|amd64)  printf '%s' "x86_64-apple-darwin" ;;
                *) err "unsupported macOS architecture: $arch" ;;
            esac
            ;;
        Linux)
            libc="${TUIDESK_LIBC:-musl}"
            case "$libc" in
                musl|gnu) ;;
                *) err "unsupported TUIDESK_LIBC '$libc' (expected 'musl' or 'gnu')" ;;
            esac
            case "$arch" in
                x86_64|amd64)        printf '%s' "x86_64-unknown-linux-${libc}" ;;
                aarch64|arm64)       printf '%s' "aarch64-unknown-linux-${libc}" ;;
                i386|i686)           printf '%s' "i686-unknown-linux-${libc}" ;;
                armv7l|armv7*|armhf) printf '%s' "arm-unknown-linux-${libc}eabihf" ;;
                *) err "unsupported Linux architecture: $arch" ;;
            esac
            ;;
        MINGW*|MSYS*|CYGWIN*)
            case "$arch" in
                x86_64|amd64)  printf '%s' "x86_64-pc-windows-msvc" ;;
                aarch64|arm64) printf '%s' "aarch64-pc-windows-msvc" ;;
                i386|i686)     printf '%s' "i686-pc-windows-msvc" ;;
                *) err "unsupported Windows architecture: $arch" ;;
            esac
            ;;
        *)
            err "unsupported operating system: $os"
            ;;
    esac
}

resolve_tag() {
    if [ -n "$REQUESTED_VERSION" ]; then
        case "$REQUESTED_VERSION" in
            *[!A-Za-z0-9._+-]*|*..*|/*)
                err "invalid release version tag: '$REQUESTED_VERSION'"
                ;;
            v*) printf '%s' "$REQUESTED_VERSION" ;;
            *)  printf 'v%s' "$REQUESTED_VERSION" ;;
        esac
        return
    fi

    # Resolve the latest stable release via GitHub's redirect first (avoids API rate limits).
    if command -v curl >/dev/null 2>&1; then
        latest_url="$(curl -fsSL -o /dev/null -w '%{url_effective}' "https://github.com/${REPO}/releases/latest" 2>/dev/null || true)"
        case "$latest_url" in
            */releases/tag/*)
                printf '%s' "${latest_url##*/releases/tag/}"
                return
                ;;
        esac
    fi

    # Fall back to the GitHub API (latest release, or most recent release including prereleases).
    # Split on commas so greedy `.*` in POSIX sed matches the first `"tag_name"` even on minified JSON.
    api_json="$(fetch "https://api.github.com/repos/${REPO}/releases/latest" 2>/dev/null || fetch "https://api.github.com/repos/${REPO}/releases?per_page=1" 2>/dev/null || true)"
    tag="$(printf '%s\n' "$api_json" | tr ',' '\n' | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)"
    if [ -z "$tag" ]; then
        err "could not determine latest release tag from https://github.com/${REPO}/releases (pass a tag explicitly, e.g. 'sh -s -- v0.1.0')"
    fi
    printf '%s' "$tag"
}

verify_checksum() {
    archive_file="$1"
    archive_name="$2"
    sums_file="$3"

    expected="$(awk -v name="$archive_name" '$2 == name || $2 == "*" name { print tolower($1); exit }' "$sums_file")"
    case "$expected" in
        [0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]) ;;
        *) err "no valid SHA256 checksum entry found for $archive_name in SHA256SUMS.txt" ;;
    esac

    if command -v sha256sum >/dev/null 2>&1; then
        actual="$(sha256sum "$archive_file" | awk '{ print tolower($1) }')"
    elif command -v shasum >/dev/null 2>&1; then
        actual="$(shasum -a 256 "$archive_file" | awk '{ print tolower($1) }')"
    elif command -v openssl >/dev/null 2>&1; then
        actual="$(openssl dgst -sha256 "$archive_file" | awk '{ print tolower($NF) }')"
    else
        err "no SHA256 tool found (need sha256sum, shasum, or openssl) to verify $archive_name"
    fi

    if [ "$actual" != "$expected" ]; then
        err "checksum mismatch for $archive_name (expected $expected, got $actual)"
    fi
}

main() {
    parse_args "$@"
    target="$(detect_target)"
    tag="$(resolve_tag)"

    case "$target" in
        *-pc-windows-*)
            ext="zip"
            exe="${BIN_NAME}.exe"
            need_cmd unzip
            ;;
        *)
            ext="tar.gz"
            exe="${BIN_NAME}"
            need_cmd tar
            ;;
    esac

    basename="${BIN_NAME}-${tag}-${target}"
    archive="${basename}.${ext}"
    base_url="https://github.com/${REPO}/releases/download/${tag}"
    archive_url="${base_url}/${archive}"
    sums_url="${base_url}/SHA256SUMS.txt"

    tmp_base="${TMPDIR:-/tmp}"
    tmp_dir="$(mktemp -d "${tmp_base%/}/${BIN_NAME}-install.XXXXXX")"
    trap 'rm -rf "$tmp_dir"' EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM

    say "Installing ${BIN_NAME} ${tag} (${target})..."
    archive_path="${tmp_dir}/${archive}"
    fetch "$archive_url" "$archive_path" || err "failed to download ${archive_url}"

    sums_path="${tmp_dir}/SHA256SUMS.txt"
    fetch "$sums_url" "$sums_path" || err "failed to download ${sums_url} for checksum verification"
    verify_checksum "$archive_path" "$archive" "$sums_path"

    if [ "$ext" = "zip" ]; then
        unzip -q "$archive_path" -d "$tmp_dir"
    else
        tar -xzf "$archive_path" -C "$tmp_dir"
    fi

    extracted_bin="${tmp_dir}/${basename}/${exe}"
    if [ ! -f "$extracted_bin" ]; then
        err "archive did not contain expected binary '${basename}/${exe}'"
    fi

    mkdir -p "$INSTALL_DIR"
    dest_path="${INSTALL_DIR}/${exe}"
    staged_path="${INSTALL_DIR}/.${exe}.tmp.$$"
    if command -v install >/dev/null 2>&1; then
        install -m 755 "$extracted_bin" "$staged_path"
    else
        cp "$extracted_bin" "$staged_path"
        chmod 755 "$staged_path"
    fi
    # Atomic rename avoids ETXTBSY when upgrading while a tuidesk daemon is running.
    mv -f "$staged_path" "$dest_path"

    say "Installed ${BIN_NAME} to ${dest_path}"

    case ":${PATH}:" in
        *":${INSTALL_DIR}:"*)
            say "Run '${BIN_NAME}' to start."
            ;;
        *)
            say ""
            say "Note: ${INSTALL_DIR} is not in your PATH."
            say "Add it to your shell profile, for example:"
            say "  export PATH=\"${INSTALL_DIR}:\$PATH\""
            ;;
    esac
}

main "$@"
