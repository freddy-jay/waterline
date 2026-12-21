# waterline

Which screens does this change reach, and how?

waterline reads a React or React Native app and lists every screen a change reaches, each with the import chain that
connects the screen to the change. Use it before you open a pull request, to know which screens to check, or in CI,
to flag a change that reaches too much.

```
$ waterline src/components/ui/Button.tsx
Changed: src/components/ui/Button.tsx
graph: 23 files, 33 declarations, 6 screens (expo-router), built in 5 ms at 1a2b3c4

Screens that draw this change: 2
  root
    /about
        src/app/about.tsx  >  src/screens/About.tsx:About  >  src/components/ui/Button.tsx:Button
  home
    /
        src/app/(tabs)/(home)/index.tsx:Home  >  src/components/ui/Card.tsx:Card  >  src/components/ui/Button.tsx:Button

Layouts that draw it around other screens: 1
    src/app/(tabs)/_layout.tsx  wraps 3 screens
        src/app/(tabs)/_layout.tsx:Tabs  >  src/components/TabBar.tsx:TabBar  >  src/components/ui/Button.tsx:Button
```

It is one static binary. It parses with [oxc](https://oxc.rs) and needs no Node, no TypeScript and no build of your
app. On a 3,000-file React Native monorepo app it builds the whole graph in about 200 ms.

## What it finds

waterline builds a graph of top-level declarations (functions, components, constants, types), not of files. Changing
one export of a file reaches only the screens that use that export. It follows barrel files (`export * from`),
default and renamed exports, path aliases from `tsconfig.json`, workspace packages, and platform files
(`Button.web.tsx`, `Button.ios.tsx`).

Each screen it reports is in one tier:

| Tier | Meaning |
| --- | --- |
| Draws it | The screen renders or calls the change through a chain of imports. Check it. Each hit has a *timing* (JSON `timing`): `render` (it runs while the screen draws), `later` (every chain passes through an event handler or an effect, marked *on an event or effect*: the screen runs the change on a tap, a timer or an effect, not while it draws) or `unknown` (marked *maybe on an event*: every drawn chain passes through a local function that leaves its place, such as a callback a hook returns or a plain prop, and waterline cannot prove when it runs). |
| Layouts | A layout draws the change around the screens it wraps. A layout that only *runs* it (through shared state or a side-effect import) is listed apart. |
| Data only | The screen reaches the change only through a hub (shared state, such as a store) or a side-effect import. Behaviour can change; nothing new is drawn. |
| Types only | The screen uses only the change's types. Run the typecheck. |
| Opened from | When the change is a screen: the screens that link to it, from string literals such as `router.push('/post/[id]')`. |

In the text `Changed:` line, a file shows at most 3 declaration names then `+N`, and at most 12 files show, then `+N files`.

A chain shows the declarations on each hop. It is the proof for the hit: a screen marked as drawing the change
(not *on an event or effect*) shows a chain with no handler or effect on it. A barrel is a hop of its own: a chain
passes through `ui/index.ts:Button` before `ui/Button.tsx:Button`, and a barrel can be queried (`waterline ui/index.ts`,
`waterline ui/index.ts:Button`) or changed in a diff (a re-export line selects that name).

The platform mark (`web only`) is not read from the chain shown. It is the union, over every path from the screen to the
change, of the platforms that path runs on, so a screen reached by two platform files is not marked.

### Limits

- Links built at runtime from parts (a variable path) are not found.
- Dynamic `import()` with a non-literal path is not followed. With a literal path, waterline follows the names the code
  takes (`.then(({ f }) => ...)`, `.then((m) => m.f())`, `const { f } = await import(...)`, `lazy(() => import(...))`);
  when it cannot tell, it counts the whole module.
- *On an event or effect* is marked only on clear signs: a function (or a local function called only from such places)
  passed to an `on*` JSX prop or object key (also under `a ? b : c`, `&&`, `||` and `??`), to `useEffect`,
  `useLayoutEffect`, `useFocusEffect`, a timer or `addEventListener`, that holds no JSX. A local function that leaves
  its place is `unknown`: a value in the `return` of a hook (a function named `use...`: `return { save }`, called
  `d.save()`), or the value of a plain prop on a component (`startRoutine={startRoutine}`), with every other use
  deferred or inside another such function. A prop passed to a component waterline can find (one hop, imports and
  re-exports followed) takes the child's use: `later` when the child uses the prop only in handlers, `render` when it
  calls it while drawing, `unknown` otherwise (the child passes it on, or wraps itself in anything but `memo` or
  `forwardRef`). A dynamic `import()` inside a handler is still counted as drawing.
- Platform labels (`[web only]`, JSON `platform`) sit on the imports. An import written without a suffix that resolves
  to a platform file (`./x` to `x.web.tsx`) runs it on that platform; one that resolves to a plain file with twins runs
  it on the platforms its twins leave (`index.tsx` next to `index.web.tsx` is `native`; next to `index.ios.tsx` it is
  `not ios`, meaning android and web; next to ios and android twins it is `web`; when the twins cover every platform,
  as `x.native.tsx` and `x.web.ts` do, the plain file only gives types). An import that names the platform
  file (`./x.web`, or `export { default } from './x.web'` in `x.android.tsx`) is no limit: it runs wherever the
  importing file runs. Clear checks in the code also limit an import: `if`, `? :` and `&&` on `Platform.OS === 'web'`
  (or a constant set to it), and `Platform.select` keys. A screen's label is every platform that has a path of
  such imports to the change; no label means all three. A route file with a platform suffix is limited to it. An early `return` on a platform test, and
  checks on screen width, are not read.
- Without `hubs`, a store that every screen imports makes every screen "draw" any change to it. Set `hubs`, or run
  `waterline --doctor` for suggestions.

## Run it

Build from a clone with stable Rust:

```bash
cargo install --path .
```

Then set it up in your repo with one command, as a person or as an agent:

```bash
waterline init
```

`waterline init` never asks and is safe to run again. When there is no `waterline.toml`, it writes one: the detected
settings as a comment, and as `hubs` the state directories it finds (named `store`, `stores`, `state` or `atoms`), with
the other candidates listed in a comment. It keeps a `waterline.toml` that exists. Then it checks the setup and adds the
agent hook and lists what it added (`--no-hook` leaves it out). When no screen is found it stops with an error and adds
no hook: with no screens every answer would be empty. With `--config FILE` it uses that file and passes it on to the
hook. With `--json` it prints what it did.

Any command other than `--doctor` fails the same way when no screen is found, so an empty answer always means
"nothing reached", never "nothing configured". `waterline hook uninstall` removes the settings file when nothing else is
left in it.

Run it from anywhere inside your repo. It finds the git root and detects the app.

| Command | What it does |
| --- | --- |
| `waterline <file>[:symbol] ...` | The screens that files, or single top-level declarations, reach. |
| `waterline --diff [base]` | The declarations changed since `base` (default: the repo's default branch), uncommitted work included. New untracked files count when they are code or assets under the sources. |
| `waterline --screen <url>` | What one screen is made of, one step out: components, logic, state, context, shared UI and layouts, each with file:line (theme files and `tokens.ts` are left out; a name listed from platform twin files, such as `index.ts` and `index.web.ts`, gets a platform label, and in JSON a `platform` key); and which screens open it. Types, styles, assets and deeper files are left out; add `--all` to list every file it is built from. In JSON, `opened_from` is a list of URLs and `built_from` appears only with `--all`. |
| `waterline --top [n]` | The files the most screens draw from (default 25). Add `--by-declaration` for declarations. |
| `waterline --conflicts` | Compare change sets, one per agent: picked worktrees and planned `--set`s. Lists worktrees when nothing is picked. See below. |
| `waterline --html <file>` | Write the interactive map: one offline HTML file. |
| `waterline --architecture` | Report the graph through a feature map: dependencies between features, the ones the map does not allow, unowned files, runtime import cycles. See below. |
| `waterline --doctor` | Check the setup: the detected config, unresolved imports, files that failed to parse, hub suggestions. |
| `waterline init` | Set up the repo: write `waterline.toml` if there is none, check the setup, add the agent hook. |
| `waterline hook install` | Add the quiet agent hook for Claude Code and Codex (see below); `--global` for every worktree of the repo. `waterline hook uninstall` removes it. |

Options:

- `--json`: print JSON instead of text (see below).
- `--review`: one compact report for a reviewer or an agent. For each changed declaration (or whole changed file):
  how many screens and URLs it draws on, and one chain that shows why. Declarations of one file that reach the same screens are merged into one row (`NoticePager.tsx  13 declarations`, with their names listed; in JSON, `declarations` lists them all and `declaration` is the first, and each has an `id` of the form `file:name`, a target `waterline` takes; the id of a whole file is its path). Rows also differ by timing: a row never mixes a change that draws with one that runs later. In JSON each row has counts, `timing` (`render`, `unknown` or `later`, the most certain of its screens; `later` and `unknown` count the screens of each), `url_count`, up to 10 `urls` with `urls_more`, and one `why` chain; `--all` adds a `screens` object with the full lists.
  A declaration that draws on at least half of all screens (and at least 8) is broad: any screen shows it, so it does not
  drive the pick. The screens are chosen for the other changes first, a broad one counts as covered when a picked screen
  shows it, and only then is one more screen added. Text marks it `[broad: any screen shows it]`; JSON rows get `"broad": true`.
  Then a small set of screens that, opened, cover the changes that reach a screen, one set per platform (`ios`, `android`, `web`; platforms with the same set share a
  line, `all platforms` when all three do). A screen counts for a platform only when its label includes it. A change
  that reaches no screen but a layout is covered for a platform when one of its layouts wraps a screen in that platform's set
  and the layout's label includes the platform (`web: /workout/active  covers ConfirmSheetHost`). Changes no set covers are
  listed under "Not covered by these screens", with the layout and its labels. In `--json`, `verify` is
  `{ "ios": [...], "android": [...], "web": [...] }`, each entry `{ screen, platform, covers }`; `verify_same` is true when the three lists are equal and no pick is platform-limited (read one); and `uncovered` is
  `[{ id, file, declaration, line, layouts: [{ file, tier, wraps, platform, timing }] }]`. With `--diff` it names the base and
  the merge base. Alone (no files, no `--diff`), it reviews the branch as `--diff` does. Works with `--json`.
- `--compact`: with `--json` (for `--review`, `--diff` or files): one minified line, no chains. `{ schema, waterline, build,
  base, merge_base, commit, changed, verify, verify_same, uncovered, skipped }`: each `changed` row is `{ id, file,
  declarations: [{ id, name, line }], timing, draws, url_count, urls (up to 10), urls_more, layouts_draw, layouts_run,
  data, types, broad (only when true) }`; `verify` maps each platform to `[{ url, covers: [ids] }]`; `uncovered` is
  `[{ id, layouts: [{ file, tier, wraps, platform, timing }] }]`; `skipped` is a count. Ids are `file:name` (a whole
  file: its path): `waterline <id>` returns the chains. Every key: [docs/json.md](docs/json.md).
- `--brief`: print three lines for an agent (counts, the first screens, the layouts), or nothing when no screen is
  reached. Alone, it checks the branch as `--diff` does.
- `--all`: list every screen in the data and types tiers, not only their counts.
- `--fail-over <n>`: exit with code 2 when the change draws on more than `n` screens. A CI gate.
- `--repo <dir>`: the repo root (default: the git root of the current directory).
- `--config <file>`: the config file (default: `waterline.toml` at the repo root).

Exit codes: 0 done, 1 error, 2 over the `--fail-over` limit or a `--fail-on` conflict.

### The HTML map

`waterline --html map.html` writes one file that works offline. Search for a file or a function, or paste the output of
`git diff --name-only main...HEAD`, and the map lights up every screen it reaches. Tap a screen for what it is built
from. The page runs the same engine as the CLI, compiled to WebAssembly, so the two always agree.

## Conflicts between agents

`waterline --conflicts` compares the work of several agents before it is merged, or before it starts. Nothing is built
until you pick what to compare:

```bash
waterline --conflicts                                   # list worktrees with git activity in the last 24h (--since 7d)
waterline --conflicts --worktree prerebase/2899 --worktree ../app-b   # by branch or path; repeat
waterline --conflicts --set 'menu=src/components/ui/ActionSheet.tsx:ActionSheet' \
                   --set 'coach=src/app/(tabs)/(home,history)/program/[id].tsx:ProgramBuilder'
waterline --conflicts --all-worktrees                   # every worktree with changes: one graph each
waterline --conflicts --mine                            # this worktree against each other one active in 24h
```

The list reads only the `HEAD` and `index` files git keeps per worktree, so hundreds of worktrees cost well under a
second; recent activity is a hint, not a selection. A picked worktree is one change set: its changes against the base
(`--diff BASE`, default the repo's default branch), named by its branch (or its directory when detached; `--worktree` takes that name too), read in its
own graph. Declarations it deletes, renames or moves away count as changes too (`removed`), read from the base
version of each changed file. `--set NAME=FILE[:SYMBOL]` names one target of a planned set, read in the current
checkout; repeat it, and the same name adds a target. It splits only at the first `=`, so paths with commas work.
Sets meet on declaration ids (`file:name`), which hold no line number. When two picked worktrees share commits past the base, only what each changed after their fork point counts
between them, including the chains a builds-on follows. A worktree whose changes are all outside the graph
(design files, docs) is listed as left out, with its file count.

`--mine` reads this worktree and the others active in `--since` (24h when not given), and compares only the pairs
with this worktree.

Reading many worktrees is cheap after the first time. A worktree whose changed and untracked files cannot be in the
graph builds none. What a worktree's change reaches is kept in a cache in the git common directory
(`.git/waterline/cache`), shared by every worktree, session and agent of the repo. An entry is named by a hash of all
it depends on: the commit, the content of every changed file and every untracked code file (git status lists them),
the commit it is read against, the config file and the waterline build (its commit and its binary). Any change to those is a new entry, so an
entry is never stale; entries not written for three days are removed. Commit-to-commit answers (`merge-base`,
`rev-list`) are kept too. While one process builds an entry, others wait for it instead of building it again; a lock
left by a killed process is taken over after 30 seconds. A cache that cannot be written costs only speed. A run then costs one `git status` per worktree. Worktrees are
read eight at a time, and at most four graphs are built at once (`WATERLINE_JOBS=N` to change it), since each holds a
whole graph in memory. `WATERLINE_STATS=1` prints git processes, graph builds and cache hits on stderr.

For each pair of sets it reports, strongest first:

| Level | Rule |
| --- | --- |
| Stacked | One worktree's branch holds every commit of the other's, and the other has no uncommitted work. Land the lower one first; nothing else is compared for the pair. |
| Same declaration | Both change one declaration. They coordinate: one at a time, or one owner. |
| Builds on | Code one set changes uses (through a chain, shown with start lines) a declaration the other changes. Land the other first. A chain through a hub, only in a handler or effect, only through types, a side-effect import, or a callback whose timing is unknown is marked and sets no order. |
| Same screens | Both draw on a screen, or one draws a layout that wraps a screen the other draws (or both draw that layout: then any screen under it), and no strong chain links the changes. Check that screen after both land. |

Then a suggested order, which is advisory: a chain proves that one change uses another, not that landing it first is
safe. A set lands after the sets it is stacked on or builds on; sets that change the same declaration, or build on
each other in a cycle, coordinate, and the sets that build on them land after; sets with no finding are independent.
A set whose graph has unresolved imports or files that failed to parse is listed as uncertain.

`--brief` prints one line per pair of sets that change the same declarations, per builds-on that sets an order and per worktree it could not
read, and nothing when there are none. `--fail-on same` or `--fail-on builds-on` exits with code 2, as does a
worktree it could not read. With `--json`: `sets` (each with `name`, `source`, `branch`, `path`, `head`, `changed`
and `removed` ids, a `screens` count and `graph`: files, declarations, unresolved, parse errors, ms), `clean`,
`skipped`, `conflicts` (`stacked`; `same` with each set's line; `builds_on` with `declaration` and `chain` as
`{ id, line }`, `note` and `more`; `screen`), `order` (`advisory`, `layers`, `coordinate`, `after`, `independent`)
and `uncertain`. With nothing picked, `--json` prints `worktrees` (the total), `since_seconds` and `active`.

Limits: a branch with no worktree is not read. Screens come from the declarations a set changes, not from the ones it removes. A rename git does not detect shows as a removal plus new code.

## The agent hook

`waterline hook install` adds an advisory hook for Claude Code (`.claude/settings.local.json`) and Codex
(`.codex/hooks.json`), next to any settings already there. With `--global` it goes to the user's settings
(`~/.claude/settings.json`, `~/.codex/hooks.json`) instead, limited to this repo: it then runs in every worktree of the
repo and nowhere else. Codex runs a new hook only once you trust it (`/hooks` in Codex). The hook never blocks anything:

- At session start, it tells the agent in a few lines what waterline checks and how to dig in, and reads in the
  background what every other worktree with git activity in the last day changes (kept in `.git/waterline/others.json`,
  most recently active first, written after each worktree so the first ones are usable at once; read again after a
  minute, through the shared cache, so only a worktree that changed builds a graph).
- Before the agent edits a file, it says which of those worktrees also change that file's declarations, use one of
  them directly, or change code the file uses directly: at most three lines, from the kept summaries, each said once
  per session. A finding not known yet at the first edit (the read is still going) goes out at a later edit of the
  file. Codex edits (`apply_patch`) count too.
- Before the agent first edits a screen's route file in a session, it gives the agent that screen's `--screen` view.
  Only the route file counts (under the routes directory), so other edits never pay for building the graph.
- Before `git commit`, it checks the change and speaks only when the change is broad (a layout that draws it wraps
  every screen, or it draws on a quarter of the screens or more), or, with a feature map, when the branch adds a
  dependency the map does not allow or a load-time import cycle (once each).
- Before the agent reports done (Claude Code only: Codex can only answer a stop by making the agent go on), it gives
  the agent a three-line summary.
- It says nothing when there is nothing new, and never repeats itself.
- The full JSON report of the last check is kept in `.git/waterline/report.json`.

The hook calls the waterline binary by its full path, so it works whatever the agent's `PATH` is. Run
`waterline hook uninstall` (with `--global` for the user's settings) to remove it.

## Adapters

waterline detects the framework from the app's `package.json`.

| Adapter | Screens | Layouts |
| --- | --- | --- |
| `expo-router` | Files under `app/` or `src/app/`. Groups `(a)` are dropped; `(a,b)` puts a screen in several tab stacks; `+not-found` is a screen, other `+` files are skipped. | `_layout` files |
| `next` | App Router `page` files; Pages Router files (`api/` skipped). Groups and `@slot` folders are dropped; `_private` folders and intercepting routes are skipped. | `layout`, `template`, `loading`, `error`; `_app`, `_document` |
| `react-router` | Routes from `app/routes.ts` (`route`, `index`, `layout`, `prefix`, `flatRoutes`) or flat file routes. | `layout()` routes, dot-prefix parents, `root.tsx` |
| `glob` | Files matching `screens` patterns. Default: `**/screens/**/*`, `**/*Screen.*`, `**/pages/**/*` and `**/*-page.*`, each for `.tsx`, `.jsx`, `.ts` and `.js`. A screen file's roots are its exports that the file itself does not use. | none |

## Config

waterline works without a config. To change what it detects, add `waterline.toml` at the repo root. Every key is
optional; paths are relative to the repo root.

```toml
# The framework: "expo-router", "next", "react-router" or "glob". Detected from package.json.
adapter = "expo-router"
# The app package (where its package.json is). Detected from the framework dependency.
app = "apps/mobile"
# Directories to read. Default: the app, plus the workspace packages it depends on.
sources = ["apps/mobile", "packages/ui/src"]
# The routes directory (or routes.ts for react-router). Detected per adapter.
routes = "apps/mobile/src/app"
# For the glob adapter: files that are screens.
screens = ["src/screens/**/*.tsx"]
# Shared state: a screen reached only through these gets the change as data, not drawn.
hubs = ["apps/mobile/src/store/"]
# Files to leave out. Default: tests, mocks, stories.
ignore = ["**/__tests__/**", "**/*.test.*", "**/*.stories.*"]
# Platform file suffixes. Default: web, ios, android, native.
platforms = ["web", "ios", "android", "native"]
# Import aliases, added to the ones in tsconfig.json paths.
[aliases]
"@/" = "apps/mobile/src/"
# Workspace packages, name to source directory. Detected from pnpm-workspace.yaml or package.json workspaces.
[packages]
"@acme/ui" = "packages/ui/src"
```

An unknown key is an error, so a typo does not go unnoticed.

## Architecture

`waterline --architecture` reads a feature map from `[features]` in `waterline.toml` and reports, without changing
anything:

```toml
[features]
# A rule ending in `/` owns a directory; any other rule owns one file.
shared = ["apps/mobile/src/components/ui/", "apps/mobile/src/theme/"]
workout = ["apps/mobile/src/components/workout/", "apps/mobile/src/app/workout/"]
programs = ["apps/mobile/src/components/program/"]
# Dependencies the map allows besides a feature's own files and `shared`.
[features.allow]
workout = ["programs"]
```

- **Feature pairs.** For each pair of features, the file-to-file dependencies from one to the other, counted
  apart for value and type-only use. A pair is allowed when the target is `shared` or `[features.allow]` lists
  it; any other pair is printed with its edges as `from-declaration > to-declaration`. `shared` using a feature
  is not allowed.
- **Unowned files.** Source files no rule matches are counted by directory, never given to a feature or to
  `shared`.
- **Fan-in and fan-out.** The source files the most others import at runtime, and the ones that import the most,
  with their feature.
- **Unused code.** Files and declarations nothing reaches from the entry points (every file under the routes
  directory, the screens and the layouts), each with a reason: no file references it, only unused code does, a test
  imports it (tests are not in the graph, so this matches import paths), tooling outside the app source, or a shared
  package that code outside the graph may use. Candidates to review: waterline never deletes anything, and imports
  built from strings at runtime are not seen.
- **Runtime import cycles.** Sets of files that import each other through value imports (type-only imports left
  out), largest first, each with one shortest cycle through its first file (by path) as evidence. Load-time cycles
  come first; a cycle that only a dynamic `import()` closes (a lazy loop, often on purpose) is listed after them.

`--architecture --diff [BASE]` reads the base too (its merge base with HEAD, from git, with the same feature map)
and lists only what the branch adds: new edges the map does not allow and new cycles, with the existing debt
counted. The base is written to a temporary directory and removed after the run; it is not a git worktree.

A file owned by two features, or a rule that matches no source file, is an error (not in the base, which can
predate a fix to the map: there the first feature by name owns the file). `--all` lists every edge,
cycle and directory, and with `--json` every unowned file. The JSON is in [docs/json.md](docs/json.md).

## JSON format

`--json` prints one object. It starts with `schema` (the format version), `waterline` (the version) and `build` (the
commit waterline was built from).

Every key of every output is listed in [docs/json.md](docs/json.md). Schema policy: before waterline 1.0 the format is `schema: 1` and its shape can still change; `waterline` and `build` tell
builds apart. From 1.0 on, a schema number is never reused: within a schema, fields are only added, and any other
change raises the number and is listed here with what a reader must change.

```json
{
  "schema": 1,
  "waterline": "0.1.0",
  "build": "cf9480801",
  "graph": { "files": 23, "declarations": 33, "screens": 6, "layouts": 2, "adapter": "expo-router", "commit": "1a2b3c4", "ms": 5 },
  "changed": [{ "file": "src/components/ui/Button.tsx", "declarations": null, "note": null }],
  "draws": [
    {
      "id": "/about", "url": "/about", "section": "", "tabs": [], "files": ["src/app/about.tsx"],
      "platform": null, "timing": "render",
      "chain": [
        { "file": "src/app/about.tsx", "declarations": [] },
        { "file": "src/screens/About.tsx", "declarations": [{ "name": "About", "line": 8 }] },
        { "file": "src/components/ui/Button.tsx", "declarations": [{ "name": "Button", "line": 1 }] }
      ]
    }
  ],
  "layouts_draw": [
    {
      "file": "src/app/(tabs)/_layout.tsx", "wraps": 3, "platform": null, "timing": "render",
      "chain": [
        { "file": "src/app/(tabs)/_layout.tsx", "declarations": [{ "name": "Tabs", "line": 2 }] },
        { "file": "src/components/TabBar.tsx", "declarations": [{ "name": "TabBar", "line": 2 }] },
        { "file": "src/components/ui/Button.tsx", "declarations": [{ "name": "Button", "line": 1 }] }
      ]
    }
  ],
  "layouts_run": [],
  "data": [],
  "types": [],
  "opened_from": [],
  "unresolved": [],
  "skipped": [],
  "notes": ["Links are found from string literals; a link built at runtime from parts (a variable path) is not found."]
}
```

| Field | Meaning |
| --- | --- |
| `changed` | What was checked. `declarations` is `null` for a whole file. |
| `draws` | Screens that draw the change. Each has `id` (unique; the URL, with its group when the URL is in several), `url`, `section`, `tabs`, `files`, `platform`, `timing` (`render`, `later` when every chain runs through an event handler or an effect, or `unknown`) and `chain` (screen first, change last; each step has `file` and `declarations`, each with `id`, `name` and its start `line`; a step that is the module's top-level code has the file as `id`, `name` `(top-level code)` and `line` null). |
| `layouts_draw` | Layouts that draw the change: `file`, `tier` (`draw`), `wraps` (screens it wraps), `platform`, `timing` (as for `draws`) and `chain`. |
| `layouts_run` | Layouts that only run the change, through shared state or a side-effect import: the same keys, `tier` `run`. `timing` is `later` when every way runs through an event or effect. |
| `data` | Screens that get the change only as data or run it in the background. `via` names the hub or the side-effect import. |
| `types` | Screens that use only its types. |
| `opened_from` | For a changed screen: `screen`, and `from`, the screens that open it, each with the chain to the link. |
| `unresolved` | Imports that did not resolve, as `file -> specifier`. |
| `skipped` | With `--diff`: changed files the graph does not hold, each with `file` and `reason`. They are not checked. |

With `--json`, an error prints `{ "schema": 1, "waterline", "build", "error": "..." }` and exits with code 1. `--doctor --json` prints
`{ "schema", "graph", "config", "unresolved", "parse_errors", "hub_suggestions" }`.

`--top --json` prints `{ "schema", "graph", "top": [{ "screens", "file" }] }` (`declaration` with `--by-declaration`).

## How it is built

- `core/` (`waterline-core`): the engine. It knows the graph and walks it; it knows nothing about parsing or
  frameworks. The CLI uses it natively, and the HTML map uses it compiled to WebAssembly.
- `src/`: the CLI. It parses with oxc, resolves imports, reads routes per adapter and builds the graph.
- `assets/waterline_core.wasm`: the engine for the map. After a change to `core/`, run `scripts/build-wasm.sh` and
  commit the new file with the change.
- `docs/verification.md`: how the results were checked against the TypeScript compiler's own reference search.

Run the tests with `cargo test`. Each adapter has a small fixture app in `tests/fixtures/`.

### Cloud sessions

Claude Code cloud sessions start from a fresh machine, so they need waterline installed each time. Copy
`scripts/agent.sh` into the repository as `.claude/waterline.sh`. In a cloud session it installs the pinned release
binary (checked against its SHA-256) the first time it runs, then runs it: agents call
`sh .claude/waterline.sh --review` and the like. For the hooks, add them to the committed `.claude/settings.json` with
`sh "$CLAUDE_PROJECT_DIR/.claude/waterline.sh" hook start` (and `edit`, `commit`, `stop`) as the commands. They run
only in cloud sessions, so they never double the hooks `waterline hook install` sets up on a computer. Threads of a
Claude project do not run repository hooks: say in `CLAUDE.md` or `.claude/rules/` when to run it instead.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your
option. Unless you explicitly state otherwise, any contribution you submit for inclusion in this project, as defined
in the Apache-2.0 license, is dual licensed as above, without any additional terms or conditions.
