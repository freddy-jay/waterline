![Waterline — one shared component reaches a web page and a mobile screen](docs/images/waterline.png)

<h1 align="center">Built for&nbsp;agents.</h1>

<p align="center">
  <strong>Change a component. Find the downstream screens. Know what to test.</strong><br>
  A Rust CLI for React and React Native apps
</p>

<p align="center">
  <a href="#quickstart">Quickstart</a> ·
  <a href="#downstream-apps">Downstream&nbsp;apps</a> ·
  <a href="#agent-workflow">Agent&nbsp;workflow</a> ·
  <a href="docs/reference.md">CLI&nbsp;reference</a> ·
  <a href="docs/json.md">JSON</a> ·
  <a href="https://github.com/freddy-jay/waterline/releases/latest">Releases</a>
</p>

An agent changes `Button` in a shared UI package. The diff shows one file. **Which screens should it check?**

Waterline follows the changed export through imports and re-exports to the screens and layouts that use it.
It shows the path to each hit and suggests a short checklist for iOS, Android and web.
It reads source code locally. You can run it without Node.js, a TypeScript install or an app build.
It understands Expo Router, Next.js, React Router and [custom screen patterns](docs/reference.md#adapters).

## Quickstart

[Download a release](https://github.com/freddy-jay/waterline/releases/latest) for Linux (x64 or ARM64) or macOS
(Apple silicon). Extract `waterline` into a directory on your `PATH`. Or install it from [crates.io](https://crates.io/crates/waterline)
with current stable Rust.

```sh
cargo install --locked waterline
```

In your **app repository**, start with two read-only checks.

```sh
waterline --doctor         # Check the app, routes, unresolved imports and parse errors
waterline --review         # Review the branch, including uncommitted changes
```

For an explicit comparison, use `waterline --review --diff origin/main`. For a single symbol, pass
`path/to/file.tsx:Name`. You can try this from the **Waterline checkout** with the included [Expo app](tests/fixtures/expo).

```sh
waterline --repo tests/fixtures/expo --review src/components/ui/Button.tsx:Button
```

```text
Review · 1 file changed

What to check: 1 screen covers the changes that reach a screen
  all platforms: /about
    /about  covers Button

What could change
  Button  src/components/ui/Button.tsx:1
    draws on 2 screens (2 URLs), 1 shared layout
    why: /about  src/app/about.tsx:1 default
              >  src/screens/About.tsx:17 About
              >  src/components/ui/index.ts:1 Button
              >  src/components/ui/Button.tsx:1 Button
```

**Why does the checklist pick one screen?** Both `/` and `/about` draw `Button`. Visiting `/about` covers the changed declaration.
Drop `--review` to see both paths and the tab layout that wraps three screens. Try `:BUTTON_HEIGHT` instead
of `:Button`. That unused export lives in the same file and reaches zero screens.

## Downstream apps

Suppose a Next.js store and an Expo app both depend on `@acme/ui` and import `Button` from `@acme/ui/Button`.
The agent editing the package needs to check both consumers. **Run Waterline once per app** from the monorepo root.

```sh
waterline --config web.toml    packages/ui/src/Button.tsx:Button
waterline --config mobile.toml packages/ui/src/Button.tsx:Button
```

| Downstream app | Screen to open | Path back to the change |
| --- | --- | --- |
| Next.js storefront | `/checkout` | `Checkout` → `Button` |
| Expo mobile app | `/cart` | `Cart` → `Button` |

<details>
<summary>Show the two config files for this example</summary>

Both apps list `@acme/ui` in `dependencies`. These files map its imports directly to the shared source.
All paths are relative to the repository root.

```toml
# web.toml
adapter = "next"
app = "apps/web"

[packages]
"@acme/ui" = "packages/ui/src"
```

```toml
# mobile.toml
adapter = "expo-router"
app = "apps/mobile"

[packages]
"@acme/ui" = "packages/ui/src"
```

</details>

Waterline can discover workspace packages from `package.json` or `pnpm-workspace.yaml`.
Only consumers in the configured source graph are visible. A separate repository that installs a published package
needs its own analysis with the relevant source available.

## Agent workflow

| Moment | Command | What the agent gets |
| --- | --- | --- |
| Before editing | `waterline --screen /checkout` | Direct dependencies, layouts and incoming links |
| Tracing a bug | `waterline --screen /checkout --diff v1.4` | What changed behind that screen since a release, with the commits, or that nothing did ([how](docs/reference.md#what-changed-behind-a-screen)) |
| Before a release | `waterline --covers checks.json --diff v1.4` | The changed screens and popups that no manual check opens, and the checks to do again ([how](docs/reference.md#only-what-changed)) |
| Planning parallel work | `waterline --conflicts` | Recently active worktrees to choose from |
| Before merging | `waterline --conflicts --all-worktrees` | Overlapping changes, crossing dependencies and a suggested merge order |
| Before merging | `waterline --conflicts --prs` | The same for open pull requests, plus files Git cannot merge ([uses the network](docs/reference.md#open-pull-requests)) |
| Before handing off | `waterline --review --json --compact` | One line of JSON with changed IDs and screens to check per platform |
| Before handing off, in Rust | `waterline --review` | The commands, endpoints, public functions, files and tables the change reaches, the tests that can run it, and the builds that `cargo test` skips although they use it ([how](docs/reference.md#review-a-rust-change)) |
| Now and then, in Rust | `waterline record` | Runs each test once and keeps what it ran, so that `--review` names the few tests that ran the change ([how](docs/reference.md#record-what-each-rust-test-runs)) |
| Before handing off | `waterline --review --tests` | The tests that run the change (direct, through other code, mocked) and a command to run them |
| Before writing tests | `waterline --test-plan` | The paths through each change, the lowest test level that can take them, the cases that exist, the dependencies every test mocks, and the risk with its reasons ([how](docs/reference.md#plan-the-tests)) |
| Checking a UI change | `waterline --scenarios` | Which screen to open at which width, language, role and state, and what to type ([how](docs/reference.md#scenarios)) |
| Before a redesign | `waterline Button.tsx --tests --lookalikes` | The tests to run, and components that may be their own version of it |
| Before changing the backend | `waterline --impact db:save_order` | Across app, edge functions, webhooks, jobs and the database: what could break, who would notice, how to verify, each marked confirmed, inferred or unknown ([setup](docs/reference.md#across-the-system---impact)) |
| After building a static site | `waterline --built OLD NEW` | Which pages changed between two builds, the same change listed once, and a few pages to open ([how](docs/reference.md#compare-two-builds)) |
| Shipping with React Compiler | `waterline compiler` | Runs the project's own compiler and lists the components it skips, with the line and the reason, those that the most screens use first ([how](docs/reference.md#what-react-compiler-skips)) |
| Looking for wasted work | `waterline watch -- npm test` | Runs any command that starts Node, Playwright tests included, and lists reads sent twice, requests sent in a loop, components drawn again for nothing and slow taps, with the code behind them, or [only what got worse](docs/reference.md#compare-two-versions) ([how](docs/reference.md#watch-a-command)) |
| During review | `waterline --html map.html` | An interactive offline map for exploring the same graph |

### Give the agent a verification rule

Paste this into your app's `AGENTS.md` or `CLAUDE.md`.

> Before reporting a UI change as done, run `waterline --review --json --compact`.
> Check the URLs in `verify` on each relevant platform. If a change runs `later`, trigger the event or effect.
> For an unclear hit, run `waterline <id>` with the ID from `changed` and follow the chain.
> Report which screens you checked, which you couldn't check, and any `uncovered` changes.
> If `skipped` is nonzero, inspect `waterline --review --json` for the reasons.

For writing tests, there is [a rule that goes with `--test-plan`](docs/reference.md#give-the-agent-a-test-writing-rule).

### Optional hooks for Codex and Claude Code

Run `waterline init` in the app repo to create a missing
`waterline.toml`, validate the setup and install local advisory hooks. Trust the hook in Codex with `/hooks`.
Use `waterline init --no-hook` for config alone or `waterline hook uninstall` to remove the hooks.
[Hook behavior and cloud sessions →](docs/reference.md#the-agent-hook)

### Coordinate two agents before they edit

One agent owns `Button` and another owns `Card`. Compare their plans in the Expo example.

```sh
waterline --repo tests/fixtures/expo --conflicts \
  --set 'ui=src/components/ui/Button.tsx:Button' \
  --set 'home=src/components/ui/Card.tsx:Card'
```

The agents touch different files, but `Card` renders `Button`. Waterline suggests **ui, then home** and
shows the line numbers behind that order. To check one plan against the worktrees agents are editing now, add
`--focus ui`. [How conflicts are classified →](docs/reference.md#conflicts-between-agents)

## Read the result

- **Draws** means a screen renders or calls the changed code. Check `timing` for render, event or uncertain paths.
- **Layouts** can affect many screens at once. Check the shared UI around the route.
- **Data only** means a path goes through shared state or a side-effect import. Exercise the behavior.
- **Types only** means the screen depends on a type. Run the app's type checker.

Waterline uses static analysis. It can miss paths assembled at runtime. Review unresolved imports with
`--doctor` and run the actual checks before claiming a UI works.
[Analysis limits](docs/reference.md#limits) · [Verification against TypeScript](docs/verification.md)

## More ways to use Waterline

- [Configure adapters, aliases and shared state](docs/reference.md#config) or [model feature boundaries and import cycles](docs/reference.md#architecture).
- [Follow a table, store or query key](docs/reference.md#follow-one-piece-of-data---data) from the button that saves it to the screens that show it.
- [See where a private field leaves](docs/reference.md#where-a-private-field-leaves-private) the device: logs, error reports, requests and saves.
- [Set a CI threshold](docs/reference.md#ci-and-exit-codes) or [integrate the JSON output](docs/json.md).
- [Build the CLI and WebAssembly engine](docs/reference.md#how-it-is-built) or [inspect the design](docs/design/2026-12-20/architecture.md).

Reading this in a release archive? The [online guide](https://github.com/freddy-jay/waterline#readme) includes the images, examples and reference links.

## License

Choose [Apache 2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT). Unless you explicitly state otherwise, any
contribution you submit for inclusion in this project, as defined in the Apache-2.0 license, is dual licensed
as above, without any additional terms or conditions.

<p align="center"><a href="docs/images/logo.svg"><img src="docs/images/logo.svg" width="48" alt="Waterline logo"></a></p>
