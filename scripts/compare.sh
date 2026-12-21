#!/bin/sh
# Real-app check before a release: runs the same commands with two waterline binaries on a real repository and shows
# where their JSON differs. Every difference should be one a merged change meant to make.
#
#   scripts/compare.sh OLD_BIN NEW_BIN REPO [--config FILE] [TARGET ...]
#
# TARGET is a FILE or FILE:SYMBOL to trace (pick a shared component, a store and a screen file). It runs from REPO.
set -eu
[ $# -ge 3 ] || { sed -n 4,6p "$0" >&2; exit 2; }
old=$1 new=$2 repo=$3
shift 3
config=""
if [ "${1:-}" = --config ]; then config="--config $2"; shift 2; fi
out=$(mktemp -d)
run() { # NAME ARGS...: one command with both binaries
    name=$1; shift
    for v in old new; do
        eval bin=\$$v
        start=$(date +%s)
        (cd "$repo" && "$bin" $config --json "$@" > "$out/$name.$v.json" 2>&1) || true
        echo "$(( $(date +%s) - start ))" > "$out/$name.$v.secs"
    done
    # Leave out what always differs: the version, the build and timings.
    for v in old new; do
        python3 -c 'import json, sys
def strip(x):
    if isinstance(x, dict):
        return {k: strip(v) for k, v in x.items() if k not in ("waterline", "build", "ms")}
    return [strip(v) for v in x] if isinstance(x, list) else x
try:
    print(json.dumps(strip(json.load(open(sys.argv[1]))), indent=1, sort_keys=True))
except ValueError:
    print(open(sys.argv[1]).read())' "$out/$name.$v.json" > "$out/$name.$v.txt"
    done
    if cmp -s "$out/$name.old.txt" "$out/$name.new.txt"; then
        echo "same     $name ($(cat "$out/$name.old.secs") s -> $(cat "$out/$name.new.secs") s)"
    else
        echo "CHANGED  $name ($(cat "$out/$name.old.secs") s -> $(cat "$out/$name.new.secs") s): diff $out/$name.old.txt $out/$name.new.txt"
    fi
}
run doctor --doctor
run top --top
run architecture --architecture
i=0
for t in "$@"; do
    i=$((i + 1))
    run "target$i" "$t"
done
echo "Outputs: $out"
