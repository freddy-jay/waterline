#!/usr/bin/env bash
# Plans, writes and runs the scenarios of this app: they pass on it, and fail on a build with a squeezed warning.
# Usage: [CHROMIUM=/path/to/chrome] check.sh [waterline binary]
set -euo pipefail
waterline="$(realpath "${1:-$(dirname "$0")/../../target/debug/waterline}")"
cd "$(dirname "$0")"
rm -rf e2e
"$waterline" --repo . --scenarios src/components/CartLine.tsx:CartLine --playwright e2e
npm run -s typecheck
npm run -s build
npm run -s build:watch
# As Expo ends a development export: the map at a dev server that does not run, and a comment after it.
node -e "const fs = require('fs'), f = 'dist/orders.js'
fs.writeFileSync(f, fs.readFileSync(f, 'utf8').replace(/sourceMappingURL=.*/, 'sourceMappingURL=http://localhost:9/orders.map?dev=true') + '//# debugId=1\\n')"
npx playwright test
"$waterline" watch --repo . --json -- npx playwright test watch | node watch/check.mjs
# The same from another directory: the files a source map names are looked for in the repository.
(cd / && "$waterline" watch --repo "$OLDPWD" --json -- node "$OLDPWD/node_modules/@playwright/test/cli.js" test --config "$OLDPWD/playwright.config.ts" watch) | node watch/check.mjs
# From another checkout, with a file of the same name: the named repository comes first.
other="$(mktemp -d)"
trap 'rm -rf "$other"' EXIT
mkdir "$other/watch" && cp watch/orders.tsx "$other/watch/"
(cd "$other" && "$waterline" watch --repo "$OLDPWD" --json -- node "$OLDPWD/node_modules/@playwright/test/cli.js" test --config "$OLDPWD/playwright.config.ts" watch) | node watch/check.mjs

"$waterline" compiler --repo . --config compiler/waterline.toml --json | node compiler/check.mjs
"$waterline" compiler --repo . --config compiler/waterline.toml --screen compiler/screens/Orders --json | node compiler/check.mjs one-screen
bash compiler/review.sh "$waterline"

WRONG=true npm run -s build
if out="$(npx playwright test e2e 2>&1)"; then
  echo "the squeezed warning was not caught" >&2
  exit 1
fi
grep -F 'wraps to' <<<"$out" | sort -u
grep -Eq '^ +1 failed' <<<"$out" && grep -Eq '^ +2 passed' <<<"$out" || { echo "$out"; echo "expected one failure, at 640 px" >&2; exit 1; }
echo "caught the squeezed warning at 640 px, and only there"
