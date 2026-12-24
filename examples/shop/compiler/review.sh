#!/usr/bin/env bash
# A change that makes React Compiler skip a component is named in `--review`, and one that does not is not.
# Usage: review.sh WATERLINE, from examples/shop
set -euo pipefail
dir="$(mktemp -d)"
trap 'rm -rf "$dir"' EXIT
mkdir "$dir/compiler"
cp -r compiler/screens compiler/parts.tsx "$dir/compiler"
{ cat compiler/waterline.toml; printf '[compiler]\nreview = true\n'; } > "$dir/waterline.toml"
cp package.json "$dir"
ln -s "$PWD/node_modules" "$dir/node_modules"
cd "$dir"
echo node_modules > .gitignore
git init -q -b main
git add -A
git -c user.name=a -c user.email=a@example.com commit -qm start
says() { "$1" --review --diff HEAD --json | node -e '
  const { compiler } = JSON.parse(require("fs").readFileSync(0, "utf8"));
  console.log((compiler?.skipped ?? []).map((s) => `${s.name} ${s.screens} ${s.new}`).join(", ") + (compiler?.error ?? ""));'; }
expect() { [ "$1" = "$2" ] || { echo "expected '$2', got '$1'" >&2; exit 1; }; }

# `Draws` was skipped before: a change to it is no news.
sed -i.old 's/{label}: /{label} /' compiler/parts.tsx && rm compiler/parts.tsx.old
expect "$(says "$1")" ""
# A comment is enough to be skipped.
sed -i.old 's|return <i>{name}</i>;|// eslint-disable-next-line react-hooks/rules-of-hooks\n  return <i>{name}</i>;|' compiler/parts.tsx && rm compiler/parts.tsx.old
expect "$(says "$1")" "Fine 1 false"
# A moved file is compared with where it was, and a new component counts as new.
git mv compiler/parts.tsx compiler/pieces.tsx
sed -i.old 's|../parts|../pieces|' compiler/screens/*.tsx && rm compiler/screens/*.old
printf "export function Added() {\n  const r = useRef(0);\n  return <p>{r.current}</p>;\n}\n" >> compiler/pieces.tsx
expect "$(says "$1")" "Fine 1 false, Added 0 true"
"$1" --review --diff HEAD | grep -A3 'React Compiler: 1 function is no longer compiled, 1 new function is not compiled'
