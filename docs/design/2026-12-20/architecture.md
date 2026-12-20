# Architecture overview

## Functional requirements summary

waterline answers one question before a file changes: which screens does this change reach, and how? Input is a set of
changed declarations (from file paths, `file:symbol`, or a git diff). Output is the screens that draw the change, the
layouts that wrap it around other screens, the screens that get it only as data (through a hub) or only as types, and
the screens that link to a changed screen. Every answer carries the chain from the screen down to the change.
It runs as a single Rust binary over a React or React Native repo, prints text, stable JSON, or an HTML map, and can
fail a CI job when a change reaches too many screens. Source: `BRIEF.md`.

Functional areas:

1. Reading code: top-level declarations, imports, exports, references, path-like literals.
2. Resolving imports: relative paths, tsconfig paths, workspace packages, platform files, barrels.
3. The declaration graph: nodes, edges (value or type), forward and reverse.
4. Route conventions: which files are screens and layouts, their URLs, and which link literal opens which screen.
5. Impact: tiers, chains, layouts, links, per-screen closures, `--top`.
6. Changes: turning a git diff into changed declarations.
7. Configuration and auto-detection.
8. Reporting: text, JSON, HTML, CI exit code, doctor.

## Subdomains

| Subdomain | Classification | Rationale |
|---|---|---|
| Impact (tiers, chains, layouts, links) | Core | The reason the tool exists. The rules will keep moving as users ask new questions (new tiers, hub suggestions, per-declaration `--top`). |
| Route conventions (adapters) | Supporting, high external volatility | No competitive edge in itself, but each framework changes its conventions on its own schedule (expo-router, Next.js app router, React Router). |
| Declaration graph | Supporting | Stable model once built; precision here is what makes impact precise. |
| Reading code, resolving imports | Supporting | Follows the language and bundler rules. Changes when TS or bundlers change, slowly. |
| Changes (git diff) | Supporting | Small, stable. |
| Configuration, reporting | Supporting | Reporting has an external contract (JSON) that must stay stable. |
| Parsing, file walking, git | Generic | Bought: `oxc`, `ignore`, the `git` CLI. |

## Module map

All modules live in one repo, one binary, one owner, in two crates: `waterline-core` (`core/`) holds `impact` and the
graph types and depends only on serde, so it also compiles to WebAssembly; `waterline` (`src/`) holds the rest. Distance
between modules is low (same codebase, same team, same release). Distance to the outside (users' CI, PR bots reading
JSON) is high.

| Module | File | One line |
|---|---|---|
| extract | `src/parse.rs` | One file in, its declarations, imports, exports, references and link literals out. |
| resolve | `src/resolve.rs` | A specifier from a file in, every file it can load out. |
| graph | `src/graph.rs` | Modules plus resolver in, the declaration graph (flat vectors, CSR both ways) out. |
| routes | `src/routes/` | File list plus config in, screens and layouts out; one adapter per framework behind one trait. |
| impact | `core/src/lib.rs` | Graph plus routes plus start nodes in, the impact report out. Native in the CLI, WASM in the map. |
| changes | `src/diff.rs` | A git base in, changed declarations out. |
| config | `src/config.rs` | `waterline.toml` plus auto-detection in, one `Config` value out. |
| report | `src/report.rs`, `src/main.rs`, `assets/map.html` | Impact out as text, JSON, HTML; CLI flags; exit codes. |

## How the modules work together

**Impact of a file or symbol.** `config` builds `Config`. `graph` walks the source roots, calls `extract` on every
file in parallel, asks `resolve` for each import, and asks the selected `routes` adapter for screens and layouts and
for which screens a link literal opens. `impact` walks the reverse graph from the start nodes and returns an
`Impact` value. `report` prints it.

**Impact of a diff.** As above, but `changes` maps the diff hunks onto declaration line ranges from the graph to pick
the start nodes.

**HTML map.** `report` serialises the `Graph` as JSON into `assets/map.html`, with `assets/waterline_core.wasm` (the
`impact` module compiled to WebAssembly) as base64. The page loads the graph into the WASM engine and calls the same
`impact`, `built_nodes` and `hops` the CLI calls, so users can click around without the CLI and get the same answers.

## Coupling assessment

| Integration | Strength | Distance | Volatility | Balanced? | Action |
|---|---|---|---|---|---|
| graph -> extract | Model (`Module` struct) | Low (same crate) | Low | Yes | None. |
| graph -> resolve | Contract (`resolve(from, spec) -> files`) | Low | Low | Yes (low volatility) | None. |
| graph -> routes | Contract (`Adapter` trait: `routes(files)`, `opens(link, screen)`) | Low | High (external) | Yes | Keep URL matching inside each adapter: Next's `[...slug]` and React Router's `:id` are adapter knowledge. |
| impact -> graph | Model (node ids, CSR) | Low | High (core) | Yes: high strength, low distance | Keep the graph types and the walks together in `waterline-core`. |
| impact -> routes | Contract (`Screen`, `Layout` values) | Low | High | Yes | None. |
| changes -> graph | Contract (line ranges per file) | Low | Low | Yes | None. |
| report -> impact | Model (`Impact` struct) | Low | High | Yes | None. |
| PR bots, agents -> JSON | Contract (documented schema, `schema: 1`) | High (other repos, other teams) | Medium | Yes | Version the schema; add fields, never rename. |
| HTML page -> impact | Contract (four WASM exports, JSON in and out) | Medium (same repo, JS caller, shipped inside each generated page) | High (core) | Yes | One engine: the page has no walk of its own. |

## Design decisions and trade-offs

- **Two crates: the engine apart from the parser.** `waterline-core` must compile to WebAssembly, and oxc and rayon need
  not. The split runs along the one model-coupled seam that is already at low distance (same repo, same release), so
  it raises distance little. It is not published on its own.
- **Own resolver instead of `oxc_resolver`.** The brief names `oxc_resolver`. It returns one file per import, but
  waterline needs every platform variant (`Foo.tsx`, `Foo.web.tsx`, `Foo.ios.tsx`), and it needs `node_modules` to follow
  `extends: "expo/tsconfig.base"` and workspace symlinks. waterline must work on a bare checkout in CI. The resolver
  needs only tsconfig `paths`, workspace package names and extension probing, about 200 lines.
- **References from `oxc_semantic`.** Only references that resolve to a top-level binding make an edge. This removes
  the prototype's shadowing over-report.
- **Adapters own URL matching.** The `Adapter` trait has `opens(link, url) -> bool`, so `impact` does not know URL syntax.
- **`oxc` 0.163** on current stable Rust.

## Unresolved risks

- **Minor: the committed `assets/waterline_core.wasm` can fall behind `core/`.** A change to `core/` needs
  `scripts/build-wasm.sh` and the new file in the same commit. Nothing checks it yet; a CI job that rebuilds it and
  runs `git diff --exit-code assets/` would.
- **Minor: adapter conventions drift with framework releases.** Each adapter has its own fixture app; a framework
  change shows up as a fixture to add.
- **Minor: links built at runtime from parts are missed.** Reported in the output, never guessed.
