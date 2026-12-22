#!/bin/sh
# Runs waterline for coding agents. Copy it into a repository as `.claude/waterline.sh`.
#
# In a Claude Code cloud session (CLAUDE_CODE_REMOTE=true) it first installs the pinned release into
# ~/.local/bin, checked against its SHA-256. Elsewhere it uses the waterline on PATH. Hooks (`waterline.sh hook ...`)
# run only in cloud sessions, since on a computer `waterline hook install` already sets them up. When waterline is
# missing and cannot be installed, a hook exits 0 and prints nothing, so it never gets in the agent's way.
set -u
VERSION=0.1.12

target() {
    case "$(uname -s)-$(uname -m)" in
        Linux-x86_64) echo x86_64-unknown-linux-musl ;;
        Linux-aarch64 | Linux-arm64) echo aarch64-unknown-linux-musl ;;
        Darwin-arm64) echo aarch64-apple-darwin ;;
    esac
}

sum() {
    case "$1" in
        x86_64-unknown-linux-musl) echo 3e3f04b662706b0875f647b4414e6482b39957a3f65188b190f377f6f3bdcb9a ;;
        aarch64-unknown-linux-musl) echo 4c33b18750a2303455adf05de7e0316e4c7f859eb2c9fbc26ecde264479b53b2 ;;
        aarch64-apple-darwin) echo a33ac87c15627699d46447a545762ed214d26d4aa2f7597e8b99659f4f174996 ;;
    esac
}

install() {
    t=$(target)
    want=$(sum "$t")
    [ -n "$t" ] && [ -n "$want" ] || return 1
    name="waterline-v$VERSION-$t"
    dir="$HOME/.local/bin"
    mkdir -p "$dir" || return 1
    # After a failed install, hooks wait ten minutes before the next try, so a session that cannot reach GitHub does
    # not pay for the download on every hook; a command run by hand always tries. The mark is set before the download
    # and removed on success, so a hook killed at its timeout counts as a failure too.
    mark="$dir/.waterline-install-tried"
    [ "$1" = hook ] && [ -n "$(find "$mark" -mmin -10 2>/dev/null)" ] && return 1
    touch "$mark" || return 1
    # A download killed outright (SIGKILL skips the trap) leaves its directory: clear old ones.
    find "$dir" -maxdepth 1 -name '.waterline.??????' -mmin +10 -exec rm -rf {} + 2>/dev/null
    # Work next to the final path, so the last step is one rename: a hook running at the same time never sees half
    # a binary.
    tmp=$(mktemp -d "$dir/.waterline.XXXXXX") || return 1
    trap 'rm -rf "$tmp"; exit 1' HUP INT TERM
    ok=false
    # One retry of at most 12 s each (25 s in all with the pause), inside the edit hook's 30 s timeout.
    if curl -fsSL --retry 1 --connect-timeout 5 --max-time 12 -o "$tmp/$name.tar.gz" \
        "https://github.com/freddy-jay/waterline/releases/download/v$VERSION/$name.tar.gz"; then
        got=$( (sha256sum "$tmp/$name.tar.gz" 2>/dev/null || shasum -a 256 "$tmp/$name.tar.gz") | cut -d' ' -f1)
        if [ "$got" = "$want" ]; then
            tar -xzf "$tmp/$name.tar.gz" -C "$tmp" && mv -f "$tmp/$name/waterline" "$dir/waterline" && ok=true
        else
            echo "waterline: checksum mismatch for $name.tar.gz" >&2
        fi
    fi
    rm -rf "$tmp"
    trap - HUP INT TERM
    [ "$ok" = true ] && rm -f "$mark"
    [ "$ok" = true ]
}

remote=false
[ "${CLAUDE_CODE_REMOTE:-}" = true ] && remote=true
if [ "${1:-}" = hook ] && [ "$remote" = false ]; then
    exit 0
fi

bin="$HOME/.local/bin/waterline"
if [ "$remote" = true ]; then
    [ -x "$bin" ] && "$bin" --version 2>/dev/null | grep -q " $VERSION\$" || install "${1:-}" >/dev/null || true
else
    bin=$(command -v waterline 2>/dev/null) || bin=""
fi

if [ -z "$bin" ] || [ ! -x "$bin" ]; then
    # At session start, say once that waterline is missing, so the agent does not wait for checks that never come.
    if [ "${1:-}" = hook ] && [ "${2:-}" = start ]; then
        printf '%s\n' '{"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":"waterline is unavailable this session (it could not be installed): its hooks stay silent and `sh .claude/waterline.sh` will fail."}}'
    fi
    [ "${1:-}" = hook ] && exit 0
    echo "waterline: not installed (https://github.com/freddy-jay/waterline)" >&2
    exit 1
fi
exec "$bin" "$@"
