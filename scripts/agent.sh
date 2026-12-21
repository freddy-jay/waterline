#!/bin/sh
# Runs waterline for coding agents. Copy it into a repository as `.claude/waterline.sh`.
#
# In a Claude Code cloud session (CLAUDE_CODE_REMOTE=true) it first installs the pinned release into
# ~/.local/bin, checked against its SHA-256. Elsewhere it uses the waterline on PATH. Hooks (`waterline.sh hook ...`)
# run only in cloud sessions, since on a computer `waterline hook install` already sets them up. When waterline is
# missing and cannot be installed, a hook exits 0 and prints nothing, so it never gets in the agent's way.
set -u
VERSION=0.1.0

target() {
    case "$(uname -s)-$(uname -m)" in
        Linux-x86_64) echo x86_64-unknown-linux-musl ;;
        Linux-aarch64 | Linux-arm64) echo aarch64-unknown-linux-musl ;;
        Darwin-arm64) echo aarch64-apple-darwin ;;
    esac
}

sum() {
    case "$1" in
        x86_64-unknown-linux-musl) echo SHA_X86_64_LINUX ;;
        aarch64-unknown-linux-musl) echo SHA_AARCH64_LINUX ;;
        aarch64-apple-darwin) echo SHA_AARCH64_MACOS ;;
    esac
}

install() {
    t=$(target)
    want=$(sum "$t")
    [ -n "$t" ] && [ -n "$want" ] || return 1
    name="waterline-v$VERSION-$t"
    tmp=$(mktemp -d) || return 1
    curl -fsSL --retry 3 -o "$tmp/$name.tar.gz" \
        "https://github.com/freddy-jay/waterline/releases/download/v$VERSION/$name.tar.gz" || return 1
    got=$( (sha256sum "$tmp/$name.tar.gz" 2>/dev/null || shasum -a 256 "$tmp/$name.tar.gz") | cut -d' ' -f1)
    if [ "$got" != "$want" ]; then
        echo "waterline: checksum mismatch for $name.tar.gz" >&2
        rm -rf "$tmp"
        return 1
    fi
    tar -xzf "$tmp/$name.tar.gz" -C "$tmp" && mkdir -p "$HOME/.local/bin" &&
        mv "$tmp/$name/waterline" "$HOME/.local/bin/waterline"
    rm -rf "$tmp"
}

remote=false
[ "${CLAUDE_CODE_REMOTE:-}" = true ] && remote=true
if [ "${1:-}" = hook ] && [ "$remote" = false ]; then
    exit 0
fi

bin="$HOME/.local/bin/waterline"
if [ "$remote" = true ]; then
    [ -x "$bin" ] && "$bin" --version 2>/dev/null | grep -q " $VERSION\$" || install >/dev/null || true
else
    bin=$(command -v waterline 2>/dev/null) || bin=""
fi

if [ -z "$bin" ] || [ ! -x "$bin" ]; then
    [ "${1:-}" = hook ] && exit 0
    echo "waterline: not installed (https://github.com/freddy-jay/waterline)" >&2
    exit 1
fi
exec "$bin" "$@"
