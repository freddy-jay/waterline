# Waterline CLI reference

[Quickstart](../README.md#quickstart) · [Review](#review) · [Conflicts](#conflicts-between-agents) · [Hooks](#the-agent-hook) · [Config](#config) · [Architecture](#architecture) · [JSON](json.md)

## Setup

Run Waterline inside the app's Git repository. It finds the repository root and detects an app from its
`package.json`. Use `--repo DIR` to set the root explicitly and `--config FILE` to select a config other than
`waterline.toml`. In a workspace with several apps, [select each consumer separately](../README.md#downstream-apps).

| Command | Effect |
| --- | --- |
| `waterline --doctor` | Print the effective config, screen URLs, unresolved imports, parse errors and suggested hubs. |
| `waterline init` | Write a missing config, validate the setup and add local agent hooks. |
| `waterline init --no-hook` | Write and validate the config without installing hooks. |
| `waterline record` | Run each Rust test once and keep what it ran, so that `--review` names [the tests that ran a change](#record-what-each-rust-test-runs). |
| `waterline hook install` | Add the [agent hooks](#the-agent-hook) to existing settings. |
| `waterline hook uninstall` | Remove the hooks and delete the settings file if nothing else remains in it. |

`init` is noninteractive and preserves an existing config. A new file includes detected settings as comments,
directories named `store`, `stores`, `state` or `atoms` as shared state (`hubs`), and other candidates as comments.
An explicit `--config FILE` carries over to the hooks. Use `--json` to see what changed.
If Waterline finds no screens, initialization stops before adding hooks, and impact analysis returns an error.
Use `--doctor` to troubleshoot.

## Inspect a change

| Question | Command |
| --- | --- |
| Where does a file or export end up? | `waterline FILE[:SYMBOL] ...` |
| Which declarations did the branch change? | `waterline --diff [BASE]` |
| What should I open to check those changes? | `waterline --review [--diff BASE]` |
| Which screens call an action of a store? | `waterline --review FILE:STORE.ACTION` (`store.ts:useBag.add`) |
| Which tests should I run? | `waterline FILE[:SYMBOL] --tests`, or `waterline --review --diff --tests` |
| Which tests are missing, and at which level? | `waterline --test-plan`, or `waterline --test-plan FILE:SYMBOL` before the edit ([how](#plan-the-tests)) |
| Which screens still have their own version of a component? | `waterline FILE:COMPONENT --lookalikes` |
| Which guides or pages outside the app need refreshing? | `waterline --review` with [`[[refresh]]`](#refresh-after-release) entries |
| What does a route use, and what links to it? | `waterline --screen URL` |
| Did a release change this screen or popup, and in which commit? | `waterline --screen URL --diff BASE`, `waterline --surface ID --diff BASE` ([how](#what-changed-behind-a-screen)) |
| Which popups and cards does the app have, and where does each show? | `waterline --surfaces`, `waterline --surface ID` |
| Which words does a screen or popup show, and from where? | `waterline --screen URL --texts`, `waterline --surface ID --texts` ([how](#the-words-on-a-screen)) |
| Do the main flows still connect? | `waterline --journeys [FILE]` |
| Which changed screens and popups does no check on a list open, and which checks must be done again? | `waterline --covers FILE --diff BASE` ([how](#only-what-changed)) |
| Which screens and popups does a list of drawings or test cases leave out? | `waterline --covers FILE` ([how](#check-that-a-list-is-complete)) |
| How far does each step of a plan reach, and which file is the wide one? | `waterline --set NAME=FILE ...` ([how](#measure-a-plan)) |
| Which files reach the most screens? | `waterline --top [N]` (default 25) |
| Which individual declarations reach the most screens? | `waterline --top 10 --by-declaration` |
| Which pages of a static or generated site changed between two builds? | `waterline --built OLD NEW` ([how](#compare-two-builds)) |
| Can I explore the graph offline? | `waterline --html map.html` |

`--diff` uses the merge base of `HEAD` and the selected ref, including uncommitted changes and untracked
code or assets under the sources. The default ref comes from `base` in `waterline.toml`, then `origin/HEAD`,
then [the remote](#the-default-branch), then `origin/main`, `origin/master`, `main` or `master`.
In CI, fetch the base ref and enough history to find the merge base.
A new source file counts as every declaration in it, whether or not it is staged; a changed test file counts whole.

`--screen` lists direct components, logic, state, context, shared UI and layouts with file and line numbers.
It labels platform variants and leaves out theme files, `tokens.ts`, types, styles, assets and deeper dependencies.
Add `--all` for the full list of files. JSON includes incoming URLs in `opened_from` and, with `--all`, files in `built_from`.
It also lists the popups and cards the screen can show (see [Popups and cards](#popups-and-cards)).
"Opened from" counts every screen with the URL in its code; "Reached from" lists the controls that open it. A screen in
the first and not in the second is under "Linked from, control not found", and a popup that no control on the screen is
known to open says "no known opener". `--doctor` counts both for the whole app. Either nothing opens it (a tab, a deep
link), or the link is written in a way that is [not followed](#which-control-opens-what).

### What changed behind a screen

A bug shows on one screen while a release is tested: did the release cause it, or is it older? `--screen URL --diff BASE`
starts at the screen and lists only what changed behind it since BASE, or says that nothing did:

```text
$ waterline --screen /cart --diff v1
/cart  nothing it is built from changed since v1

$ waterline --screen /orders --diff v1
/orders  2 changes since v1
  dayOf  src/lib/orders.ts:7
    short day   (c2dea95)
    why: Orders  >  dayOf
  order_list()  supabase/migrations/20260102000000_oldest_first.sql:1 [on an event or effect]
    oldest order first   (b9c5c71)
    why: Orders  >  loadOrders  >  order_list()
```

- What the screen draws comes first, then what runs on an event or an effect, then what only runs behind it, through
  shared state or a side-effect import. In each part the changes nearest to the screen's own code lead. Changes in the layouts around the screen are listed apart.
- The database counts, read as [`--impact`](#across-the-system---impact) reads it.
- Under each change are the commits that touched it, and whether it has edits that are not committed.
- With [`[translations]`](#changed-translations), a changed text counts on the screens that ask for it, not on all that load
  the file.
- "Not checked" lists what the answer cannot vouch for: packages with another version (those the screen imports first),
  changed files that waterline does not follow, and files behind the screen where only imports, comments, types or
  removed code changed. Tests and Markdown are left out.

`--surface ID --diff BASE` does the same for one popup. One with no component of its own, such as an alert, is written
inside another component, so every change behind that component counts, and the answer says so. The first 20 changes are
shown; `--all` lists the rest.

### Measure a plan

Before splitting a large change into steps, name the files of each step with `--set NAME=FILE[:SYMBOL]`. Repeat a name
to add a target to that step:

```text
$ waterline --set orders=ui/OrderList.tsx --set orders=ui/DatePicker.tsx --set shop=ui/ProductRow.tsx
orders  2 targets, draws on 12 screens
  widest: ui/DatePicker.tsx 11 · ui/OrderList.tsx 2
  only ui/DatePicker.tsx brings 10: /basket, /checkout, /product/[id] +7
  only ui/OrderList.tsx brings 1: /orders
shop    1 target, draws on 8 screens
  screens: /basket, /product/[id], /search +5
```

- The first line counts the screens that any target of the set draws on. A `layout` line says that a target is drawn
  in a layout, around every screen it wraps. Those screens are not in the count.
- **`widest`** gives each target's own count, the widest first.
- **`only … brings`** lists the screens no other target of the set draws on: what the step would no longer reach
  without that file.

Lines stop at three names; `--all` gives every one, and `--json` always does. To keep the plan in the repository and
measure it again, write it in a file, `{ "orders": ["ui/OrderList.tsx", "ui/DatePicker.tsx"], "shop": "ui/ProductRow.tsx" }`,
and pass `--sets FILE`. A file that does not exist yet is an error, so leave new files out. With
[`--conflicts`](#conflicts-between-agents) the same sets are compared with each other instead.

### The default branch

Some clones don't record the repository's default branch, such as those of cloud agent sessions and single-branch clones.
Waterline then asks the remote for its name with `git ls-remote --symref origin HEAD`. It sends no source code.
Offline, or with no remote, it uses `main` or `master` if the clone has one.

- It asks once per clone and keeps the answer in `.git/waterline/default-branch`, for every worktree.
- It waits up to 4 seconds and never prompts for a password. After a failure it waits ten
  minutes before it asks again. Only a command you run yourself, in a clone with no `main` or `master`, asks each time.
- The branch itself must be in the clone. If it isn't, the error gives the `git fetch` command that gets it.

To skip the lookup, name the branch in `waterline.toml`:

```toml
base = "trunk"
```

Waterline uses `origin/trunk` when the clone has it, else the local `trunk`. `git remote set-head origin --auto`
records the default branch in one clone without a config file. A base set with
[`waterline base REF`](#the-agent-hook) or given with `--diff BASE` wins over all of these.

### How to read a chain

Waterline builds a graph of top-level declarations such as functions, components, constants and types.
It follows renamed and default exports, re-exports, `tsconfig.json` aliases, workspace packages and platform files.
A chain starts at a screen and ends at the requested declaration. For example, the [Expo fixture](../tests/fixtures/expo)
has this path through a re-export in `index.ts`.

```text
src/app/about.tsx:1 default
  → src/screens/About.tsx:17 About
  → src/components/ui/index.ts:1 Button
  → src/components/ui/Button.tsx:1 Button
```

You can query the re-export directly with `waterline src/components/ui/index.ts:Button`.
A diff that changes a re-export line also selects that name. The text summary shows up to three declaration
names per file and twelve files, with counts for the rest.

| Result | Meaning |
| --- | --- |
| `draws` | A screen renders or calls the changed code. Check the timing below. |
| `layouts_draw` | A layout draws the change around the screens it wraps. |
| `layouts_run` | A layout runs the change through shared state or a side-effect import. |
| `data` | The screen reaches the change only through a hub or side-effect import. |
| `types` | The screen depends only on types. |
| `opened_from` | When a screen changes, these screens link to it through literal URLs. |

Use `--all` to expand the data and type counts in text output. Each drawing hit has a `timing`.

- **`render`** means a path reaches the change without passing through a known handler or effect.
- **`later`** means every path passes through an event handler or effect. Exercise the interaction.
- **`unknown`** means Waterline can't establish when a callback runs. Inspect its callers.

The displayed chain gives one example. The platform label accounts for *all* paths from the screen to the change.
A screen with no label has a path on all three platforms.

### Rust code

```sh
waterline crates/pricing/src/lib.rs:total     # or a path as code writes it: pricing::total
```

```text
pricing::total  fn  crates/pricing/src/lib.rs:24

Used directly by 3
    orders::cart::Cart::total  crates/orders/src/cart.rs:23
    orders::sum  crates/orders/src/lib.rs:14
    pricing::tests::adds_every_line  crates/pricing/src/lib.rs:43

Through them, 9 more (orders 7, shop-cli 2)
    shop_cli::main  via shop_cli::quote
```

A target that is Rust code lists what uses it, across every Cargo package in the repository, also one outside the
workspace. It reads `Cargo.toml` and the source alone: no build, no cargo. Code behind a feature or for another platform
counts too, which a build on your machine would not show. Methods are followed by type: through struct fields, `Option`,
iterators and closures.

- **confirmed** (no mark in the text): the source names it, or calls it on a value of a known type.
- **inferred**: a call through a trait (`dyn Discount`), which may run another implementation; a call matched by its name
  alone; or an outside trait such as `Display` or `Drop`, which the standard library calls for whoever uses the type.
- **Not known** lists calls with the same name on a value whose type waterline could not tell.

Not seen: code that procedural macros and build scripts write. Directories named `fixtures` or `testdata` are left out:
the packages there are what tests read.

#### Review a Rust change

In a Rust repository, `waterline --review` starts where the compiler stops. The code compiles, so what now behaves
differently, and what does the usual check not say?

```text
Rust review · 1 declaration changed since origin/main (1a2b3c4)
  pricing::total  pricing/src/lib.rs:24

What it reaches
  commands          shop import, shop report --monthly
  endpoints         GET /price/{cents}
  public functions  pricing::total, orders::cart::Cart::total, orders::invoice
  saves file        out/sales-{month}.txt  written by shop report --monthly, in write (orders/src/report.rs:32)
                    read by load (orders/src/report.rs:43)
  saves table       orders  saved by add_order (orders/src/db.rs:14)
                    read by recent (orders/src/db.rs:18)

Tests that can run it: 3 of 214
  cargo test -p pricing --lib -- --exact tests::adds_every_line
    1 calls it
  cargo test -p shop-cli --test report -- --exact a_month_is_added_up an_empty_month_is_zero
    2 start the program

`cargo test` does not build all the code that uses the change. Run too:
  cargo check -p orders --features export --benches
    checkout::main  orders/benches/checkout.rs:5  uses orders::cart::Cart::total
    orders::export::csv  orders/src/export.rs:4  uses orders::cart::Cart::total
  cargo check --manifest-path importer/Cargo.toml
    importer::main  importer/src/main.rs:3  uses pricing::total
```

What it reaches is where the change comes out:

- **Commands**: the program, and the subcommand or flag whose code runs the change. Read from clap's derive
  (`Subcommand`, `ValueEnum`, fields of a `Parser`) and from a `match` or comparison of `std::env::args()` with a text. A
  program's name alone means that it runs the change without any of them.
- **Endpoints**: `.route("/path", get(handler))` of axum, and `#[get("/path")]` above a handler. A prefix from `nest` is not
  added.
- **Public functions**: functions of a library that other crates can name, through its public modules and `pub use`.
- **Saved files and tables**: only those whose content, name or condition comes from the change, not every file the same
  code writes. The data is followed through variables, open files, calls and what they give back. `{month}` is known only
  when the program runs. The code that reads the same file or table is listed under it: it can behave differently too,
  although it calls nothing that changed. When only tests read it, the line names them: `in Rust only
  tests read it: file_matches_the_code (tests/orders.rs:3)`. Only Rust code is searched: a page or a script in another
  language that reads the file is not found, so `no Rust code found that reads it` does not mean that nothing does. Files: `std::fs`, `tokio::fs`, `File`, `OpenOptions`, `include_str!`. Tables: SQL
  written in the code (`rusqlite`, `sqlx`, `postgres`, ...), not queries that an ORM builds.

A saved file names the command that writes it, not only the function. When git tracks the file, tests may compare it with
what the code gives now, so the review also says what to run before them, `cargo run` with the words that the source shows:

```text
Before the tests, write again the saved files that can change
  cargo run -- orders
    data/orders.txt
  cargo run -- bill
    data/bill.txt
```

They are in the order to run them: `bill` reads what `orders` writes. When that file is its only link to the change, `bill`
is listed all the same: the review goes on from the code that reads a file written again as if that code had changed, so
its commands, files and tests are listed too. The list is never cut short. A file that several commands write is left to
the one that runs the least code. When only a file changed, a command that reads it and writes it back is not in the
list, as it would write over the change. After `waterline record -- --release`, these commands and
those for the tests have `--release` too (or `--profile NAME`). Not known: other arguments that a command needs. A file in
a folder that only the run knows is left out.

Data kept in a struct's field by one method and saved by another is followed only when the same function holds the value.

The tests that can run it are of two kinds:

- **Tests that call it**, directly or through other code.
- **Tests that start the program** (`env!("CARGO_BIN_EXE_shop")` or assert_cmd's `cargo_bin`) with a subcommand or flag that
  reaches the change. The words are read from the test and its helpers: `run(&["report", "--dry-run"])`.
  With clap's derive, the conditions in the program are checked against those words: `if cli.all && !cli.json`, an early
  `return`, and what is asked of a value, such as `cli.files.iter().all(|f| f.ends_with(".csv"))`. A condition on anything
  else, such as a config file or the state of Git, leaves the test in the list.

When many tests only start the program, "start here" names those whose file or name shares a word with the change, from
six test files at most. That is a guess at where to begin; the commands under it have them all. Changed functions that no test was found for are listed last.
Code that nearly every command runs is listed with nearly every such test, as the words cannot tell them apart:
[record the tests](#record-what-each-rust-test-runs) for a short list, and to be sure when the review finds no test. Not seen: tests in doc comments, and tests that
find the program's file in another way.

`cargo test` builds the default members of the workspace with their default features, for this machine. Code behind a
feature that is off, for another platform, in a benchmark, in a member that is not a default one or in a package outside
the workspace is skipped without a word. Such a build is listed only when code that only it has uses the change, directly
or through others.

A changed file that is not Rust counts too when Rust code reads it, by `include_str!` or by one of the calls above:

```text
Rust review · 1 data file changed since origin/main (1a2b3c4)
  data/prices.csv  read by PRICES (pricing/src/lib.rs:3), prices_end_with_a_line (pricing/tests/prices.rs:14)
```

The review goes on from the code that reads it, tests included. `(inferred)` marks a path with a part known only when it
runs, such as `data/{name}.csv`. Code that reads a file of that name in a folder known only when it runs is named but not
followed. The other changed files, `Cargo.toml` among them, are listed as `not reviewed`.

What changed is found by comparing the code of both versions, so a comment, the layout, or a function moved word for word
is no change. `--diff` takes a commit, or a range (`A..B`) that ends at the commit checked out. Name files or declarations
to ask before an edit: `waterline --review pricing::total`, or `waterline --review data/prices.csv` in a repository that is
Rust alone. In a repository with
an app and Rust code, the Rust review follows the app's when Rust code changed.

#### Record what each Rust test runs

```sh
waterline record
```

This runs every test once, each alone, and keeps which functions it ran, also those in programs it starts. From then on
`waterline --review` names the tests that ran the change:

```text
Tests that ran it: 2 of 214 (recorded at 1a2b3c4, 3 commits ago)
  cargo test -p shop-cli --test report -- --exact a_month_is_added_up an_empty_month_is_zero
    2 start the program
  1 more can run it: the record does not have them, or code they ran has changed since
  cargo test -p pricing --lib -- --exact tests::adds_every_line
    1 calls it
```

It is optional, and a review without a record is no slower for it. It is worth its time when the source cannot tell which
tests run a change: many tests that start the program, calls through traits (`dyn Discount`), or macros that write code.
Where most tests call the functions themselves, `--review` finds them from the source, and a record changes little.

It records the last commit, so commit first. It takes a
build of the tests and then about as long as they take one by one, shared by the cores (`--jobs`). For other features or
packages, hand arguments to cargo: `waterline record -- --features export`.

A test is stopped after 120 seconds (`--limit`), and is then listed by the source. The build has no optimisation, like that
of `cargo test`, so when tests that compute much are too slow, use `waterline record -- --release`.

A record is not thrown away when the code changes. A test is left out only when it passed, ran nothing of the change, and
ran no function that has changed since. All others that can run the change by the source stay in the list. After a
change to code that every test runs, such as `main`, that is the long list again: record again. A constant, a type or a
`const fn` has no mark of its own, so the functions that use it stand for it.

Stopping `record` stops cargo and the tests with it. What it does: it clones the last commit into the temporary directory, writes a mark after the opening brace of every
function there, builds that in `target/waterline`, and runs each test with `cargo test`'s own directory and variables.
Your files are not touched. The record is in `.git/waterline`, shared by the worktrees of the repository. Files that git
does not track are not in the copy: a test that needs one fails there and is listed by the source, as are tests marked
`#[ignore]`.

Limits: a test can take another way when a file it reads, a dependency or the machine has changed, and only changes in Rust
code are noticed. A dependency at a path outside the repository does not build from the copy.

## Review

`waterline --review` reviews the branch by default. Pass files, declaration IDs or an explicit `--diff BASE`
to change the scope. Each row gives the affected screen and URL counts and a chain explaining one hit.
Waterline groups declarations from the same file when they reach the same screens on the same platforms with the same timing.

The screens to check come first, then “What could change”. When more than 12 rows reach a screen, that part is one line
per reach, with the first names that share it and a count of the rest: `draws on 3 screens (3 URLs): sync (lib/sync.ts:2),
+4 more`. `--all` prints every row, with its chain.

When some changed files were not reviewed, the first line says so and the counts add up:
`Review · 4 files changed since main (1a2b3c4) · 2 reviewed · 1 outside the graph · 1 deleted`. `without a text diff`
counts files that are binary or empty, or only renamed or given another mode. With `--tests`, changed test files are counted
apart, as they have their own section. New untracked files count only when they are code, asset or SQL files under the
source directories.

An edit after which the same code runs reaches no screen: to comments, spacing, brackets, type annotations or the names of
local variables and parameters, an added or removed `export`, or a declaration moved within its file. A type check covers a changed annotation. A
changed `type` or `interface` is still reported, under the code that uses it as a type. No screen is named either for a member
added to a shared `const` object while no unchanged code reads it: when `{ small: 12 }` gets `huge: 40`, a screen that
reads only `size.small` shows nothing new, and the file is listed with `adds members that no unchanged code reads:
size.huge`. If the object is spread, passed on whole or read by a computed key, every reader counts. `--test-plan` still
lists the object, and `--conflicts` still counts it as changed.

Re-exports work the same way. A new `index.ts` with `export { formatPrice } from './format'`, or a re-export that follows
a moved file, is listed under “Re-exports only” and reaches no screen. If the declaration behind it changed, it is
reported at its own file. A name that now stands for another declaration is still a change for everyone who imports it.

A declaration moved to another file word for word, with or without `export`, is listed under “Moved only” and reaches no
screen. One that was also edited is a change, and its row says `moved from lib/orders.ts and edited`. So is one with the
same words that may run differently: it reads a name or a relative path that stands for something else in its new file,
a file that imports it used another declaration of that name before, only one of the two files has a directive such as
`'use client'`, or its new file is a route or a layout. The row says which.

The suggested screens cover changed declarations per platform. Equal lists can share one line. A declaration
that reaches at least half the screens and at least eight screens is marked `broad`, with its count (`[broad:
8/16 screens]`): only those screens show it. Waterline picks screens for narrower changes first, then adds a
screen for a broad change only if necessary. If a screen covers two changes with the same name from different
files, such as a moved function and its re-export, each name also gets its file (`greeting.ts:greet`).

When a changed function or hook is used by several declarations and the suggested screens show only some of them,
the others are named, each with a screen that shows it. They can call it at another moment, so check them too:

```text
  all platforms: /orders
    /orders  covers startAt
      not covered: StartPicker (parts/StartPicker.tsx:2) also uses startAt, on /home
```

Three are listed; `--all` lists the rest. Changed components, stores and broad changes get no such line.

If a change reaches only a layout, a selected screen under that layout can cover it on the applicable platforms.
Review the remaining layout changes under “Not covered by these screens”. The checklist can omit other routes
that use the same declaration. It can't tell you whether the UI actually worked.

When a screen draws two of the changes in branches that never render together (`if (wide) return <Table/>` before
`return <Compact/>`, `wide ? <A/> : <B/>`, `{wide && <A/>}` beside `{!wide && <B/>}`), the screen is listed with
`2 states:` and the test and line of each side: open it in both states. An element stored in a variable
first, or returned by a hook (`const { panel } = usePanel()`), counts where it is used. If any one state can draw both
changes, there is no split. Tests are read from the code where the two
chains part; which value a hook or a width gives on each platform is not inferred. Literal `Platform.OS` checks
already split the lists by platform.

### Changed store actions

A store reaches every screen that reads any part of it, so a screen that draws the store can't check a change to one
of its actions. When a change is inside an action of a [Zustand](https://github.com/pmndrs/zustand) store,
`--review` picks a screen that calls that action instead, and `--scenarios` and the "by hand" list of `--impact` use
the same screens. The reach of the store itself is still reported.

```text
What to check: 1 screen covers the changes that reach a screen
  all platforms: /update
    /update  runs useBag.add, called by Edit (app/update.tsx:1)

Changed store actions: a visit checks that the action runs, not what it changes on other screens
  useBag.add  store.ts:5
    run on /update
    called by Edit (app/update.tsx:1)
```

- The visit checks **invocation only**. A screen that shows what the action wrote is named before it or below it
  ([Screens that show the result](#screens-that-show-the-result)).
- The changed lines pick the actions. A change to state (`color: 'green'`) keeps the screens that read the store.
- You can name an action as a target: `waterline --review store.ts:useBag.add`, or `useBag.actions.add` for a nested one.
- A call is followed through `useBag((s) => s.add)`, `useBag()`, `useBag.getState()`, destructuring, `useShallow`,
  re-exports, a hook that returns the action, a slice, and another action that calls it (`through useBag.addTwice`).
  `onPress={add}` counts as a call: any prop named `on*` is taken for an event.
- When no call can be confirmed, the review says so and suggests no screen for that action. The places that hold the
  action or the whole store and hand it on (`<Row add={add} />`, `save(useBag.getState())`) are listed as not followed.
- Not covered: an action removed from the store, a helper that an action calls (it is reviewed as any declaration), and
  other state libraries.

### Screens that show the result

A changed save draws nothing itself: some screens start it, and others show what it wrote. When a changed function or
store action writes to a Zustand store, refreshes the query cache or saves to a table, and no suggested screen shows
that, the review names the screens that do:

```text
What to check: 1 screen covers the changes that reach a screen, and 1 more shows the result
  all platforms: /history, /refresh
    /history  shows the result of what /refresh starts
      shows the result (inferred): /history, which reads records of useRecords, written by sync
    /refresh  starts it, covers sync
      runs the change only on an event or effect: opening the screen may not show it
```

The screen that shows the result comes first, and the one that starts the change after it, when all of these hold. Else
the review leads with the screen that starts it and names the others below it.

- The change is shared code: the screen runs it only on an event or effect, or at least half of the screens run it. When
  the change also touches something the screen draws, or sits in the file of a component on it (what its button does),
  the screen itself comes first.
- It is clear which screen shows the result: one named in [`[verify.shown_on]`](#the-screen-that-shows-the-main-data),
  or the best of five at most that draw what the change writes itself or one call away. Screens that only read a table
  do not count. What is written further away is often a log or a message, so its screens are only named below.
- The suggested screen does not show the result itself. One named in `[verify.shown_on]` still comes first, unless the
  suggested screen shows a nearer write.

Code that only a shared layout starts, such as a sync in an effect of the root layout, is drawn by no screen. The
review then opens the screen that shows the result, when it is clear which one that is:

```text
What to check: 1 screen shows the result
  all platforms: /orders
    /orders  shows the result of what src/app/_layout.tsx starts
      shows the result (inferred): /orders, which reads sent of useOrders, written by sendWaiting
```

- The same goes for a changed store action that only a layout calls.
- When it is not clear, the change stays under "Not covered by these screens", with the screens that read what it writes.
- When the layout does not wrap that screen, opening it does not start the change, so the change is listed there too.
- `--brief` and the agent hook add a line: `Shows the result of what src/app/_layout.tsx starts (inferred): /orders.`

More about the screens named:

- It is **inferred** from the keys: `sync` writes `records`, and `/history` reads `records` through the store's hook.
  A screen that reads only another key is not named.
- Through the query cache: `/orders, which reads ['orders'] in the query cache, refreshed by useSave`
  ([how keys are followed](#across-the-system---impact)). Through a table, itself or in a database function:
  `/report, which reads table orders, saved by sendOrder`. A table that at least half of the screens read points at none
  of them, so it is left out. So is code that reads a third of all tables, 12 at least, such as a data export: nobody
  sees one save there. The migrations are read only for a change that saves to the database.
- When the changed function saves and its *caller* writes the store or refreshes the query after it, that counts:
  `written by sendOrders, which calls sendOrder`. In a hook with two mutations, only the one with the changed function.
- A suggested screen that reads the same keys does not hide the others: `also shows the result (inferred): /orders`. It
  may only use them to disable a button. Tables, and what at least a quarter of the screens read, are then only
  counted (`+1 more store`, and `--all` lists them).
- A changed helper counts when what it gives is written to a store: `setState({ orders: sorted(rows) })` names the
  screens that read `orders`, `written by pull, which calls sorted`. The value is followed as in
  [`--impact`](#across-the-system---impact), three calls away at most.
- The value is also followed into a function that is called with it: after `const list = await fetchOrders(); keep(list)`,
  what `keep` writes from `list` counts, `written by keep from what fetchOrders gives`. Each such function is one more
  call away. An error (`const { data, error } = await fetchOrders()`) is not followed into one, nor is a value that goes
  to a method of an object (`repo.keep(list)`). Nor is one that is only used while a function inside runs (`onEnd: () => log(list)`) or that
  only chooses (`keep(list.length ? 1 : 2)`).
- One that chooses what goes straight into the store does count, as the screens show the choice: with
  `setState({ total: same(a, b) ? a : b })`, a change to `same` names the screens that read `total`.
- Rows that are put in a list first are followed too: `pages[i] = await fetchOrders(i)`, then `keep(pages.flat())`. So are
  `push`, `unshift`, `splice` and an object that is filled by id (`byId[row.id] = row`). A `Map`, a `Set` and a named field
  (`page.rows = rows`) are not.
- A key that at least half of the screens read, such as `busy` in a header, is only counted (`+1 more store`) when
  something else is written that fewer screens read.
- Screens that may draw a store's value come before those that only decide something with it: `disabled={!orders.length}`,
  a condition, or code in an `on...` handler. A value that goes to a function or another component may be drawn.
- Many screens may read the main data of an app. [`[verify.shown_on]`](#the-screen-that-shows-the-main-data) says which
  one people look at.
- When the change saves and nothing shows it, the review says `no screen found that shows what it saves`.
- A write to a store is `useRecords.setState(...)` or a call to an action, in the changed function or in one it calls, up to three
  calls away. A key that cannot be read (`setState(patch)`) counts as any key.
- Only each change's nearest writes are printed. The rest are counted, with the first three screens that read them:
  `shows the result: +2 more stores, read on /orders, /stock`, or `may also show on /orders, /stock: they read 2 other
  stores` when a suggested screen shows the nearest one. A store that at least half of the screens read is only counted.
  `--all` prints them all, and so does JSON.
- A called function that writes to more than three stores, itself or in the functions it calls, is not followed: a
  sync that can clear every store says nothing about the screens that read them. The review then says so, when it names
  no other screen: `sendOrder writes 4 stores, not followed: review it by name`. When it is the changed function, it is
  followed. So are its stores with a line in [`[verify.shown_on]`](#the-screen-that-shows-the-main-data).
- The first line is given for any change a screen runs only on an event or effect, with or without a store.
- Not covered: other state libraries, databases and caches.

#### The screen that shows the main data

When most screens read a store and only one or two are where people look at it, name those in `waterline.toml`:

```toml
[verify.shown_on]
"src/store/orders.ts:useOrders" = ["/orders"]    # a Zustand store, and URLs as `--review` prints them
```

Those screens then come first in the line, and the line comes before the ones for other stores. It is always printed,
however many screens read the store, and also when the function that writes it writes to many others. The write may be
up to three calls away from the change. A screen is only named when it reads what the
change writes. When a suggested screen reads the store too, but is not one of these, the review still says that opening
it may not show the change. `--doctor` lists entries that name no store or no screen.

### Changed translations

Every screen that loads a JSON dictionary counts as reached when one text in it changes. To have the review pick a
screen that shows the changed text, name the dictionaries and the functions that take a key:

```toml
[translations]
dictionaries = ["locales/*.json"]        # globs of JSON files; `*` stays in one directory, `**` does not
functions = ["t", "i18n.t"]              # as the code calls them, the key first
```

```text
What to check: 1 screen covers the changes that reach a screen
  all platforms: /contacts
    /contacts  covers locales/en.json
      asks for changed key contacts [en]: t("contacts")  app/contacts.tsx:4
```

With `--diff` (or `--review` alone), the keys that were added, removed or got another value are matched to the calls:

- **`asks for changed key`**: a call names the key (`t('cart.title')`, or `t('cart:title')` for `cart.json`).
- **`may ask for changed key`**: it could be this key, and the line says why it is not certain. The key is made at run
  time and part of it is known (`` t(`status.${x}`) ``), a plural or context form (`t('item', { count })` for
  `item_one`), one of several (`t(ok ? 'a' : 'b')`, a list of fallbacks), a group that holds it, a key under a prefix
  (`useTranslations('Cart')`), or a key that another dictionary of the language has too. A dotted key written as a
  value (`{ label: 'cart.title' }`) comes next.
- A screen that asks for the key itself is suggested before one that only sits under a layout that asks for it.
- **`may also be asked for in 1 shared layout`**: a call on one screen is certain, and the key may be drawn elsewhere too.
  Tab titles are the usual case: they sit in a table (`{ cart: { labelKey: 'tabs.cart' } }`) that the bar around the
  screens reads (`t(TABS[id].labelKey)`). Shared layouts are always named, and a screen when its call is less sure than
  the picked one's. Of a table's users, only those that read the key's own field (`labelKey`) count, when there are any.
  Left out: a key only guessed to be under a prefix, and an uncertain call in a helper that a screen runs
  only on an event or effect.
- **`checks only that … loads`**: the screen loads the file, and nothing ties a changed key to it.
- **Changed copy to verify by hand** lists the keys no call on a screen may ask for. It is not proof that a key is
  unused: `t(key)` may ask for any key, so the list also counts those calls and names the first.

`--brief` and the agent hook count changed texts apart from the code changed with them, so a new text alone is never
broad:

```text
Waterline · vs origin/main · 3 texts changed · asked for on 1 screen: /contacts · 2 changed keys not matched to a screen for certain
```

A screen counts there only when it draws a call that names the key. Other places are named as `may be asked for`, and a
key with no certain call is in the last count. A call in a shared layout, such as the frame around the tabs, is named
apart (`asked for in 1 shared layout: app/(tabs)/_layout.tsx (wraps 12)`), and the screens it wraps are not counted. A key changed in several languages is one
text. Without `[translations]`, a changed JSON file that is broad on its own
gets a line that names the setting (in the hook, once per session).

The file's reach under “What could change” stays as wide as before. A dictionary that nothing imports by name
(``import(`./messages/${locale}.json`)``) is matched too. A call inside your own wrapper takes a key known only at run
time: add the wrapper to `functions`. Components such as `<Trans i18nKey>` and dictionaries in code files are not
read. When more than 50 keys of a file changed, they are not matched one by one. Without `[translations]`, or for
files named on the command line, a review of a locale file says that it checks the file only. `--scenarios` uses the
same screens, in the changed dictionary's language.

### Edits that need a prop

With a diff, an edit to a component can show only where a caller passes some prop: code inside `{warning && ...}`, the
left of `warning ?? value`, one arm of `size === 'lg' ? ... : ...`, a default. The review then picks a screen whose
call has it, and names the call:

```
/profile  covers Field
  an edit shows only with warning: this screen's Field has it (app/profile.tsx:2)
```

The other screens stay in the counts. Only a value written out in the call counts as having it. When the best call
passes a value known only at run time, spreads its props, or is a wrapper that hands on its own prop, the line says it
is not known. When no screen has it, the line says so: opening the screen does not show that edit.

### Output for agents

- `--brief` summarizes counts, screens and shared layouts in at most three lines. It adds one for
  [changed translations](#changed-translations), and one for the screen that shows the result of code that only a layout
  starts. On its own it checks the branch
  and names the base on the first line (`Waterline ⚠ · vs origin/main · 3 files changed · 20 screens draw it`); a
  broad change says so on that line too. It can stay silent when nothing reaches a screen, and does so before
  the repo's first commit.
- `--review --json` includes `changed`, `verify`, `verify_same`, `uncovered` and `skipped`. Add `--all` for
  full screen lists. A row includes up to ten URLs and the count of additional URLs in `urls_more`.
- `--review --json --compact` produces one minified line without chains. `verify` maps each platform to
  entries with `url` and `covers`. `skipped` is a count. Run `waterline FILE:NAME` using a returned ID
  for the full chain. A whole-file ID is the file path. Compact mode also works with `--diff` or explicit targets.
- `--impact --json --compact` produces one minified line: the entry points, tests, commands and dependencies the change
  reaches directly, each with how sure it is and a `target` to ask about next. Shared-state, type-only and mocked
  results are counts, so nothing is left out silently.
- [JSON reference](json.md) covers the schema, version policy and keys for each command.

### Compare two changes

`waterline --review --compare A B` takes two targets (files or declaration IDs) and splits the screens that
draw them into three groups: both, A only and B only. Use it before an edit, for example to choose between
changing a shared component and changing its callers. It counts every screen the graph reaches, not the few
the review picks to check, and gives each group its screen and URL counts and the first screens. `--all`
lists every screen. Platforms stay apart: a screen that draws A only on iOS and B only on web is in "A only"
for iOS and "B only" for web, not in "both". The agent hook never runs it.

## Scenarios

`waterline --scenarios` plans how to check a change: a short list of visits, each concrete enough to run. It reads the
source only. No app starts and no file is written, and it adds a few milliseconds to a `--review`.

```sh
waterline --scenarios                                     # the branch
waterline --scenarios components/CartLine.tsx:CartLine    # a declaration
waterline --scenarios components/CartLine.tsx --on /checkout   # on one screen
```

```text
Scenarios · 3 visits

/checkout  shows components/CartLine.tsx:CartLine
  320 x 844 · de  the narrowest phone
  700 x 900 · de  the layout switches at 700 px (w >= breakpoints.tablet at lib/useViewport.ts:8)
  1101 x 900 · de  the layout switches at 1101 px (w > breakpoints.desktop at lib/useViewport.ts:8)
  first: when cart  app/checkout/page.tsx:6
  type "9999" in QtyField quantity  components/CartLine.tsx:12

Also drawn by the change
  loading on /checkout: isLoading  components/CartLine.tsx:9
```

Each part comes from the code between the screen and the change, and from what the change draws and calls:

- **Screens** are the ones `--review` picks. `--on URL` checks the change on a screen you name.
- **Widths** are where the layout switches: a window width compared with a number or a named constant, a media query, or
  a default Tailwind prefix. Each layout gets one visit at the narrowest window that shows it, where it breaks first.
  A component's own width is not a window width. Five layouts at most; the switches nearest the change win.
  A width where the change cannot show gets no visit: `phone ? <Sheet/> : null`, where `const phone = width < 600`,
  leaves out 600. It is read through constants, named numbers and hooks. A test that cannot be read leaves nothing out.
- **Language** is the one with the largest locale file (`locales/de.json`, `messages/de/*.json`) when the text is
  translated.
- **Fields** get the longest value they take, from `maxLength` and the keyboard type, also those of the input inside a
  wrapper field. A visit types only in the fields of its platform: one in `Panel.web.tsx` is left out on a phone. iOS and
  Android get a visit each when their fields differ.
- **`first:`** lists the tests that must hold for the changes of a visit to draw. Changes are combined only when
  their tests are known to hold at once:
  - Changes behind tests that exclude each other (`loud ? <A/> : <B/>`, `mode === 'a'` and `mode === 'b'`) get a visit
    each. Tests are compared by value, through constants, on the visit's width and platform.
  - Changes share a visit when what one needs gives what the other needs, or when all of it is read from the URL
    (`useLocalSearchParams`).
  - When the source does not tell, as with two separate flags, the visits are apart and each says `not certain`.
  - A change whose own tests exclude each other gets no visit, and is listed under `No visit`.
  - One change behind several tests keeps them all, unless they exclude each other: that they can hold is not proven.
  - A `switch` statement is not read: its cases are not listed.
  - When a test reads a build flag through a constant in the same file (`const showBadge =
    process.env.EXPO_PUBLIC_BADGE === '1'`), the constant and its line follow. Only the source is read, never your
    environment.
- **Also drawn** lists loading, error, empty, disabled and offline branches of the change.
- On iOS and Android a visit names a phone, and a tablet when a layout switches between 481 and 1024; again only a device that
  can show the change.

What the source cannot say goes in `waterline.toml`. Every key is optional.

```toml
[verify]
roles = ["customer", "guest"]            # the usual one first; each other role adds one visit
locales = ["en", "de"]                   # the default first
longest_locale = "de"
widths = [700, 1101]                     # in place of the ones read from the source
platforms = ["web"]                      # in place of what package.json says
values = { quantity = "9999" }           # by a word in the field's name

[[verify.screen]]
url = "/orders/[id]"
path = "/orders/1"                       # a URL with a parameter needs a path to open
states = ["paid", "refunded"]            # the usual one first; each other state adds one visit
sections = { each = ".preview", below = "header" }   # off unless set; see "Every section of a long page"
readable = [".choice", ".status"]         # off unless set; see "Labels that must be readable in full"
```

A width computed at runtime, a custom Tailwind screen or a rule in a `.css` file is not seen: list it in `widths`.

### Run them with Playwright

`waterline --scenarios --playwright e2e` writes the web visits as a Playwright spec. Waterline does not run it.

| File | |
| --- | --- |
| `waterline.spec.ts` | One test per visit. Written again on every run. |
| `waterline.checks.ts` | The checks. Written again on every run. |
| `waterline.open.ts` | Opens a visit. Written once, then yours: Waterline never changes it. |

Each test opens the screen, waits until the page has drawn, checks the layout, types the extreme values and checks again,
with a screenshot of both. The checks read the drawn page, so they need no baseline images. They report:

- a page wider than its window, or a control that runs off it
- text squeezed to a character or two a line
- text that runs out of its box
- a control whose label is cut off by a box that does not scroll (`overflow: hidden` or `clip`). A label that is out of
  view altogether, or that ends in an ellipsis, is not reported
- a typed value its field cuts off
- controls drawn over each other (padding that only widens the tap area does not count)
- fields side by side at different heights, or one column of fields whose edges differ

A label that is meant to end in an ellipsis is quiet too, unless you
[choose it](#labels-that-must-be-readable-in-full).

A page has drawn when it shows something, no loading indicator (`aria-busy`, or a `progressbar` without a value) is left
and nothing was added for 0.2 s. The `sections` and `readable` elements must be there too. A page that shows something
but never gets that far is checked as it is after 5 s. One that is still blank after 15 s fails the visit, since there is
nothing to check.

An extreme value goes to the input whose name, label or placeholder holds the field's name. Inputs with a translated
label take the other fields in order, numbers in number inputs.

`waterline.open.ts` starts as a plain `page.goto`. An app with sign-in or seeded data does that there, from the visit's
`role`, `state` and `needs`. It is a Playwright fixture, so it can use the ones your tests already have:

```ts
import { test as base } from './fixtures';

export const test = base.extend<{ open: (s: Scenario) => Promise<Page> }>({
  open: async ({ signInAs }, use) => {
    await use(async (s) => {
      const page = await signInAs(s.role ?? 'customer', { viewport: s.viewport, locale: s.locale ?? undefined });
      await page.goto(s.path ?? s.url);
      return page;
    });
  },
});
```

[`examples/shop`](../examples/shop) is a complete example that CI runs.

#### Every section of a long page

The screenshots show the top of the page. When a page repeats a part that must be seen whole, such as a preview, name it:

```toml
[[verify.screen]]
url = "/product"
sections = { each = ".preview", below = "header" }   # CSS selectors; `below` is the bar that stays at the top, if any
```

Each visit to that screen then scrolls to every `.preview` and reports, with a screenshot of the place:

- one taller than the window below the bar: `.preview 2 of 3 (#pricing) is 1040 px tall, and 780 px show below header`
- one that runs off the side of the window, or that stays under the bar however far you scroll
- a selector that matches nothing

A list that scrolls inside a section counts with the height it has, not that of its content. The first 50 are checked, at
about 0.2 s each.

#### Labels that must be readable in full

An ellipsis or a line clamp is usually meant, so the checks leave it alone. Name the labels where it is not:

```toml
[[verify.screen]]
url = "/product"
readable = [".choice", ".status"]                     # CSS selectors
```

Each visit to that screen reports the ones cut short, in width or in height, with the language and the window:

```text
.choice 1 of 3, "Suggested exercise for next week", has 100 px of its width cut off (de, 320 x 844)
```

Labels you did not name stay quiet, and so do hidden ones and those that scroll. A selector that matches nothing is
reported.

### Run them with Maestro

`waterline --scenarios --maestro .maestro/waterline` writes one flow per phone or tablet visit. Waterline does not run them.

| File | |
| --- | --- |
| `waterline-<visit>.yaml` | One visit: opens the screen, types the extreme values, takes a screenshot before and after. Written again on every run. |
| `waterline.open.yaml` | Opens a visit from `LINK`, `SCREEN_PATH`, `ROLE` and `STATE`. Written once, then yours. |
| `waterline.type.yaml` | Types `VALUE` in `FIELD`. Written once, then yours: change it when the screen shows another name. |

The app id and link scheme come from `app.json`, or from `app_id` and `scheme` in `[verify]`. Without an id, pass one with
`-e APP_ID=...`. Maestro sets the language when it starts the device, not in a flow, so each flow is tagged with its device,
platforms and language:

```sh
maestro start-device --platform ios --device-locale de_DE
maestro test --include-tags phone .maestro/waterline
```

Without a scheme, or a `path` for a screen like `/post/[id]`, a flow has no link to open. Waterline warns, names the
setting in the flow, and tags the flow `needs-setup`; `--exclude-tags needs-setup` runs the others. A `waterline.open.yaml`
of your own that does not use `LINK` needs no scheme.

The screenshots are for a person or an agent to read. Maestro gives a flow no positions, so the layout checks of the
Playwright spec do not run on a device.

## Tests to run

`--tests` adds the test files that run the change, with a command to run them. It works with files, `--diff` and
`--review`; alone it checks the branch, as `--diff` does.

```text
Tests that run this change: 6 of 8 test files
  Direct: the test uses it itself: 2
    test/Button.test.tsx
  Integration: through other code, nearest first: 4
    test/Card.test.tsx  via src/components/ui/Card.tsx:Card
  Mocked: the test replaces it, so it cannot check it: 1
    test/CardMocked.test.tsx  mocks src/components/ui/Button.tsx:Button
  Reads source: the test reads the file as text, with no import: 1
    test/keys.test.ts  possible guard, reads src/components/ui/Button.tsx at line 2
  Run them:
    cd apps/app && npx vitest run test/Button.test.tsx test/Card.test.tsx ...
```

- **Direct**: the test file imports the change itself (through barrels at most), or the test file changed.
- **Integration**: the test reaches it through other code: a component, a hook, a test helper. Nearest first.
- **`only when showBadge`** after a test: every way to the change sits behind that branch, so the test runs the change
  only if it makes the branch hold.
- **Mocked**: every way from the test to the change passes through a module the test replaces with `vi.mock` or
  `jest.mock`. A mock whose factory spreads the real exports (`...(await importOriginal())`) replaces only the
  keys it lists. A mock with no factory, or a factory waterline cannot read, replaces the whole module.
- **Reads source**: the test reads the changed file as text (`readFileSync`, `readFile`, `createReadStream`,
  `Bun.file`) and writes its exact path: from the repo root, from the test's package, or relative to the test file. A
  source guard that checks a file still holds some pattern fails when it changes, though it imports nothing. The path
  and its line are the evidence. When the path is not an argument of the reader call on that line, as with a list of
  paths read in a loop, the test is a **possible guard**. A bare file name never matches. These tests are in the run
  command too.

A test file is `*.test.*`, `*.spec.*` or a file under `__tests__/`. With `--tests` the `ignore` globs that name tests or
specs are dropped, so test helpers are in the graph too; test files are never screens. Type-only imports do not run
code, so they do not count. Nor does an import of a whole module (`await import('./ui')`) count as running the type
aliases and interfaces in it: when only those change, the answer says to run the type check. The command runs the
direct and integration tests. A test that a `[system.run]` glob matches runs with that command, as in `--impact`; the
others get one line per package: `npx vitest run` or `npx jest`, from the nearest `package.json` that depends on one of
them. Text lists 20 tests per group; `--all` lists every one.

Not seen: other end-to-end tests that drive the app without importing it, mocks set in setup files, imports built at
runtime, and source reads of paths built at runtime (`join("src", name)`). Declare the tests that such code needs as
[required tests](#required-tests).

### Required tests

Some tests check a convention across the whole app: one reads every file under `app/` and fails on a build variable
that is not registered. No import and no written path ties it to the file you change. Say so with a rule in
`waterline.toml`, and `--tests` and `--impact` add the test when a change needs it:

```toml
[[guard]]
name = "Public build variables"
files = ["app/**/*.tsx"]
contains = ["process.env.EXPO_PUBLIC_"]
tests = ["test/settings.test.ts"]
```

```text
  Required by [[guard]] rules: 1
    test/settings.test.ts  rule "Public build variables"
      `process.env.EXPO_PUBLIC_` added app/index.tsx:3
  Run them:
    npx vitest run test/settings.test.ts
```

- A rule matches when a **changed line** of a file in `files` holds one of the texts in `contains`. Added and removed
  lines both count, so taking the pattern out, deleting the file or moving it requires the test too. A line you did
  not change never counts, even in a changed declaration. A removed line shows its number before the change.
- Files outside the graph count too, such as JSON or a script, and so do untracked files.
- When you name code instead of a diff (`waterline app/index.tsx:Home --tests`), that code is checked: the declaration,
  or the whole file. The rule then says `in`, not `added`.
- `contains` is plain text, matched as written, not a pattern. `files` takes globs, or a directory that ends in `/`.
  `tests` takes file paths. All four keys are required.
- A rule says which test must run, not that the test covers the change, so its tests are a group of their own and
  count in no other. A test in `tests` that does not exist is reported and left out of the command.

Waterline only reads the source text: it never loads environment values or runs a test.

### Playwright specs

A browser test opens a URL and imports none of the app, so it is in none of the groups above. When one may visit what a
change reaches, `--tests` and `--impact` suggest it apart, and never count it with the tests that run the change:

```text
  Playwright: 2 existing specs may visit it, not confirmed
    e2e/finish.spec.ts  configured: mapped to journey reader/Finish a book, step screen:/session
    e2e/session.spec.ts  inferred: opens /session at line 3
    a visit can stop at sign-in, or never show the changed part
    run: npx playwright test e2e/finish.spec.ts e2e/session.spec.ts
```

- **inferred**: the spec holds `goto("/session")`, and that URL opens a screen that draws the change on web. A
  full URL counts only on this machine (`http://localhost:3000/session`), and at the port of `baseURL` when the config
  gives one (see [below](#a-second-website-in-the-same-specs)). The URL and its line are the evidence.
  A spec that arrives by a click or a redirect counts when it checks the address, and the line says
  ``checks the address /\/cart$/ at line 5`` (see [below](#pages-a-spec-reaches-by-a-click)).
- **configured**: `waterline.toml` maps the spec to a route or journey the change reaches. Use it for a spec that arrives
  by clicks and checks no address, a helper, a login redirect or a URL kept in a variable.
- **confirmed** is a spec that imports the change. It is in the direct or integration group, and runs with Playwright, not
  vitest or jest.

```toml
[[playwright]]
spec = "e2e/finish.spec.ts"
routes = ["/session"]                  # screen URLs, as --review prints them
journeys = ["reader/Finish a book"]    # from waterline.journeys.json, by name or persona/name
```

A spec that a default run may leave out is listed apart, with the condition and the reason, and is not in the command:

```text
  Playwright, skipped: 1 spec that may visit it, no cover in a default run
    e2e/pictures.spec.ts  skipped when !process.env.PICTURES (line 2: PICTURES=1 makes them); inferred: opens /session at line 3
```

That holds for `test.skip` and `test.fixme` on the file, on a `describe` or on each test that makes the visit. Waterline
does not know whether the condition holds. A condition on the browser (`browserName`, `isMobile`), or on what a test
finds while it runs, is only a note on the spec, which stays in the command.

An entry needs `spec` and at least one route or journey. A spec, route or journey that is not there is listed as one to
fix. See [Journeys](#journeys) for the journeys file.

A spec is a `*.spec.*` or `*.test.*` file whose `test` comes from `@playwright/test`, directly or through fixture files.
Specs outside the `sources` are found by a `playwright.config.*` at the root, in a workspace package, or one directory
below either, in its `testDir`. The command is the `[system.run]` one that matches the spec, else `npx playwright test`,
run where the nearest `playwright.config.*` is, or the nearest `package.json` that depends on `@playwright/test`. With
neither, the specs are listed with no command. Hooks and `--brief` never show them.

A value in a template literal, as in ``goto(`/post/${id}`)``, opens the dynamic route (`/post/[id]`), and a leading
`${baseURL}` is left out.

Not seen: a URL in a variable (`goto(path)`), one joined with `+` or with a value inside a segment (`/post${query}`),
`goto` calls in helpers in another file, and screens a spec reaches by clicks without checking the address. Map those.

#### Pages a spec reaches by a click

`toHaveURL` and `waitForURL` say which page the spec is on, however it came there. Waterline reads a string, a glob
(`**/cart`), a template literal and a simple regular expression (`/\/cart$/`, `/\/post\/\d+/`, ``new RegExp(`/post/${id}$`)``).
The spec counts for the page only when the check fits one route of the app: `/\/orders/` fits `/orders` and `/orders/[id]`, so
end it with `$` to tell them apart. A `not.toHaveURL` never counts, and neither does `expect(page.url())`.

When no spec is seen to open a page, `--test-plan` adds the checks that may be on it:

```text
  No spec, flow or manual check found that opens 1 of 2 screens: /orders
    a click may: e2e/orders.spec.ts:5 checks the address /\/orders/, which fits /orders, /orders/[id]
    1 address check could not be read: e2e/help.spec.ts:9
```

A function, a variable or an expression with alternatives (`/cart|orders/`) is not read.

#### A second website in the same specs

One Playwright setup can test the app and, say, its docs site on another port. A `goto` or an address check whose URL starts
with another origin than the config's `baseURL` is left out. The origin can be a constant at the top of the spec, and a
value from the environment counts as its fallback, in the spec and in the config:

```ts
const DOCS = `http://127.0.0.1:${process.env.DOCS_PORT ?? 4001}`;   // baseURL is on port 4000
await expect(page).toHaveURL(`${DOCS}${prefix}/help`);              // not a page of the app
```

A constant that holds the `baseURL` itself is the app's. When the `baseURL` is not in the config, or can't be read, nothing is
left out for its port.

## Plan the tests

`waterline --test-plan` gives a test author the evidence for deciding what to test and where. It takes files,
`file:symbol` or `--diff`; alone it checks the branch. Name a symbol to plan before you change it.

```sh
waterline --test-plan lib/playlist.ts:moveTrack
```

```text
Test plan · 1 declaration

moveTrack  lib/playlist.ts:4
  Unit  plain code: call it
    :5  if to < 0 || to >= tracks.length  → returns tracks
         edge: to = 0, to = tracks.length
    :7  loop tracks: none, one, several
    :7  if t !== tracks[from]
    tested by test/playlist.test.ts
      :5  moveTrack > moves a track up
  Integration
    meets lib/store.ts:usePlayer  shared state: mocked by the 1 test looked at: test/playlist.test.ts

End to end
  runs on 1 screen: / (on an event)
```

Here the edges of the range and the empty list are worth a look, and no test runs `moveTrack` with the real store.

- **Unit or Component** lists the ways through the declaration: conditions, `switch` cases, loops, caught errors, defaults
  and `??`. `edge` is where an order comparison flips. Plain code can be called; a component or hook has to be drawn.
  With a diff, paths that no changed line is in are only counted. After `→ returns` is the value as written. One over 40 characters
  keeps its outside: `<Loading …>`, `a view`, `{ ok: false, error: … }`, `res.status(404).json(…)`.
- **decides when this callback runs** names a helper with its own conditions, as [below](#a-callback-handed-to-a-helper).
- **matched by position** is a list read with the index of another one, as [below](#two-lists-matched-by-position).
- **what this returns is saved by** names the code that [saves the data](#what-saves-the-data-a-function-returns) it returns.
- **Saves in 2 steps** is a function that can [stop with a part saved](#a-save-that-stops-halfway).
- **Waits on the device and is sent later** is a save that [arrives late or twice](#a-save-that-waits-for-a-connection).
- **Removes something** names what can [bring it back](#a-removal-that-comes-back).
- **Writes over what it may not have seen** is a save that [undoes another device's](#a-save-that-writes-over-another-devices).
- **Waits between reading and writing** is an answer that [may come too late](#an-answer-that-comes-too-late).
- **Same answer for different reasons** is a `false` that can also mean [a failed read](#a-no-that-hides-a-failure).
- **New answer** is a value that the change lets a function give, and that a caller [takes for an older one, or lets past a check](#a-no-that-is-new-to-the-callers).
- **Loads page by page** is a [download that starts over](#a-download-that-starts-over) when it breaks off.
- **Database** is a database object from the [migrations](#across-the-system---impact). The paths in SQL are not read, so
  none are listed, except where a function [returns without saving](#a-database-function-that-saves-nothing). The changed columns, policies, triggers, grants and later changes of a table are named with the table,
  as `with`, or as `changed only` when the table itself did not change. Its SQL tests are under **tested by**.
- **Data** is a JSON file. It has no paths: test what reads it.
- **tested by** names the cases (`it`, `test`) that use the declaration, also through a helper or a `beforeEach` in the
  same file. For an action of a store (`store.ts:useBag.add`), only the cases that name the action.
- **meets** lists what the declaration uses itself: [shared state](#config) (`hubs`), a context, an endpoint, the
  database, and code that a test mocks. It says which tests replace it with `vi.mock` or `jest.mock` and which leave it
  real. For the database and endpoints it lists the tests that use them directly instead.
- **reached by** lists the nearest tests that run it through other code, ten at most. `--all` looks at every test.
- **Same data** is for a change that saves. It lists the other code that saves the same table, keys of a store or key on
  the device, what deletes first, then, of more than five savers of a store, those that run without a tap (an effect, a
  job), and the code that reads it. It also names the savers that no test runs together with
  the change: each may be tested, and the pair not. `--all` lists them all, and
  [`--data`](#follow-one-piece-of-data---data) shows what starts each.

  ```text
  Same data
    table orders  sendOrder inserts
      deleted by  reopenOrder  lib/reopenOrder.ts:3  on /orders
      read by  useOrderReport  lib/orderQueries.ts:3  on /report
      no test runs sendOrder together with reopenOrder
  ```

- **End to end** lists the screens and the [Playwright specs](#playwright-specs) that may open them.
  `--scenarios` plans the visits. It also lists the [Maestro flows and manual checks](#maestro-flows-and-manual-checks)
  that open one, and the screens that nothing opens.

- **Before you rely on the tests** gives the [risk](#the-risk-level), and the npm packages the change uses that its
  tests mock:

  ```text
  Before you rely on the tests
    Risk: high
      lib/orders.ts:saveOrder  writes to the database (lib/orders.ts:5); all 3 tests that run it mock lib/client.ts:db
    Mocked packages
      @acme/db  used through lib/client.ts:db, mocked by all 3 tests looked at: test/orders.test.ts, test/cart.test.ts, +1 more
      replaced in the test setup, so no test looked at runs them: @acme/haptics
      mocked by some of the tests looked at: @acme/errors (1 of 3)
  ```

  Those tests run the change, but not its database call. A package counts when a changed declaration uses it, or one at
  most two steps from it. React, React Native and the router packages are left out: most tests of an app replace them.

  The test setup counts too. Waterline reads the nearest Vitest or Jest config: the mocks in its `setupFiles` (and
  `setupFilesAfterEnv`), an `alias` or `moduleNameMapper` entry that points one package at a file of the repo, and Jest's
  `__mocks__` folder next to the config. The config is read, not run, so a value it computes, a preset, a pattern that
  matches several packages and a config with another file name are not seen.

  It also lists what only a phone or tablet can show:

  ```text
    Check on a device
      gestures (react-native-gesture-handler)  components/TrackRow.tsx:TrackRow
  ```

  This is read from the packages a changed declaration uses, itself or through a function that wraps one, and from file
  names such as `Sheet.ios.tsx`. Waterline knows common packages for gestures, the camera, notifications, health data
  and so on. Name your own, or turn one off with `""`:

  ```toml
  [tests.device]
  "@acme/scanner" = "barcode scanner"
  "expo-sharing" = ""
  ```

  When a change is to the state or the options of a store that `persist` keeps on the device, or to a type it is made
  with, it says that copies of the old shape are still out there, and what Zustand does with one:

  ```text
    Old copies of this stay on devices
      store/moves.ts:useMoves  kept as 'waiting-moves' (AsyncStorage)  no version and no migrate, so an old copy is loaded as it is
  ```

  A change inside its actions alone says nothing here. So a new shape that only an action writes is not seen.
  A store that the change adds, or starts to keep on the device, has no old copies and is left out too.

  A new column that holds a list or a document (`jsonb`, `text[]`, `bytea`), in a table whose changes the app gets over
  Supabase Realtime, comes with the [limit of such a message](https://supabase.com/docs/guides/realtime/limits):

  ```text
    Sent in a realtime message
      orders.removed (jsonb)  heard at lib/live.ts:12
      Is it right when the value is large? Over 1 MB, Supabase leaves every value above 64 bytes out of the message
  ```

  It is read from `.on('postgres_changes', { table: 'orders' }, ...)` with the name written out. Not seen: a new table, a
  `text` column, and a message that the app or a trigger sends itself (`broadcast`).

  It does not say what to try. Large text, a small screen and a refused permission are good places to start.

Take each path at the lowest level that can, and a dependency one level up. A screen test is for what only a whole
flow can show.

Waterline does not write cases or say what the result should be. The source shows that `to < 0` returns early, not that
it should: take expected results from the requirement. A symbol that does not exist yet is not seen.

### A callback handed to a helper

A merge may hold no condition itself, because a helper decides when its callback runs:

```ts
export const mergeOrder = (mine, theirs) =>
  mergeById(mine, theirs, (m, t) => ({ ...m, count: m.count + t.count }));
```

The plan of `mergeOrder` then names the helper, with its conditions:

```text
    no condition of its own
    :2  mergeById decides when this callback runs (lib/merge.ts)
         :7  when byId.has(t.id)
```

So two tests are worth a look: an item that both sides have, and one that only one side has. It counts for a function of
the app that is called by its name with a function as an argument, and that calls this argument or hands it on. Hooks and packages are left out, and so
is a callback inside an object of options. The conditions of a helper that this one calls in turn are not followed.

### Two lists matched by position

`saved.lines.map((l, i) => ({ id: l.id, note: notes[i] }))` puts a note on whatever line is in the same place. When one of
the two lists comes in another order, or misses an item, the notes land on the wrong lines. The plan says where:

```text
    :5  notes is matched to saved.lines by position, not by id: test the same items in another order
```

- It counts in `map`, `forEach`, `filter`, `reduce` and the like, in `for (let i = 0; i < lines.length; i++)`, and in
  `for (const [i, line] of lines.entries())`.
- The items of the first list have to be seen as things of their own: their `id`, `_id` or `uuid` is read, or they are
  copied into a new object. In the second case it says `if the items have an id`.
- Left out: a list made from the other one in the same file, or both from the same list, a constant, a list the code
  fills itself, refs, a state without a setter, and code that compares the two at the index.
- A list from a call at the read (`getNotes()[i]`) is not seen. The order may well be sure to be the same: waterline does
  not know.

### What saves the data a function returns

A function that loads data can be right and tested, and what it returns still be saved wrong by other code:

```ts
export async function syncOrders() {
  const pages = [];
  for (let i = 0; i < 3; i++) pages[i] = await fetchOrders(i);
  await keepOrders(pages.flat());
}
```

The plan of `fetchOrders` then says where its rows end up:

```text
    what this returns is saved by lib/keep.ts:keepOrders:5, called from lib/sync.ts:syncOrders  to the database
```

So a test of the two together is worth a look. It counts what goes to the database, the device, a Zustand store, or out with
a request that sends something. Three are shown, and when there are more than five, as for a helper that makes ids, only their
number; `--all` lists them. A function that gets no more than an id of it (`logOrder(order.id)`) comes last, and its line starts with
"only an id of what this returns".

The data is followed through local names, lists and up to three calls. Code that gets it one call later is named when it
saves the data itself:

```text
    what this returns is saved four calls away, by lib/cart.ts:keepCart  not followed further
```

When a save was found nearer by, or there are more than five of these, only their number is shown. A save further away than
that is not found, and no line says so.

The data is not followed into a method of an object (`repo.keep(rows)`), a mutation (`mutate(rows)`) or a class. These do not count:

- a value that only decides something: `if (flag) save(1)`, `flag ? 1 : 2`, `rows.filter(isOpen)`, or `nearest(price)` when that function
  only looks something up with it
- what says which row to delete, or which query (`queryKey`)
- what a save or a request answers: `const { data } = await db.from('orders').insert(order).select()`, or
  `const serverId = await post(order)`. It does count for `post`, which gives it back

Hooks and components get no such line. Inferred from the source, not proven.

### A save that stops halfway

For a function that saves more than once, the plan lists the saves in the order they run, and what stays when a later one
fails:

```text
  Saves in 3 steps
    :12  insert orders
    :14  takeStock: update stock (lib/stock.ts:8)   if this fails, the insert into orders at :12 stays, unless :16 undoes it
    :16  delete orders   only after a failure
    :19  POST /api/receipt   if this fails, what :12 and :14 saved stays
```

The one to test is a failure of the second step or a later one. Waterline does not say whether what stays is a problem:
the next sync may repair it.

- A save counts as for the [risk level](#the-risk-level), also in a function that is called, at most two calls away.
  What such a function keeps on the device is left out: that is mostly a cache or a log. Saves on the device alone are
  not listed.
- Both sides of a condition are followed: a save in the `else` does not come after the one in the `if`. `if it ran` means
  that some way to this step skips the other one.
- A save once per item of a loop is listed even when it is the only one: what was saved for earlier items stays.
- When such a loop goes on after a failure, the plan says that `the later items are still sent`, with the line that lets
  it: a `continue`, a check that does not leave the loop, or a `catch` inside it. A result that nothing checks counts for
  Supabase calls and `fetch`, which give an error back. The test to write is then: the first of two items fails, and the
  second works. Nothing is said when the source does not show it, as in a `while`, or when a helper gets the error.
- The same goes for a loop that calls a function which saves: `the later items are still sent (sendOne returns after a
  failure, :12)`. When the function throws the error, the loop stops, unless it catches it. `may still be sent` means that
  it returns after some failures and throws after others, or that the loop has another way out after the call. A
  condition that only some failures meet, `if (!error || known.has(error.code))`, counts with both of its sides: when
  neither throws, the later items are still sent. When the
  function hands the error to something that waterline does not follow, the plan says that it is not clear.
- The saves of a transaction (`db.transaction(...)`, `prisma.$transaction(...)`, `BEGIN` to `COMMIT`) are one step. The ones in a
  `Promise.all` run at the same time: one can fail and the other stay.
- Code in a `catch`, or under `if (error)`, `if (error?.code === '23505')` and `if (!res.ok)`, runs
  `only after a failure`. When it saves to the same place as
  an earlier step, it is said to undo it. Whether it does so rightly is for the test to show.
- Not seen: a save started through a hook (`mutate()`), an action of a store, or a callback that is kept for later, as in
  `server.on('order', async () => ...)`. A handler is listed as a function of its own.

**Safe to run twice?**, under **Before you rely on the tests**, names the declarations that save over the network, also with a
single save. Such a save can succeed while its answer is lost, and the app then tries again.

### A save that waits for a connection

An app that works offline keeps a save on the device and sends it later. Such a save can arrive after someone else closed
or deleted the row, and it is sent twice when the first answer was lost. When a change is about data that a queue sends,
the plan names the queue under **Before you rely on the tests**:

```text
  Waits on the device and is sent later
    useOrderOutbox  sent by flushOrders (lib/flush.ts:3); saves orders  changed: closeOrder
    Is it right when it arrives after the row was closed, changed or deleted? When its answer is lost and it is sent again?
```

- A change counts when it saves a table that the queue also saves, is that table or a database function that saves it,
  sends for the queue, or puts something in it.
- A queue is a Zustand store that `persist` keeps, a key in AsyncStorage or MMKV, an object store in IndexedDB or a table
  in SQLite, that a function reads, sends and writes again. IndexedDB without `idb` or Dexie is only looked at when the
  change, or what it calls, is in a file that uses it. Something has to say what it is: its own name, the name of what it holds, or that of the function that
  sends from it. The words are `outbox`, `queue`, `pending`, `unsent`, `unsynced`, `dirty`, `offline`, `waiting`,
  `toSend` or `toSync`, and for a function also `flush`, `drain` and `resend`.
- A queue with another name can be named in `waterline.toml`. `--doctor` lists entries that name nothing:

  ```toml
  [verify]
  queues = [
    "src/box.ts:useOrderBox",             # a store
    "src/orders.ts:useOrders.finishes",   # one part of its state: a list, or a mark such as `sent`
    "AsyncStorage 'held-notes'",          # a key, as `--data` prints it
  ]
  ```

  Of a store with a part named here, only that part counts, whatever the store is called. Another part counts by its own name.
  Name the part when the store also keeps other things, such as copies of what the server has. With only the store named,
  a function that saves one of those copies counts as a sender too, and the one that sends what waits may not be looked for.

- Only what is sent from the queue counts. A function that adds a photo to a queue and then saves the order sends no
  order later.
- A screen or a hook that adds to the queue is left out: it does much else.
- For a queue that is named and has no sender that can be read off the code, what uses it is played (see below) to find
  what sends from it: also through `const box = useOrderBox.getState`, a hook that hands the save to a function, or an
  action of the store itself (`useOrderBox.send`).
- When that finds none either, the plan says so for a change to what uses the queue: `useOrderBox  what sends it was not
  found, so it is not followed from here`. Only for a queue that is named.
- Not seen: one that a class keeps, one whose sender is a hook when it is not named, or is a function that a hook gives
  back, and one that a package keeps, such as the paused mutations
  of React Query. What stays after a failed send is never clear for IndexedDB and SQLite.

#### What stays in the queue after a failed send

Under each queue, the plan says what happens to an item whose send fails, and which line does it:

```text
    useOrderOutbox  sent by flushOrders (lib/flush.ts:3); saves orders  changed: closeOrder
      after a failed send of items  no answer or server error: kept; refused: dropped when o.tries >= MAX, line 9
      when only the answer was lost, it is sent a second time (insert)
```

The function that sends is played through with three items, of which the second one fails, in three ways: no answer (no
connection, or the answer was lost), a server error (500 to 599), and a refusal (400 to 499, or an error of the
database). Nothing is run: the values are followed in the source, through the functions it calls, the actions of the
store, and the errors they throw or give back.

- `kept`: it is still in the queue afterwards, also when something in it was changed, such as the number of tries.
- `dropped`: it is gone, just like one that arrived. The line is where the queue is written without it. A condition is
  named when it depends on one (`when`, `unless`); `may be dropped` when it does and no single condition tells.
- `moved to`: it is put in another part of the same store, or under another key on the device.
- `the ones after it are dropped too`: they were not sent yet. A loop that stops at the first failure and writes back only
  that item does this.
- `the ones before it are sent again`: they arrived and stay in the queue, because it is only written at the end.
- `not clear`: the function gives the item or the queue to code that is not followed, such as a package. Or it is too long:
  how much is played of one function has a limit, so for one that sends many lists of a store the last ones may stay open.
  Each queue gets an answer or this line: read it as a question that is still open, not as one that went well.
- `not looked at: there are too many`: only the first three functions that send from a queue are played, and only eight
  queues beside those that the config names under `queues`, which come first and are all played.

An answer of `fetch` with an error status is no exception: code that does not look at `ok` or `status` goes on as if it was
sent. The same holds for a query of Supabase whose `error` is not read. An item that the database refuses because its row
is there already (`23505`) counts as arrived.

- A condition on something unknown, such as a setting, is taken both ways, but not in every combination with the others.
- Other calls are taken to go well: only the send fails. One that failed is not followed to the next time the function
  runs, so an item that is kept but never picked again is `kept`.
- What is empty when the app starts (`user: null` in a store, `let token = null`) is not known, since it gets its value while
  the app runs. The other lists of the store are taken to hold the same items: `orders.find((o) => o.id === id)` for an id
  that waits finds one. An item that waits may have no `remoteId` yet.
- Of each function the first three sends are played.

#### What takes items out without sending them

A sign-out that clears the device loses what was still waiting. Under each queue, the plan names it:

```text
      emptied without sending by clearOutbox (lib/outbox.ts:12), called by signOut
      one taken out without sending by removeOrder (lib/outbox.ts:9), called by OrderRow
```

- It is found the way `--data` tells what a save does to a list. A change to code that empties a queue counts as a change
  about that queue.
- Left out: the code that sends, what only that code calls, and code that takes one out and also sends something. A
  function that empties it and only then starts the send is named, since nothing is left to send:
  `if (user !== last) clearOutbox(); await flushOrders()`.
- Not seen: `AsyncStorage.clear()`, and a limit that drops the oldest ones (`list.slice(-50)`).

### A removal that comes back

A line that one device deletes is still on another one, which may save its own copy and bring the line back. Undo saves it
again too. When a change removes something, the plan names the code that can bring it back, under **Before you rely on
the tests**:

```text
  Removes something
    table lines  by removeLine
      put back by undoRemove (lib/undo.ts:2)
      added by addLine (lib/orders.ts:3), importLines (lib/import.ts:9)
    Does it stay removed when another device still has it and saves? When it is undone, does it come back everywhere?
```

- A change removes something when it deletes from a table, when its name says so (`removeLine`, `archiveOrder`) and it
  updates a table or a store that `persist` keeps, or when it adds a column that records it (`deleted_at`,
  `removed_lines`). For a column, every save of the table is listed.
- A function that deletes rows and adds the new ones only replaces a list, and is left out. So is a table that only the
  database itself deletes from and adds to.
- `put back by` is code named after it (`undo`, `restore`, `unarchive`) that saves to the same place, at most two calls
  away. Undo is only asked about when something in the app has that name.
- Not seen: a removal under another name, such as `update({ hidden: true })` in `saveLine`.

### A save that writes over another device's

A device saves the list it has. When another one added a line since, that list lacks it, and a save that deletes what its
list lacks deletes the new line. A test with one device cannot show it. The plan says it of the save itself, and of a
function whose [result such a save gets](#what-saves-the-data-a-function-returns):

```text
  Writes over what it may not have seen
    lib/orders.ts:saveLines:4  deletes the rows of lines that its list lacks
    test: add one on another device, then save here
```

- Three kinds: it deletes the rows that are not in its list (`not('id', 'in', ...)`, `notInArray`, `notIn`, or
  `old.filter((l) => !ids.has(l.id))`), it deletes the old rows of a table and adds its own, or it sets a whole list or
  document in one column (`json`, `jsonb`, an array).
- The new rows may go in first, and through a function that it calls, when the old ones are then deleted by the ids that
  it read before.
- Supabase, Prisma and Drizzle calls are read, and database functions that are handed a list or a document.
- Left out: a delete by `id`, and one that also compares a version or a time (`version`, `updated_at`), since it finds out
  that another save came first.
- Not seen: rows that are chosen in one function and deleted by id in another, and loaded data that replaces what a store
  on the device holds.

### An answer that comes too late

A function takes the id of the open cart from a store, asks the server for its guests, and puts the answer into the same
store. Close the cart while the answer is out, and the guests of the closed cart are back. In the same way a profile
returns after a sign-out, and a reply lands in the chat that was opened since. The plan names the read, the wait and the
write, and the code that changes the value, which is the other half of the test:

```text
  Waits between reading and writing
    :4  reads cartId of useCart, :6 waits, :8 writes guests of useCart; cartId is not read again after the wait
      test: let close (src/store/cart.ts:7) clear it while the answer is out
```

- It is about Zustand stores: a value from `useCart.getState()`, or from `get()` in an action, that the awaited code is given (also
  with `.then(...)`), and an answer that `setState`, `set` or an action of the same store then saves.
- Said when other code clears that value: sets it to `null` or an empty text or list, or puts the store back to its start
  (`initialState`). Where nothing clears it, only when it is the one thing the app is at, such as `cartId`, `activeTab`,
  `selectedFile`, `session` or `user`, and other code changes it.
- Left out when the function looks again after the last wait: it reads the value from the store, compares it, or asks
  something else that tells (`cancelled`, `signal.aborted`, a counter outside of the function). Also when the updater or the action
  compares the value: `setState((s) => (s.cartId === cartId ? { guests } : s))`.
- Left out as well: an answer saved with what it was asked for (`{ [cartId]: guests }`, `setGuests(cartId, guests)`), one that only
  changes items that are there (`s.rows.map(...)`), a request that takes a `signal`, settings, drafts, and a value that
  only does the asking (`client` in `client.list()`).
- With a diff, only functions that a changed line is in.
- Not seen: a value and an answer in two different stores, such as the signed-in account; a value that a component took
  with the hook, or that is an argument of the function; an answer that another function saves. Names such as
  `settings` or `draft` decide some of the above, so a line can be missing, or be about a value that does not matter.

### A download that starts over

A loop that loads page after page, and keeps nothing until the last one, starts again from the first page when it breaks
off:

```text
  Loads page by page
    :9  nothing is kept until :17, so a failure on a later page starts again from the first
```

The one to test is a failure on the second page or a later one, and then another try. On a slow connection, a long
download may never reach its end. Waterline does not know how many pages there are: for two short ones it does not matter.

- It is said when the place (`from`, `page`, `cursor`) starts from a constant, the loop moves it on, and the pages go into
  a list, `Map` or object of the same function. `:17` is the first line that uses them.
- Nothing is said when something in the loop gets a page or the place and may keep it (`setOrders(all)`,
  `await savePage(rows)`, `AsyncStorage.setItem('from', ...)`), or when the function it loads with saves. Nor when a failure ends the
  loop as the last page does (`if (error || !data.length) break`), or when a `catch` or `finally` uses the pages.
- Not seen: a function that calls itself for the next page.

### An item that is left out

A loop that saves something for each item, and goes on to the next one when it could not read what it needs:

```text
  Skips an item
    :5  left out without a word when the read at :4 fails, as if there were nothing to do
    :8  left out without a word when :6 gives nothing, also when that read failed: nothing looks at its error
```

The first is `if (error || !owner) continue;`. In the second, `const { data } = await db.from('reminders').select()` leaves
out the error, and `if (!data) continue;` treats a failed read as one that found nothing. The one to test is a read that
fails for one item: is it tried again later, or does someone hear of it?

- Said only when the loop saves something after it, and when the condition is about the read. An item that is skipped for
  what it is (`if (o.sent) continue`) gets no line, nor does a skip that logs or counts it.
- Not seen: a read that throws, and a `catch` that goes on to the next item.

### A merge that mixes two things

`swapProduct` gives an order line another `productId`, and the line keeps its `id`. A merge of two phones finds the copies of
a line by `id`, takes `productId` from one and adds the counts of both, so the count of the old product lands under the new
one. For such a change the plan names the merge:

```text
  Changes productId, keeps id  :7
    lib/sync.ts:mergeCarts:12  matches by id, takes productId from one copy and count from both
    test: change productId in one copy and count in the other, then merge
```

Almost every edit keeps the id, so this is said only when all of these hold:

- The field names another thing: `productId`, `product_id`. An empty value, the item's own `remoteId`, and a new id for the
  same thing everywhere (`l.productId === from ? { ...l, productId: to } : l`) do not count.
- The merge makes one value of another field from both copies: a sum, a joined list, a call that is given both. `a.count ??
  b.count` takes one of them and does not count.
- The merge does not compare such a field between the copies. `if (a.productId !== b.productId) return b` is the usual fix.
- Both work on the same list: its items have the same type, or it has the same name in a Zustand store that both write to.

The merge can be in a helper that gets a callback (`mergeById(mine, theirs, (a, b) => ...)`), in this file or another one.
Not seen: a change through a general setter (`update(id, { productId })`), and lists that are only in the state of a component
or in a table.

### A "no" that hides a failure

`ensureAgreed()` gives `false` when the person said no, and also when the answer could not be read. Code that deletes
something on that `false` then does so after a lost connection. The types and the tests accept it:

```text
Same answer for different reasons
  ensureAgreed answers false when readAgreed failed (:11), when !(await askPerson()) (:14) and when saving to agreements failed (:16)  lib/newsletter.ts
    subscribe acts on that false: offers deleteOffers  lib/offers.ts:10
    sendAll through canSend acts on that false: empties useOrders  lib/offers.ts:17
    remind goes on with: insert reminders  lib/offers.ts:22
    test: let it fail (readAgreed), then check that nothing is deleted, cleared or signed out
```

It is listed for an async function or a hook that the change touches, and for one that the touched code calls. The value is
`false`, `null` or `undefined`. A failure is a `catch`, or an `if` on the error of a call or on `!res.ok`.

- **acts on that** is a caller that deletes, clears or signs out. They come first.
- **goes on with** is softer: it saves, sends or asks the person. That is often on purpose, as with `if (found) return found;
  await create()`. A caller that compares with `=== false` or `=== true` is listed here too. When the change is only in the
  caller, this shows when a changed line has the call or what it does.

Nothing is said when no caller does one of these, when it tells the two apart (`ok === null`), or when the `catch` throws
again or gives a value of its own.

Calls are followed through imports, and through at most two functions that hand the answer on. Not seen: methods
(`cache.get()`), a list that is empty after a failure, a variable that the `catch` sets, and what a failure means when the code
asks for a certain error (`error.code === '23505'`).

### A "no" that is new to the callers

`useAgreed()` gave `true`, `false` or `undefined` while it loads. A change lets it also give `null` for a read that failed. A
hook that nobody touched checks `undefined` and then `!agreed`, so it takes `null` for `false`. TypeScript accepts it:

```text
New answer
  useAgreed can now also answer null  lib/newsletter.ts:20
    useOfferCleanup takes null for false (!agreed, :8): empties useOrders  lib/useOfferCleanup.ts:8
    test: let it answer null, then check that nothing is deleted, cleared or signed out
```

Another caller only waits for the answer with `agreed !== undefined`, and something else decides what it then does. `null` gets
past that check, so the line names the check:

```text
    useOfferCleanup: null gets past agreed !== undefined (:8), which waits for an answer, and then: empties useOrders  lib/useOfferCleanup.ts:11
```

The check may be one part of a condition: with `!user || agreed !== undefined`, a guest has nothing to wait for. Said only with
something that is deleted, cleared or signed out behind it. A store is also cleared with a constant that is `[]`, `{}`, `null`
or `''` (`NO_ORDERS`), from the same file or another one. Whether the other condition (`!may`) holds
for `null` is not read, so it may be fine.

This needs the change itself: `--diff`, or `--test-plan` alone on a branch. What a function gives is read from its type, or
without one from what it returns and what a `useState` in it is set to.

A caller that the change touches too comes after the others, marked `(changed too, and doesn't ask for null)`. It is left out
when it now asks for the value (`== null`, `=== null`, `=== false`, `??`), or when the call itself is new.

Nothing is said of a caller that has a branch for the new value, that compares with `=== true` or `=== false`, or that does
nothing that matters: the same list as [above](#a-no-that-hides-a-failure). A function that never said "no" before is left
out, as TypeScript then points at the callers. Not seen: a new value of a field in an object, and a type with a name
(`type Agreed = boolean | null`).

### A database function that saves nothing

A database function that returns before its first save looks like success to the code that calls it. For a `plpgsql`
function that saves, the plan lists those returns, on the function and on each call of it (`.rpc('pay_order')`):

```text
  Saves
    :4  call pay_order   returns without saving when v.closed_at is not null (supabase/migrations/2_pay.sql:7)
```

It may be right: the order was paid already. The one to test is a call with something new to save in that state.

Listed are the returns that nothing in the source explains. The others are only counted, and `--all` lists them with the reason:

```text
    3 more returns without saving: 1 tells the caller, 1 done already, 1 given nothing (--all lists them)
```

- `tells the caller`: the answer is `false`, `0` or a text, or it has an error or a reason in it.
- `done already`: the row that the function would add was found, or the column that it sets has that value. This has to hold for
  every save that the return skips: an order that was closed already does not explain why a new line for it was not added.
  A row found by the `id` that the function would give it explains them all: the same call ran before.
- `given nothing`: an empty list, or a parameter that is `null`.

- A return counts under a condition (`if`, `case`, or an `exception` handler, which takes back what its block saved), when
  nothing was saved on the way to it. A `raise` does not count: the caller sees an error.
- When the function hands over to another one (`return pay_order_locked(...)`), the returns of that one count too, at most
  two calls away.
- Not listed: overloaded and trigger functions, functions in plain `sql`, and what comes after an `execute`.

### The risk level

The level is a rule over facts in the source, printed with its reasons. It is not a forecast. Each changed declaration
is judged alone, and the plan gives the worst one:

| | No test gap | Test gap |
| --- | --- | --- |
| It saves, sends or deletes data | medium | high |
| It reaches far | medium | high |
| Neither | low | medium |

Low means that the rule found none of these signs, not that the change is safe: `Risk: low (no save, wide reach or test
gap found)`. A wrong condition in a function that saves nothing itself can still lose data further on.

- **Saves data**: a database write (`.from('orders').insert(...)`, `db.update(...)`, an SQL string), a request that
  sends something (`method: 'POST'`), or a write to storage on the device, in the changed function or at most two
  calls from it. A database function counts when its SQL in the [migrations](#across-the-system---impact)
  writes, itself or through another function that it calls. When the source does not say, the reason says "may".
- **Reaches far**: it is a store (in `hubs`), it uses or is the database or an endpoint, a shared layout draws it, or it
  is drawn on more than 10 screens.
- **Test gap**: no test runs it, or every test that does mocks what it saves through, a store, context or endpoint it
  uses, or a package it uses itself. A mocked child component, constant or router is no gap,
  nor is a package that the test setup replaces for every test. Every test counts here, not
  only the nearest.

With a diff, only the changed functions of a declaration count: a change in one handler of a screen is not risky
because another handler saves. An added, changed or removed comment does not count either; a line of code that became
a comment does. Playwright specs and
Maestro flows are not counted as tests that run the change, as neither is known to reach it.

### Maestro flows and manual checks

Under **End to end**, the plan lists what else opens the screens a change reaches, and which screens nothing opens:

```text
  Maestro: 1 existing flow may visit it, not confirmed
    .maestro/pay.yaml  inferred: opens shop:///pay at line 3
  Manual checks: 1 row names a screen it reaches
    docs/qa.tsv:4  Receipt · /receipt · the total is right
  No spec, flow or manual check found that opens 2 of 5 screens: /refund, /history
```

For a large change, the last line is the one to read first.

- **Maestro** flows are read from `.maestro/`, at the root and in the app. `openLink` counts for a screen drawn on iOS or
  Android. `runFlow` is followed, with the variables it passes, and a flow that another one runs is listed with that one.
  A variable that is not known, as in `shop:///post/${ID}`, opens the dynamic route. The link's scheme must be the app's:
  `scheme` in `[verify]`, else the one in `app.json`. When neither gives one, any scheme but `http` counts.
- **Manual checks** are text files you name, with one check per line, such as a TSV, a CSV or a Markdown table. A row is
  listed when it holds the path of a reached screen (`/receipt`, `/post/7`, `/post/[id]`) or the app's link to it.
- A Playwright spec that is skipped does not open a screen. One mapped in `[[playwright]]` opens the routes and the
  screens of the journeys it is mapped to.

```toml
[tests]
maestro = ["e2e/phone"]        # in place of .maestro/
manual = ["docs/qa.tsv"]
```

Not seen: screens a flow or a spec reaches by taps, the URLs a [Playwright spec](#playwright-specs) keeps in a variable, and rows that name a screen in words only. So a screen on the last
line may still be visited: it is a place to look, not proof of a gap.

### Which paths the tests take

From the source alone, Waterline can say that a test reaches a declaration, not which paths it takes. A coverage report
can. Pass `coverage-final.json`, which Jest writes by default:

```sh
npx vitest run --coverage --coverage.reporter=json      # or: npx jest --coverage
waterline --test-plan --coverage coverage/coverage-final.json
```

```text
    :5  if to < 0 || to >= tracks.length  → returns tracks  ✗ never: holds
    :7  loop tracks: none, one, several  ✓ entered
```

Every run kept `to` in range, so no test takes the early return. `✗ not run` means no test took the path at
all. Repeat `--coverage` for several packages. A file you changed after the report is listed and not marked: run the
tests again first. Coverage says that a path ran, not that a test checked the result.

### Give the agent a test-writing rule

Paste this into your app's `AGENTS.md` or `CLAUDE.md`. It works best when one agent writes the tests and another the
code.

> Before writing tests, run `waterline --test-plan --json` on the branch, or `waterline --test-plan FILE:SYMBOL --json`
> before the code is changed.
>
> 1. Write down what the requirement says should happen, before reading the implementation. Take every expected result
>    from there. If the requirement does not say, ask; do not copy what the code does now.
> 2. Pick cases from the requirement first, then use `paths` to find what it left out: each side of a condition, the
>    value on an edge, nothing in the list, a failure. Skip a path that makes no difference to a user or a caller.
> 3. Put each case at the lowest level that would fail if the behaviour broke: `level` for a path, an integration test
>    for something in `meets`, a screen test only for a flow no smaller test can show.
> 4. Read `cases` first and extend a test that exists. Do not repeat a case at a higher level.
> 5. When `meets` has a dependency in `mocked` and nothing in `unmocked`, add one test that keeps it real. The same goes for
>    a package in `mocked_packages` with nothing in `unmocked`, where a test can run it.
> 6. For each case, write its preconditions, action, expected result, test file and why it matters. Then write the test,
>    and see it fail for the right reason: before the change, or with the behaviour broken on purpose.
> 7. Run the tests with coverage and pass the report with `--coverage`. A path that never ran is a question, not a
>    target: test it, or say why not.

## Across the system: `--impact`

`--impact` answers one question for any starting point, whether it is a component, an endpoint, a webhook, a scheduled
job, a database function, a table or a column: **if I change this, what could break, who would notice, and how can I
verify it?** It also lists what the change depends on, the other direction.

```sh
waterline --impact db:courier_unlink_account      # a database function
waterline --impact "db:table courier_links"       # a table (also db:view, db:job, db:policy, db:trigger)
waterline --impact db:profiles.display_name       # a column
waterline --impact entry:courier-webhook          # an endpoint, webhook or worker by name
waterline --impact lib/courier.ts:courierStatus   # code, as everywhere else
waterline --impact --diff                         # the branch, migrations included
```

```text
Impact · db:courier_unlink_account

What could break: 1 entry points (1 confirmed, 0 inferred)
  webhooks: 1
    courier-webhook  confirmed
      why: supabase/functions/courier-webhook/index.ts  >  supabase/migrations/20260101000000_init.sql:27 courier_unlink_account()

Who would notice
  webhook courier-webhook: The courier, when an account disconnects

How to verify
  tests: 1 of 3 test files reach it
    supabase/tests/courier.sql  confirmed
    run: sh scripts/sql_test.sh supabase/tests/courier.sql
  by hand:
    send courier-webhook a test event

What it depends on
  courier_unlink()  supabase/migrations/20260101000000_init.sql:21  confirmed
  table courier_links  supabase/migrations/20260101000000_init.sql:8  confirmed
  courier_links.account_id  supabase/migrations/20260101000000_init.sql:10  inferred
```

With no `[system]` in `waterline.toml`, `--impact` finds the server code by its layout (see
[Detected without config](#detected-without-config)), so it works in a repo that was never set up.

For a table or a column, each entry point says what it does with it, since the two need a different check:

```text
  screens: 2
    /orders  confirmed  reads it
    /cart  confirmed  saves to it
```

Opening a screen shows what it reads. What it saves needs the action that saves it. A save runs the table's triggers and
its policies for that kind of save; a read runs neither, so a screen that only reads `orders` is not listed for what a
trigger on `orders` changes. A query kept in a variable (`const q = db.from('orders')`) counts as both.

A delete goes on through foreign keys: with `on delete cascade` it also deletes the rows that point at it, and with
`on delete set null` it updates them, table by table, and their triggers run. This starts at `auth.users` too, which no
migration makes: `delete from auth.users` in SQL, or `auth.admin.deleteUser(id)` in code.

A React context goes the other way: its provider often sits in a layout around every screen, but only some of them use the
value. For a change to such a provider, or to a function it calls, `--impact` names them, and so does the review under
"Not covered by these screens":

```text
Who uses the context value it gives (inferred)
  Orders  from lib/orders.tsx:OrdersProvider
    used on /cart, /orders
```

A provider with a fixed value (`value={true}`) is left out, and so is one that a screen draws itself: that screen is
listed anyway. A context made by a helper of a library, not by `createContext`, is not seen.

A store takes data to other screens too: `pull()` loads the orders on one screen, puts them in a store, and another
screen shows the store. For a change to a table or to code that loads, `--impact` names the stores that get its value:

```text
Who shows what it puts in a store (inferred)
  useBag: orders  from lib/pull.ts:pull
    shown on /orders
```

The value is followed from the call to the key it is written to, through local names, lists it is put in first
(`pages[i] = rows`, `all.push(...rows)`), `.then(...)`, an action of the store
(`setOrders(rows)`) and functions that give it back, three calls away at most. What is only written after the call
(`await loadOrders(); setState({ ready: true })`) is left out. A function that is called with the value (`keep(rows)`) is
read from the parameter that gets it, and is one more call away.

The device takes data to other screens as well: one screen saves a text under a key, and another one reads that key.
For a change that saves to AsyncStorage, SecureStore, `localStorage`, `sessionStorage`, an object store in IndexedDB or a
table in SQLite, itself or in functions it calls, `--impact` names the screens that read the key:

```text
What it keeps on the device (inferred)
  AsyncStorage 'draft'  in lib/save.ts:6
    read on /edit, /orders
```

A key is followed to its constant, and through functions of your own that take it (`keep('draft', value)`). A key with a
part that is only known at runtime (`draft:${id}`) is "if the key matches". One that starts with such a part is left
out, and so is MMKV. A store that a library writes to the device by itself (`persist`) is not in this list either:
[`--data`](#follow-one-piece-of-data---data) marks it.

An object store or a table goes by its name (`IndexedDB 'outbox'`, `SQLite 'outbox'`). IndexedDB is read on its own
(`tx.objectStore('outbox').put(order)`), through `idb` (`db.put('outbox', order)`, for a store that the app creates) and
through Dexie (`db.outbox.add(order)`, for a table that the app names in `stores({ ... })`); the last two when the name of the
database has `db`, `database` or `dexie` in it. SQLite is read from the text of the statements that `expo-sqlite` and the like get.
An object store that is handed to a function (`run('outbox', (store) => store.put(order))`) counts as saved or read by the
mode of its transaction, when that is written there.

An address takes data too, and the types rarely tell when the two sides use another name. For a change that goes to a
screen with parameters, itself or in functions it calls, `--impact` names what it passes and who reads it there:

```text
What it passes to screens (inferred)
  /orders/[id]: from, id  in lib/open.ts:4
    read by Order  app/orders/[id].tsx:5
    nothing found there that reads from
```

It reads `{ pathname, params }`, `{ pathname, query }`, `/orders/${id}?from=home`, and the names in the address of the
screen. On the screen it reads `useLocalSearchParams`, `useGlobalSearchParams`, `useSearchParams`, `useParams` and
`useRoute`, in the code that the screen uses up to four steps away. The last line is left out when a reader takes all
of them (`show(params)`), or when no reader was found. Parameters that a Next page gets as a prop are not read.

A save also changes what other screens show, through the query cache. For a change that refreshes queries, itself or in
functions it calls, `--impact` names the screens that read them:

```text
What it refreshes in the query cache (inferred)
  ['orders']  in lib/save.ts:12
    shown on /orders, /account
```

This covers React Query (`invalidateQueries`, `refetchQueries`, `resetQueries`, `removeQueries`, `setQueryData`,
`setQueriesData`) and SWR (`mutate`). Keys are followed through constants, key factories, `queryOptions`, loops over a
list and helpers of your own, and matched as the library does: `['orders']` refreshes `['orders', id]` too. A screen
with `(if the key matches)` reads a key that is only known when the app runs. A refresh that picks its queries with a
`predicate`, and a query whose key could not be read, are listed as unknown.

Entry points are the app's screens plus what `[system]` adds: endpoints, webhooks and workers (files that match
`[[system.entry]]`), and the jobs that the migrations schedule with `cron.schedule`. Code tests are always in the graph
with `--impact`, as with `--tests`, beside the SQL tests in `sql_tests`. An SQL test runs in the database, so it is
listed for a change to the database only, not for a change to an endpoint that a function it calls sends a request to.

A shared layout has no URL, so it is not an entry point, but a break in it shows on every screen it wraps. The layouts a
change reaches are listed under `layouts:`, apart from the screens that reach the change themselves, each with the
screens it wraps and one of them to open.

Every answer says how sure it is:

- **confirmed**: every link on the way is an import, a call by its exact name (`.rpc('save_order')`,
  `.functions.invoke('courier')`, `perform public.courier_unlink(...)`), or a statement that names its object.
- **inferred**: some link was found by name only: a column named in a `select('id, name')` string or a function body,
  a name in dynamic SQL, an edge function URL in a string, a trigger that runs on some saves only (`update of total`,
  `when (...)`), an index.
- **through shared state**: the entry point reaches it only through a value in a `hubs` file, such as a store. Counted, and listed
  with `--all`. The same holds for what the change depends on: using one value of a store is not depending on all the
  store reaches. A change to the store itself depends on what it reaches.
  A function in a `hubs` file is not state: when every call of it uses the change (`undo` calls `apply`), its callers
  count as confirmed. An action inside a store, or one of several in an object a hook returns, stays here.
- **types only**: only type imports reach it, the generated database types for one. A type check covers it.
- **unknown**: a call the readers could not follow: `.rpc(name)` or `.from(table).select()` with a name only known at
  runtime, a function no migration defines, `execute format(...)`, an HTTP call to a URL read from a secret. Unknowns
  near the change are listed as missing evidence. They never count as a break.

Tests are judged the same way. A code test is walked from its own code without the modules it mocks (`vi.mock`,
`jest.mock`, as `--tests` sorts them): a test that reaches the change only through a mock never runs it, so it is
listed apart (`mocked`) and left out of the run, while a test that mocks something else and still reaches the change
keeps that way as evidence. A dynamic `import()` (a mock factory's `await import('pkg')`) loads a whole module for
other code to use, so a test that reaches the change only over one is inferred and ranked after the tests that import
it.

A test is **conditional** when every sure way to the change sits behind a branch, such as
`showBadge ? <Badge/> : null`: it runs the change only if it makes the branch hold, and the source does not say that it
does. The branch and its line are listed under the test, which stays in the run. One way free of branches makes it
confirmed.

The name does not have to be written in the call. `.from(ORDERS)`, `.from(TABLES.orders)` and `.rpc(Fn.Save)` are
followed to the constant, the object or the enum, across files. In `const call = (name) => db.rpc(name)` the function
reaches nothing itself: `call('list_orders')` counts as a call of `list_orders` in the code that writes it, through
three such functions at most. A choice between two names links both as inferred.

A select reads the tables it joins: `.from('orders').select('id, lines(price), buyer:people(name)')` reads `lines` and
`people` too, with the columns named there. The select may be a constant, or have one in it. A live channel,
`.on('postgres_changes', { table: 'orders' }, reload)`, counts as a read of its table.

A `.rpc('f', { p_id, p_day })` call runs the overload whose parameter names fit its argument names (parameters with a
default may be left out), the way PostgREST picks one. When one overload fits, the link is confirmed. When several
fit, none does, or the arguments are a variable or a spread, every candidate is linked as inferred and the call is
listed under unknown.

Who would notice: people on a screen (with the roles of the row-level security policies on the way, when there are
some), an endpoint's callers in the code, a webhook's `who`, and for a job, that no one sees it run.

### Follow one piece of data: `--data`

`--impact` starts from a change. `--data` starts from the data: who saves it, what starts that save, and which screens
show it. The data is a table, a store (Zustand), a context, a key of the query cache (React Query, SWR) or a key on
the device (AsyncStorage, SecureStore, `localStorage`, `sessionStorage`, IndexedDB, SQLite).

```sh
waterline --data                                  # everything the app keeps, with how many save and read it
waterline --data orders                           # each table, store and query key of that name
waterline --data db:orders                        # the table alone
waterline --data store/cart.ts:useCart            # a store
waterline --data "['orders', 'open']"             # a key, as the list prints it
waterline --data "AsyncStorage 'draft'"           # a key on the device; `draft` finds it too
waterline --data waiting-moves                    # a store, by the name `persist` keeps it under
```

```text
table orders  supabase/migrations/001.sql:2
  Saved by 3 declarations
    reopenOrder  deletes  lib/orders.ts:3
      started by  Pressable "Reopen"  app/orders.tsx:6  on /orders
    sendOrder  inserts  lib/orders.ts:2
      started by  Button "Send"  app/new.tsx:5  on /new
    close_day()  updates  supabase/migrations/001.sql:3
      started by  job nightly  supabase/migrations/001.sql:5
  Read by 1 declaration
    Orders  app/orders.tsx:4  on /orders
```

A save is followed up through functions, hooks, mutations, store actions, database functions, triggers and cascading
deletes, to the control whose handler makes it. A prop other than a press is named (`Sheet "Log" onDone`). What starts a
save without a control is an effect ("when Stats opens"), an entry point, or code that runs when its file loads. "No
control found" is a component that uses the save in a way waterline can't read, such as a prop that is not called
`on...`. A label comes from the text of the control, or from the locale file of `[surfaces]`.

In the list, "nothing found that reads it" is worth a look: a query key that saves refresh and no query has, or a table
that is written and never read. It can also mean a name that is put together at run time, or a save that gives the row
back (`returning`), which does not count as a read. "Only inside the database" is a table that no code reads, but a
function, a trigger or a policy does, such as a lock that is checked before a save.

A store is read by a hook (`useCart((s) => s.items)`), or once by code that calls `getState()`, which is marked "once,
when it runs". Code that only takes an action from the store does not count as a reader.

For a list in a store or under a key on the device, it says what each save does to it:

```text
store useOutbox  store/outbox.ts:3
  Saved by 3 declarations
    signOut  empties items  lib/auth.ts:8
    OrderForm  adds items  app/new.tsx:4
    OrderRow  changes, removes items  components/OrderRow.tsx:6
```

- The action or the function is followed through the source with three items in the list; nothing is run. One that takes
  out old items, or those of one user, `removes`; `empties` is said when all go, whatever they are.
- With several lists in a store, each has its own words: `addBook  adds books; adds, removes steps`, where Undo takes back
  a step and no book.
- `adds, changes` is a save that puts one in place of the old one: `[...items.filter((o) => o.row !== item.row), item]`.
- `writes` is the rest: other data in its place, something that is no list, or code that could not be followed.
- For a key on the device, a function that saves through another one is listed too: `addOrder` adds, through
  `writeOrders(list)`. What a component does with a key on a press is not followed.
- Not seen: a limit that drops the oldest ones (`list.slice(-50)`), and `AsyncStorage.clear()`.

A store that `persist` keeps on the device says so, in the list and on its own:

```text
Stores  1
  useMoves  saved by 2, read by 3, kept on the device as 'waiting-moves' (AsyncStorage)
```

The name and the storage are followed through constants, functions and a wrapper of your own around `persist`. A storage
that your app wrote itself (`{ getItem, setItem }`, a class, a function that makes one, also from what it is given:
`overShelf(browserShelf())`) is followed to where its `setItem` writes: `(IndexedDB or localStorage)`. What it only reads or clears, such as an old copy that it moves over, does not count.
It knows IndexedDB (also through `idb`, `idb-keyval` and Dexie), MMKV, SQLite, localForage and the storages above. Any
other storage keeps the name your code gives it.

### Where a private field leaves: `[[private]]`

Some fields should not go just anywhere: a birthday in a log, a gift note in an error report. Name them in `waterline.toml`,
and `--data giftNote` shows each place where the code lets one leave the device:

```toml
[[private]]
fields = ["giftNote", "birthday"]
```

```text
private field giftNote
  Leaves the device in 4 places, 1 where it must not
    requests
      /api/orders/…  sendOrder  lib/send.ts:12
    database
      orders.gift_note  saveOrder  lib/orders.ts:8
      my_notes.text  keepNote  lib/notes.ts:4  allowed
    error reports
      Sentry.captureException  sendOrder  lib/send.ts:19  must not go there
```

`waterline --data` lists the fields with how often each leaves. Nothing is guessed without the config: the source does not
say which fields are private.

Say where a field must not go, and where it may. A table for each group of fields:

```toml
[[private]]
fields = ["giftNote"]
never = ["error reports", "events", "db:orders.state"]
allowed = ["db:my_notes"]

[[private]]
fields = ["birthday"]
allowed = ["db:people", "/api/people"]
```

A place is `requests`, `database`, `error reports`, `events` or `logs` for all of a kind, `db:orders` for a table or a database
function, `db:orders.state` for one column, or the address or the call as the report prints it (`/api/people`,
`Sentry.setUser`). `never` wins over `allowed`.

- A field is found by its name, also when the other spelling is used: `giftNote` and `gift_note`. It is followed through
  local names, objects, lists, texts, callbacks and the functions it is passed to.
- **Not counted:** whether there is one (`!!order.giftNote`), its length, a fixed text in its place, a key that was taken out
  before (`const { giftNote, ...rest } = order`, `omit`, `delete`, `= null`), what a function with `hash`, `encrypt`, `mask` or
  `redact` in its name gives back, and the answer to a request.
- **Requests** are `fetch`, `axios` and the calls that the plan knows as sending, with their address. **Error reports** are calls
  to Sentry, Bugsnag, Crashlytics, Rollbar, Datadog, LogRocket and New Relic; **events** to PostHog, Mixpanel, Amplitude, Segment
  and anything named `analytics`. **Logs** are `console` and a `logger` or `log`.
- **Not seen:** a search by the field in the database (`.eq('email', email)`), what a server answers (`res.json(user)`), a share
  sheet or the clipboard, and SQL in a migration.

**An object that is sent as a whole** is followed by its type. It may hold the field, so the line says `may carry it`, and what
takes the field out on the way is listed too:

```ts
export function withoutGiftNote(o: Order) { const { giftNote, ...rest } = o; return rest; }
const orderPayload = (o: Order) => ({ id: o.id, state: o });
export const openOrder = (o: Order) => db.from('orders').insert(orderPayload(withoutGiftNote(o)));
export async function sendWaiting() {
  for (const o of useOrders.getState().waiting) await db.from('orders').upsert(orderPayload(o));
}
```

```text
private field giftNote
  Leaves the device in 1 place
    database
      orders.state  sendWaiting  lib/orders.ts:9  may carry it
  Taken out first in 1 place
      orders  openOrder by withoutGiftNote  lib/orders.ts:6
```

`--test-plan` of a change to any of these names the send that leaves the step out, when at least as many others take it. It also
names a place from `never` that a changed function sends to:

```text
One send leaves out a step the others take
  openOrder sends orders through withoutGiftNote (lib/orders.ts:4), which takes out giftNote
  sendWaiting sends orders.state with it  lib/orders.ts:9
    test: give it a giftNote, run sendWaiting, and check what is sent
```

- A step counts wherever it is: in the caller, or in the function that makes what is sent, which then covers all its callers.
  With `friend ? withoutGiftNote(o) : o` the code has thought of it: the line says `taken out in some cases by withoutGiftNote`,
  and no test plan calls it forgotten.
- `Taken out first` stands only where every part of what is sent was read to its end and the field is gone from each. Anything that
  was not read counts as not known: what a request or a function of a package gives back, `any`, a type of a package, a key that
  is worked out, a value that is changed by another function, a type that goes deeper than waterline reads. The line then says
  `may carry it  taken out of a part, the rest is not known`. Types, and the functions in `removed_by`, are taken at their word.
- When a value comes from an earlier send, as in `const saved = await openOrder(order)`, the step that ran for that send does not
  count as the step of the next one.
- **Not always right:** which of two sends has the step, when both get their value from an earlier send that takes the field out in
  one place and puts it back in another. Name the function that takes it out under `removed_by`, and the plan is right.
- A changed send without the step is always named, with every other one to that place. A send that is not clear hides nothing.
- A function that sends what it is given is told by who calls it, up to four calls away. When all of them send the field, only
  the function itself is listed.
- Waterline sees a step that takes the key out, leaves it out of the object, or sets it to nothing. For one that it can't read,
  such as a function of a package, write its name or its file and name: `removed_by = ["lib/orders.ts:withoutGiftNote"]`. List a
  helper of your own there too when it has a type parameter and ends in `as T`: what it takes out is often not clear from its
  code. It counts for every field of its group.
- **Not seen:** an object without a type that says it has the field, and classes.

Two more ways to write a field:

```toml
fields = ["Order.lines.note", "db:allergies"]
```

`Order.lines.note` is only the `note` in the `lines` of the type `Order`, in a list or not, for a name that is private in one
place and not in another. `db:allergies` is everything that is read from that table.

**Where the trail stops,** the report says so. It names the other code that has the field and what uses that code, first the
functions that give the field back:

```text
private field giftNote
  Not seen to leave the device, but not every way was followed to its end
  Named in 1 place, not followed to a send
      orderPayload  lib/orders.ts:3  used by queueOrder
```

Here `queueOrder` may pass it to a queue of your own or to a function that it is handed. Look there, or name the function that sends
under `[wrappers]`. Code that only shows the field on a screen is listed too. A helper that is called from very many places is
followed for a fixed number of calls, and then the report says `Not followed further`.

**A person may have to agree first.** Name the functions that tell whether they did, and each send that none of them stands in
front of is told:

```toml
[[private]]
fields = ["db:allergies"]
asked_by = ["lib/agreed.ts:useAgreed", "ensureAgreed"]
```

```text
  Leaves the device in 2 places, 1 where nothing asks first
    database
      notes.text  keepNote  lib/notes.ts:12  asks first
      shared_notes.text  shareNote  lib/notes.ts:20  nothing asks first when it comes from ShareScreen
```

`--test-plan` says it for a changed function under `A private field leaves, and nothing asks first`. Take it as a question: the
person may have been asked in another way, such as by signing in.

- It counts as asked when the answer decides: `if (!(await ensureAgreed())) return`, `if (agreed) { ... }`, `agreed && ...`,
  `note: agreed ? note : null`, `if (agreed) row.note = note`, `disabled={!agreed}`, `enabled: agreed`, and `await ensureAgreed()` alone,
  which may throw. An answer that nothing looks at does not count, nor one that is asked after the send or only in some cases.
- The check may stand in the code that leads there: a caller or a screen, up to four steps up. When one of several ways asks
  nothing, the line names where that way begins.
- A send that is `allowed`, or where the field is taken out in some cases, gets no such line.
- **Not seen:** which answer leads to the send (`if (agreed) return;` counts too), and a check inside another function of your own.
  Name that function as well.

Functions of your own that send, and end in code that waterline can't read, such as a native module, go under `[wrappers]`.
Write a name, or a file and a name:

```toml
[wrappers]
requests = ["bridge.post"]
error_reports = ["lib/report.ts:recordFailure"]
events = ["lib/events.ts:track"]
logs = ["lib/log.ts:note"]
```

`--doctor` lists fields that no source names, places that are none, and functions under `removed_by`, `asked_by` and `[wrappers]`
that do not exist.

### Reading the database

Migrations are read in file name order, as they apply. The reader is not a SQL parser: it splits statements (quotes,
dollar quotes and comments respected) and reads the ones a schema is made of.

| Statement | Becomes |
| --- | --- |
| `create function` | a function node per name and number of arguments, so overloads stand side by side; the latest definition wins. Its body's calls, tables and column names are its links. |
| `alter function ... rename to` | the definition moves to the new name (a wrapper that calls `f_before_x()` reaches the old body) |
| `create table`, `alter table ... add column` | a table node and one node per column |
| `create policy`, `create trigger` | a policy for reads: a node the table depends on. A trigger, or a policy for one kind of save: a node that code depends on when it saves that way |
| `create view` | a view node, with the tables and functions it reads |
| `cron.schedule('name', 'schedule', 'command')` | a job, an entry point, with what its command calls |
| `alter`, `grant`, `revoke`, `create index`, `insert`, `update`, `delete`, a drop | a node for the change, which the changed object depends on, so a diff that only grants or alters still reaches the object's users |

A definition a later migration replaces or drops stays as a node with no links, named `(replaced later)` or
`(dropped later)`, so a diff on an old migration names it.

### Detected without config

When `waterline.toml` has no `[system]` table, or there is no such file, `--impact` looks for these at the root, in the
app and in directories up to two levels deep (`apps/api`), and adds their code to `sources`:

| Layout | Becomes |
| --- | --- |
| `supabase/migrations`, `supabase/tests` | the database and its SQL tests |
| `supabase/functions/NAME/index.ts`, or the `entrypoint` that `supabase/config.toml` sets | an endpoint, or a webhook when a word of its name is `webhook`. Directories that start with `_` are shared code. |
| `wrangler.toml`, `wrangler.json`, `wrangler.jsonc` | a worker: its `main`, under its `name`, with its cron schedules, and the workspace packages it uses. A `main` that a build writes is left out. |
| `netlify/functions` | an endpoint or webhook per function |

It is read for `--impact`, `--test-plan` and `--data`, and `--doctor` lists what was detected. Any `[system]` table replaces all of it, and an empty one turns it off. Write one
for what a layout cannot say: who notices a break (`who`), generated files, test commands, and SQL kept elsewhere. Only
the first Supabase project is read. Prisma, Drizzle and D1 migrations are not detected, as waterline does not follow
the calls to them.

Only `--impact` and `--doctor` look, so other queries and the hooks cost the same as before, and see the server only
when `[system]` is written.

### `[system]`

```toml
[system]
migrations = ["supabase/migrations"]
sql_tests = ["supabase/tests"]
# Generated from the schema: their declarations depend, as types, on every table, column and function.
types = ["apps/app/src/lib/database.types.ts"]
# A generated file stands for its source: an import of the bundle is an import of the source.
generated = { "supabase/functions/_shared/core.js" = "packages/core/src/index.ts" }

[system.run]
"supabase/tests/*.sql" = "bash scripts/sql_test.sh {files}"
# A command that runs inside a package takes the paths relative to it.
"apps/app/**/*.test.ts*" = "pnpm --filter app exec vitest run {files:apps/app}"

[[system.entry]]
kind = "endpoint"                  # endpoint, webhook, worker or job
files = ["supabase/functions/*/index.ts"]

[[system.entry]]
kind = "webhook"
files = ["supabase/functions/courier-webhook/index.ts"]
who = "The courier, when an account is closed on their side"
```

The code of the entry points must be in `sources` (`sources = ["apps/app", "packages/core/src",
"supabase/functions"]`). An entry's name is its directory for an `index` file, else its file name; it is the name that
`.functions.invoke('name')` and `/functions/v1/name` match. When rules overlap, the last one that matches a file wins.
`run` maps globs to the command that runs those test files: `{files}` is the list from the repo root, and
`{files:DIR}` the list relative to DIR. When globs overlap, the last one in the table that matches a file wins, so
write the general one first. The JSON keeps the files repo-relative. `--doctor` shows what was read.

The SQL is read only when an answer depends on it: `--impact`, `--doctor` and the other whole-graph reports, a change to
SQL or to code an entry point runs, and a screen whose own code calls the database or an entry point. Other `--screen`,
`--review` and file queries and the hooks skip it, with the same answer, so leaving `[system]` on costs them nothing.

Not seen: SQL run from outside the migrations (the dashboard, scripts), an HTTP call whose URL is read at runtime
(listed as unknown), calls between edge functions by URL variable, and a column whose name the code builds at runtime.

## Own versions of a component

`--lookalikes` lists components that may be their own version of a changed component, to find what a redesign
should also move to the shared one. It works with files, `--diff`, `--review` and `--tests`
(`waterline Button.tsx --tests --lookalikes` answers both before a redesign).
The same component in a file for another platform (`Button.ios.tsx` next to `Button.tsx`) is listed apart, under
"Platform versions", to check for parity: it is not counted as a lookalike. A type alias or an interface with a
matching name (`type Input`, `interface ContactInput`) is never a candidate: it draws nothing.

```text
Lookalikes of Button: 2 (a name ending in Button, and no use of it: candidates, not proof)
  StepButton  src/components/StepButton.tsx:2  1 screen
    name ends in Button; does not use Button; uses useTheme as Button does
  Name only, no shared parts (weaker; often a wrapper of something else):
  LinkButton  src/components/StepButton.tsx:4  1 screen
    name ends in Button; does not use Button
```

A changed component is a capitalised declaration in a `.tsx`, `.jsx` or `.js` file. A candidate is a component in
another file whose name ends in its name (`StepButton`, or `Button` itself), that does not use it and is not used by
it, and does not use another candidate (then only the inner one is listed). Candidates that use the same components or hooks as the changed one come
first, then those with only the name; in each, the most screens first. Text lists 20; `--all` lists every one.

This is a heuristic. A copy with another name is missed, and a candidate can be a different thing with a similar
name (a tab, a share image). Read each one before you move it.

## Refresh after release

Some things outside the app are made from it: a website guide built from screenshots, a help page that embeds the
markup a browser journey saved, store screenshots. Nothing in the code links them to the components they show, so
declare them in `waterline.toml`, and `--review` (and the impact answer) lists the ones a change reaches under
"Refresh after release".

```toml
[[refresh]]
name = "Picker guide"
parts = ["website/guide/en/picker.html", "website/guide/it/picker.html"]
made_by = "e2e/guide/picker.spec.ts"
uses = ["ui/Picker.tsx:Picker"]

[[refresh]]
name = "Workout guide"
parts = ["website/guide/workout.html"]
made_by = "e2e/guide/workout.spec.ts"
journeys = ["lifter/Finish a workout"]
```

```text
Refresh after release: 1 of 3 declared
  Picker guide  made by e2e/guide/picker.spec.ts
    website/guide/en/picker.html, website/guide/it/picker.html
    ui/Picker.tsx:Picker  uses ui/Icon.tsx:Icon
```

- `name` and `parts` (the files or pages to refresh) are required. `made_by` says what makes it, so the reader knows
  what to run again. Paths in `parts` and `made_by` are only shown, never read.
- `uses` lists what it shows: declaration ids (`file:Name`) or files (every declaration in the file). An entry is
  listed when the change reaches one of them: the declaration changed, or it uses a changed declaration at runtime
  (type-only imports do not count). Text shows five uses per entry; `--all` shows every one with its chain.
- `journeys` lists the [journeys](#journeys) it walks, by name or `persona/name`, from `waterline.journeys.json`. A
  journey is reached when the change reaches one of its steps: the step's screen or popup, or the declaration whose
  control leads to it from the step before. The step nearest the change is named. An entry needs `uses`, `journeys`
  or both.
- A use or journey that names nothing is listed as one to fix, so a stale entry does not go quiet.

Only declared entries are listed: nothing is guessed. The entries are report-only. They are not screens, edges or
tests, so no screen count, chain or test changes, and waterline never runs `made_by`, writes `parts` or publishes
anything.

## Watch a command

```sh
waterline watch -- npm test
```

The other reports read the source. This one runs a command and lists the work it did for nothing, with the code behind it:
requests it did not need, and components that React drew again although they show the same. The command can be anything that starts Node: tests, a dev server (stop it with Ctrl-C and the report follows), a
script. It exits as the command does.

```text
Watched for 14.2 s: 412 requests

The same read again, with nothing saved in between
  GET /user
    12 not needed, up to 3 in one go, before the first had its answer, 340 ms
      loadUser  src/data/user.ts:17
      from openPage  src/screens/Home.tsx:15

One request for each item of a list
  GET /orders/:id
    up to 24 in a row, 6 times, each waits for the one before, 1910 ms
      loadOrder  src/data/orders.ts:5
      from loadAll  src/data/orders.ts:10
```

- **The same read again**: the same address, body and user within 5 seconds, in one process and one test (Vitest and
  Jest). Not counted: a read after a save to the same server, and a second try after a failure. Two causes are of React:
  - Strict Mode runs the effects of a new component twice, in development only. The report says when it was on.
  - A component that asks while it is drawn, as in `useState(() => load())`, can ask more than once: React starts a first draw
    over when another update comes in between. A slow machine and the development build make that more likely, but a
    release build does it too. Ask in an effect or in an event instead.
- **One request for each item**: five or more alike, from the same code, where only the values differ. Pages of a list and
  batches that name five or more items each are not counted.
- The code starts at the function that asked. A helper that sends three or more different paths, such as a wrapper around
  `fetch`, is left out.
- Requests that a test sends itself are counted and not judged, and so are those of a script that
  [opens pages](#pages-that-playwright-opens): only what the pages ask for is the app.

How many requests and redraws there are hardly differs between machines. The times are those of this run: they say something
only with a real server behind it.

Some servers read with POST. For the database functions of a Supabase project (`/rpc/NAME`) the
[migrations](#reading-the-database) tell which ones only read, and which tables a save changes: a read is needed again only
after a save to a table it reads, triggers and policies included. Name other paths that only read, or they count as saves,
which can hide repeats. The report says how many it could not tell.

```toml
[watch]
reads = ["/rpc/get_*"]
```

`--all` lists more than ten of each kind, and `--json` prints [the same as data](json.md#watch-waterline-watch), with what the
command prints on stderr. No file of the repository changes. Started outside the repository, it takes the one that the command's
own processes ran in; name it with `--repo` when there is none, and the report says so when no file of it was in what ran. The report names paths and the names of query values, never
the values.

Limits: it sees `fetch`, `http` and React in Node, and the [pages Playwright opens](#pages-that-playwright-opens). It does not
see a page in your own browser, a phone, Deno or Bun, nor a test that replaces `fetch` or the module around it.

### Compare two versions

```sh
git switch main && waterline watch --times 5 --save /tmp/before.json -- npm test
git switch feature/cards && waterline watch --times 5 --against /tmp/before.json -- npm test
```

```text
Compared with /tmp/before.json: 5 runs before, 5 runs now

Got worse
  OrderRow  src/components/OrderRow.tsx:14
    components drawn for nothing: 121 before, 344 now (118 to 125, 330 to 352)
  Header  src/components/Header.tsx:9
    components drawn for nothing: 0 before, 50 now (0 to 24, 50 to 52), not in every run: in 1 of 5 before, 5 of 5 now
    neither its code nor what it uses changed: chance, or other data

4 got better: --all

In total
  requests: 412 before, 412 now
  component redraws that drew what was there already: 5120 before, 5298 now (4980 to 5211, 5240 to 5302)
```

The same app watched twice does not give the same counts, above all in a browser. So something got worse only when each run
now is above every run before, and by more than 10%. With three runs on each side that still happens by chance for one of twenty
entries that vary, with five for one of 250: use `--times 5`. Those where the gap is smaller than what the runs of one side
differ are listed apart as `can be chance`. With fewer than five runs so are those that were in no run before, and with one or two
runs all are.

For components a difference below 20 is left out. For [taps](#from-a-tap-to-its-result) it takes 20% and 50 ms, and only those that both sides have are compared.

- `not in every run`: some runs did not have it at all. Which data arrived first can decide that.
- `neither its code nor what it uses changed`: waterline follows the change since the commit that ran before to all that uses it.
  The entry can still be real when the change gives it other data. The mark is left out when the code before was not that of a
  commit. When two builds made earlier are compared, name the revision with `--since main`.

A component or request is known by its name and file, so moving it within a file changes nothing, and moving it to another file
lists it as new.

The file holds counts, names and files, and no values. `--save` and `--against` can be given together.

### Redraws

```text
Drawn again although nothing on screen changed
  OrderPage  src/screens/Order.tsx:41
    12 times, up to 310 components, 96 ms
    its state became another object that holds the same

Drew much more than what changed
  OrderList  src/components/OrderList.tsx:22
    27 times, 90 components each, 69 of them for nothing, 259 ms
    most of it: OrderRow  src/components/OrderRow.tsx:14
      30 a time, with the same props: `memo` skips it
```

Each entry is a component that drew by itself, because its state or a context changed, with all those below that drew along.
A component drew for nothing when no element below it got another text or attribute and none came or went. New functions are
not a change. The line is that of an element the component makes.

- **Nothing on screen changed**: updates that could have been skipped as a whole.
- **Much more than what changed**: at least 20 components each time, and most of the update, drew the same. `most of it` names
  the component of the app that costs most. With the same props, `memo` skips it. Otherwise the props that are new each
  time are named: keep those the same first.

**React Compiler.** It skips most redraws that change nothing, so the counts of code that it did not compile say little about
an app that ships compiled. The report says how many of the components it lists were compiled, and warns when none was but a
config file of the project names React Compiler, above the lists and again at the end. That is common in unit tests, which often build the app another way: watch a
compiled development build instead. When other components were compiled, an entry says that this one was not: the
compiler leaves out what it can't be sure of, and the rules of `eslint-plugin-react-hooks` can say why (`todo`, for
code it does not support yet, is off unless you turn it on). A component counts as
compiled by the cache it asks React for. A class, and a component whose code is not known, can't be told: with only
those the report says it does not know. A release build has no names, so it is not known there either.

It works in tests that render with React, such as Testing Library in Vitest or Jest. A draw by the test itself (`rerender`) is
not listed. Names, lines and times need React's development build, and its times are longer than those of a release.
An effect that changes something outside React, such as a map or a canvas, is not seen: look at the component before you
skip its update. A library that a test replaces with an empty stand-in draws less than the real one.

### Pages that Playwright opens

```sh
waterline watch -- npx playwright test
```

Every page the tests open is watched too, also in a script that uses Playwright without its test runner: `fetch`,
`XMLHttpRequest` and React. Each page load is judged alone, as a test is, so what two tests ask for is not a repeat.

Files and lines come from the source map that the server has beside the bundle: build with source maps (`--sourcemap` in
esbuild, `build.sourcemap` in Vite, `--source-maps` in Expo). Without them requests are still listed, by address. The
components need React's development build. The report says so when either is missing, and when
the map that a bundle names can't be read, there or beside the bundle. Stacks are read in Chromium: in Firefox and WebKit an entry has no code.

### From a tap to its result

In the pages that Playwright opens, each click, tap or press of a key on a button is timed until the page shows the result:

```text
From a tap to its result
  SaveButton <button save>  src/components/SaveButton.tsx:12
      in OrderForm  src/screens/Order.tsx:31
    1230 ms, up to 1810 ms, 5 times, the first change after 40 ms
    900 ms of it waiting for 3 requests
```

- **The result** is the last change on the page before half a second in which nothing changes and no request sent since the
  tap is open. The next tap ends it too. A change of `style` alone does not count, so an animation does not make it longer.
  Nor does an attribute that is written again as it was.
  Nor does what changes in a steady beat, such as a clock, also when a tap draws it again or at another place. It takes four
  changes to tell, which can also come after the next tap. Of a clock that the tap began only the first tick counts, and of
  one that ran before only a jump, such as back to zero. What stops by itself, such as a progress bar, is
  part of the result.
- **The first change** is what tells someone that the tap was seen, such as a spinner.
- The times are the middle ones, with the longest after them. What takes less than 100 ms seems to come at once and is left
  out: `--all` lists it. A tap that changes nothing on the page has no result and is not listed.
- The name is that of the nearest component of the app, with the element and its `data-testid`. A component that several places
  use, such as a button of your own, is listed once for each place, with the line that uses it. The text on it is never
  named. A [comparison](#compare-two-versions) takes the buttons alike in one file together, as lines move: give them a `data-testid` to
  compare each by itself.

The times are those of this machine, this server and this build, and React's development build is slower than a release:
they are best [compared](#compare-two-versions). A release build is timed too, but has only the element and its
`data-testid`. Not seen: what is drawn on a canvas or in a shadow root, and a tap that opens another document. A clock that
never ticks four times, or that each quick tap draws again, can make a result seem later, and a tap whose only result is on
something without a number that keeps a beat, such as a ring, is not listed. A test that closes the page at once can cut the
end off.

## What React Compiler skips

```sh
waterline compiler
```

React Compiler leaves out a component or a hook when it can't be sure of it, and the build says nothing. It then draws again
as if there were no compiler. This lists them, those that the most screens use first:

```text
React Compiler 1.0.0 · 412 functions compiled · 2 skipped · 1 turned off in the code · 6.1 s

Not compiled, with how many of the 38 screens use it
  OrderCard  src/components/OrderCard.tsx:24  12 screens
      line 31: Cannot access refs during render
  UploadButton  src/components/UploadButton.tsx:9  3 screens
      line 17: not supported yet: Handle TryStatement without a catch clause
  Chart  src/components/Chart.tsx:40  1 screen
      line 41: a directive turns it off
```

It runs the project's own `babel-plugin-react-compiler` and `@babel/core` in Node, so the version is the one that builds the
app. Both must be installed, also when they only come with Expo or Next. No file changes. Options in the project's Babel
config count; those in a bundler's config are not read. The compiler takes most of the time, about 70 ms a file, on up to eight
cores.

A page that people use all day can be far down that list, when no other page shares its parts. `--screen` lists what one
screen is built from, its own parts first, and asks the compiler about those files alone:

```sh
waterline compiler --screen /orders
```

To hear of it when a change makes a component drop out, turn it on for `--review`:

```toml
[compiler]
review = true
```

```text
React Compiler: 1 function is no longer compiled
  OrderCard  src/components/OrderCard.tsx:24  12 screens
      line 31: Cannot access refs during render
```

The review then asks the compiler about the changed files alone, as they are and as they were. A new component that is
skipped is named too; one that was skipped before is not. It is off by default because starting Node takes the review about a
second, and more for many files.

A skip is not a fault by itself: it costs something only where a component draws often. [`waterline watch`](#watch-a-command)
says which ones do. `--all` lists more than twenty, and `--json` prints [the same as data](json.md#skipped-waterline-compiler).

## Compare two builds

A site generator reads templates, data and translations as files and writes HTML, so no import leads from a changed
figure to the page that shows it. `--built` compares what came out instead. Build the base and the branch into two
folders, then:

```sh
waterline --built /tmp/base/dist dist
```

```text
Built pages · 42 compared · 31 changed

What changed: 2 changes
  1. 30 pages: /, /about, /cart +27 more
     text
       + Gift cards
     markup
       + <a href="/gift-cards">
  2. 1 page: /shipping
     title
       - Shipping from $4
       + Shipping from $5

What to check: 2 pages show every change
  /  shows 1
  /shipping  shows 2
```

- It reads only the two folders: any generator, no config, no repository. It never runs a build, so it answers after
  one, not before an edit.
- **The same change on many pages is one change.** Changes found on exactly the same pages are listed together.
- **What to check** is a small set of pages that shows every change.
- **A new name is not a change.** `app.js?v=2` or `app.3f9c.js` in place of `app.js?v=1` counts only when the file's bytes
  differ. Comments, whitespace, `nonce` and `integrity` are left out.
- **Changed files the pages name** lists stylesheets, scripts and other files with the pages that name them. A changed
  stylesheet can alter any of those pages: which ones look different is not known. A file that only another file loads (a
  script's import, a font in a stylesheet) is under “Changed files no page names”.
- A page at a new address is matched to the old one when the two have the same title and no other new or removed page has
  it. Both versions are still compared.
- An address ends in `.html` unless the page's canonical link says otherwise.
- Text that a script writes in the browser is not in the HTML, so it is not compared.
- Two builds of the same source that differ (a build date, a random id) show up as changes. Build both on the same day,
  or leave such values out.

`--all` lists everything, `--json` prints it for an agent ([keys](json.md#built-pages-waterline---built-old-new)).

## Popups and cards

Bottom sheets, menus, modals, alerts, toasts and notice cards are not routes, so a screen list misses them.
`--surfaces` lists them by kind, each with where it is defined and the screens that show it. `--surface ID` shows one,
with the chain from each screen to it, and `--screen` lists the ones a screen can show.

```text
sheet: 2
  sheet:EndSheet  components/EndSheet.tsx:2  renders FinishSheet; on 1 screen: /workout
  sheet:FinishSheet  components/FinishSheet.tsx:2  renders Sheet; on 1 screen: /workout

alert: 1
  alert:Workout/Finish this workout?  app/workout.tsx:4  calls Alert.alert; on 1 screen: /workout
```

What counts as one:

- A named surface: a component whose name ends in a surface suffix (`FinishSheet`, `RowMenu`, `DeleteDialog`) and
  that renders a primitive (`Sheet`, `BottomSheet`, `Menu`, `Modal`, from a package or the app's own) or another
  named surface. `FinishSheetContent` and platform files (`FinishSheet.ios.tsx`) in the same directory are the same
  surface. The id is `kind:Name`, with the directory added when two directories have one of that name. The kind is
  the suffix's when it renders a primitive of that kind (a `ShareSheet` rendering a `Sheet` with a `PopUp` in a row
  is `sheet:ShareSheet`), else that of the outermost primitive it renders.
- A call: `Alert.alert('Finish this workout?')` is `alert:<Owner>/<title>`, where the owner is the declaration that
  makes the call. A helper listed in `calls` gives one per call site too: `confirmDelete({ title: 'Clear?' })`
  in `Home` is `alert:Home/Clear?`.
- A primitive drawn by a component that is not a named surface: `<Modal title="Finish?" />` in `Workout` is
  `modal:Workout/Finish?`. The kind is the one `primitives` lists the name under, so put `AlertDialog` under
  `alert` to get `alert:` ids. Icon packages do not count (`Menu` from `lucide-react`).
- A notice: each key of a configured object of cards is `notice:<key>`. The spec is `file:Name` for a top-level
  `const Name = { ... }`, or `file:Function.name` for a local of a function (`const cards = { ... }` inside
  `NoticeSlot`); a bare name also finds a local when only one declaration of the file holds it. The file is its path
  from the repository root (`apps/app/src/components/home/NoticeSlot.tsx`), from a source root or from the app, with
  or without the extension, or the end of a path that only one file has. The components a key's value draws
  (`unfinished: <ResumeCard />`) are inside the notice: the declaration that holds the object shows it, and their
  moves leave from it, so `screen:/` → `notice:unfinished` → `screen:/player` connects.

A spec that matches nothing, or a key that an earlier spec already made, is listed under "Problems with
[surfaces]" by `--surfaces` and under "Notices" by `--doctor`, naming the part that failed: the file or the name.

The title of a call is its first argument, or the `title` of an options object; the title of a primitive is its
`title`. It is read from a plain string or from `t('key')`, resolved through the `locale` file (`t(key)` when it is
not there), written in place or held in a `const` of the same file (`const title = t('clear.title')`, in the function
or at the top level). A title that arrives as a parameter or a prop, is imported, sits in a `let`, or is chosen by a
condition (`a ? 'Send?' : 'Drop?'`) is not read. With no title the id is `<kind>:<Owner>`, one for all of that owner's.

`--surface` and `--journeys` accept other names for a titled one, as long as only one surface goes by it: the helper
in place of the owner (`alert:confirmDelete/Clear?`), the key in place of its text (`alert:Home/t(clear.title)`),
and the id without its title (`alert:Home`).

A surface is on the screens that draw one of its declarations. The rules are set under `[surfaces]` in
[Config](#config); a list given there replaces the default.

### Which control opens what

Each move a declaration makes is an edge with a `via` and, when one can be read, a trigger: the control whose
handler makes it. `--screen` lists them under "Opens" and "Reached from", and `--surface` under "Opened by".

```text
Opens: 4
  Pressable "Finish workout"  opens sheet:FinishSheet  app/workout.tsx:11
  Button "Discard"  opens alert:Workout/Discard this workout?  app/workout.tsx:12
  Link "History"  link screen:/history  app/workout.tsx:13
  Button "See summary"  push screen:/summary  components/FinishSheet.tsx:4  in sheet:FinishSheet
```

- `via` is `push` (`router.push`, `navigate`, `dismissTo`), `replace`, `link` (an `href`), `opens` (a popup) or
  `shows` (a notice, from the declaration that holds its card).
- The trigger is the nearest JSX element with an `on...` handler that makes the move, directly or through a
  function of the same file (`onPress={discard}`). Its label comes from `label`, `title`, `accessibilityLabel`,
  `aria-label`, `text` or `name`, else from its text. `t('key')` is resolved through the `locale` JSON file when one
  is set, and shown as `t(key)` when not.
- An object with an `on...` handler that an element is passed (`<ActionSheet items={[{ label: 'Add', onPress: add }]} />`)
  is a control too: that element, with the object's own label. The objects can sit in place, in a `const` of the same
  file, behind a condition or a spread, or come from `useMemo` or `map`.
- An href can come from a branch (`router.push(done ? '/a' : '/b')`) or from a function of the repository that
  returns a path or an object with `pathname` (`router.push(playlistHref(id))`, one hop through imports). Each path
  it can return is an edge, with the trigger a literal would get. The name of a `const` that holds one of these
  (`router.push(BASKET)`, or `paths.BASKET` through `import * as paths`) is read the same way, in the same file or one
  hop through imports. So is a field of an object or a member of an enum, at any depth (`ROUTES.shop.basket`,
  `ROUTES['basket']`, `Route.Basket`).
- A query or hash after the path doesn't matter (`BASKET + '?from=home'`, `` `${BASKET}?from=${from}` ``). The router's
  methods can be taken out by name (`const { push } = useRouter()`).
- Not followed: a path handed to a component of your own (`<Nav to="/basket" />`), a field picked at run time
  (`ROUTES[name]`), links in a list that `map` draws, spread props, and a `let`.
- A popup shown by state (`<FinishSheet visible={open} />`, or `{kind === 'delete' && <DeleteDialog />}`) is opened
  by the control that calls the setter from `useState` with a value that shows it (`setOpen(true)`,
  `setKind('delete')`). The condition can have a name of its own (`const show = open && !busy`), be an early
  return (`if (open) return <FinishSheet />`, or `if (!open) return null` before it), and the setter can be the handler
  itself (`onSelect={setItem}`).
- The control and the popup can be in different files, when a hook gives both or a store is between them:
  - a hook that returns the opener and the popup (`const { openSize, sizeSheet } = useSizeSheet()`, as an object, a pair or
    under one name);
  - a store in the style of Zustand (`create((set) => ({ ... }))`), written by `useAsk.setState({ text })`, by a function
    that does it (`ask('Sure?')`) or by an action of the store, and read by the component that shows the popup
    (`useAsk((s) => s.text)`), such as one host in the layout. A call is followed through four functions, and one that
    closes it (`ask(null)`) is told apart. A store's field counts only when it alone decides that the popup shows, not
    when it is data: beside another field in the condition, around a popup with its own `visible`, in a component that
    takes `visible` or `onClose`, or written with a value that may leave it as it was.
- Not followed: `useReducer`, a hook that gives only the state (`<AddSheet visible={open} />` with `open` from
  `useSheet()`), a context, and a ref (`sheet.current.present()`).
- When a named popup shows its own primitive this way (`FilterMenu` with a button and the
  `ActionSheet` it opens), the control opens the popup, from the screens that draw it. A component that draws
  nothing but a primitive (`EndConfirm` around an `AlertDialog`) is that popup: showing it opens the popup, and
  its moves leave from it. A control inside a popup that shows another page of the same popup does not open it; one that shows a
  second popup on top does, even when neither title is known and both go by one id. One that draws a dialog on a wide window and a sheet on a phone is both: showing it opens
  each. A component whose only return value is one other component (`PriceEditor` returning just
  `<PriceSheet />`) is looked through, so showing it opens the sheet, also when a prop decides if it is drawn
  (`visible ? <PriceSheet /> : null`, or `if (!visible) return null` first); not when it has another condition, another
  element or its own state for `visible`.
- A handler that calls a function of another file (`onPress={() => resumeOrder()}`, one hop through imports) makes
  that function's navigations too, so they leave from the card or sheet with the button. The function's own edge stays,
  with no trigger.
- A move with no handler around it (a redirect in an effect) is kept with no trigger.
- A literal link opens the route the router picks: the most specific one, segment by segment, so `/track/new` opens
  `track/new.tsx` and not `track/[id].tsx`. A link that names a route's own pattern (`pathname: '/track/[id]'`)
  opens only that route. A link built from a template (`/track/${id}`) may open any route it matches. "Opened from"
  counts the same way. A `"/"` is a link to the home screen only in an href or a navigation (`router.replace('/')`), not
  in `path.replace('/', '-')` or `parts.push('/')`.
- A move comes from the screens that draw its declaration, from the popup it is part of (a sheet's button), and from
  the notice whose card draws it.

Only navigation in calls and `href` attributes makes an edge. A path in a data table is not one; "Opened from"
still counts every path in the code.

```toml
[surfaces]
primitives = { sheet = ["Sheet", "BottomSheet"], menu = ["DropdownMenu"], modal = ["Modal"] }
calls = { alert = ["Alert.alert", "confirmDelete"], toast = ["Toast.show", "showToast"] }
suffixes = ["Sheet", "Menu", "Dialog", "Modal", "Toast", "Popover", "Picker", "Prompt", "Viewer"]
notices = ["src/notices.ts:CARDS", "src/components/home/NoticeSlot.tsx:NoticeSlot.cards"]
locale = "src/locales/en.json"
```

The kinds are `sheet`, `menu`, `modal`, `alert`, `toast` and `notice`. A name that is itself a primitive (`Sheet`)
is not a surface.

### The words on a screen

`waterline --screen URL --texts` lists what a screen says, each text under the popup that shows it and the screen's own
first. `--surface ID --texts` lists those of one popup. Use it to check that a new design drops nothing, to review
copy, to see where a translated text appears, or to find the labels a test can look for.

```text
/settings  4 texts, 1 not read
  settings.title  "Settings"                Header  app/settings.tsx:8
  export.open     "Export data"             Button  app/settings.tsx:9
  -               not read: t(`tab.${tab}`)  Text    app/settings.tsx:10
  -               "Close"                   Button  ui/Close.tsx:2
sheet:ExportSheet  2 texts
  export.csv      "As CSV"                  MenuItem  ui/ExportSheet.tsx:5
  -               "Close"                   Button    ui/Close.tsx:2
```

The columns are the key, the text, the control or else the element that holds it, and the place. The keys and their
text come from the functions and dictionaries of [`[translations]`](#changed-translations). Without them, `t`,
`i18n.t` and `translate` are taken as the functions, with the `locale` file of `[surfaces]`.

- What counts as text: a key in a call, `i18nKey="..."`, or a key of a dictionary written as a value
  (`{ label: 'cart.title' }`); the words between tags (`Hi {name}` is `Hi {…}`); and attributes and object keys
  that end in `label`, `title`, `subtitle`, `text`, `placeholder`, `hint`, `message`, `description`, `heading`,
  `caption`, `alt` or `tooltip`.
- A key made at run time is listed as **`not read`** with its call, so the list says what it leaves open. A shared
  component that translates a prop (`t(props.tx)`) is one too: the keys its callers write are listed at the callers.
- A text belongs to the popup it is written inside: the arguments of `Alert.alert`, the children of `<Modal>`, the props
  given to `<FinishSheet title="Done?">`. A component that both the screen and a popup draw is listed under both.
- Code that only runs behind the screen can put words anywhere: on a notification, on another screen, or nowhere. The
  texts of an effect, of a store (a constant that a call makes in a [`hubs`](#config) file, or Zustand's `create`) and of
  a sync that a helper starts are therefore counted in one line and not listed. Add `--all` to list them. What a tap
  runs or asks (`onPress={() => remove()}`, `if (await askToRemove())`) is listed with the screen.
- The command shows one language: the `locale` file of `[surfaces]`, else English, else the first dictionary. `--json`
  has the text in each. Plural forms are joined with ` | `.
- Not listed: the texts of the layouts around the screen, words the server sends, keys that the translation function
  itself names, and plain strings a function passes on
  (`setError('Too short')`).

### Journeys

Write the main flows down once and check them on every change. A journeys file (default
`waterline.journeys.json` at the repository root) maps a persona to named journeys, each a list of node ids:
`screen:<url>` or a popup id from `--surfaces`.

```json
{ "lifter": [ { "name": "Finish a workout", "steps": ["screen:/", "screen:/workout", "alert:Workout/Finish this workout?"] } ] }
```

`waterline --journeys` fails with exit code 2 when a step names no screen or popup (or several), or when no edge leads to a step
from the one before (see [Which control opens what](#which-control-opens-what)). So a change that removes the button
or the route breaks the check, not the user. Each step that connects shows the control that makes it. A step of a kind
that `[surfaces]` names nothing for, such as `notice:` with no `notices`, says so.

```text
BROKEN Finish a workout  (lifter)
  1. screen:/
  2. screen:/workout  <- Link "Start workout" link  app/index.tsx:2
  3. alert:Workout/Finish this workout?  <- no edge from screen:/workout
```

### Check that a list is complete

A redesign, a manual test plan or a set of help pages is a list that should leave no screen out. Write down which
screens and popups each entry covers, and which are left out on purpose:

```json
{
  "covers": [
    { "name": "Workout", "is": ["screen:/workout", "sheet:FinishSheet"] },
    { "name": "Discard", "is": "alert:Workout/Discard this workout?" }
  ],
  "skip": [{ "is": "screen:/privacy", "why": "public page, not changed" }]
}
```

`waterline --covers FILE` lists the ones in neither list, each with what opens it (or, when no control is known to,
the screens that show it):

```text
Coverage: 2 missing
  screens: 1 of 3 covered, 1 skipped, 1 missing
  popups: 2 of 3 covered, 0 skipped, 1 missing

Screens in neither list: 1
  screen:/history  app/history.tsx  opened from screen:/workout

Popups in neither list: 1
  sheet:EndSheet  components/EndSheet.tsx:2  on screen:/workout
```

The ids, and the other names a popup goes by, are the ones `--journeys` takes. An entry that names no screen or popup
any more, or one that is both covered and skipped, is listed under "Entries to fix". Several screens at one URL count
as one. `--all` also lists what is skipped, with the reasons. The exit code is 0 unless you add `--fail-uncovered`,
which exits with 2 when something is missing or an entry needs a fix. The file is not read by any other command.

#### Only what changed

Before a release, a list of manual checks raises two questions: which changed parts does no check open, and which checks
must be done again after a late fix? `waterline --covers FILE --diff BASE` answers both:

```text
Coverage of the changes since main: 1 changed popup, 0 changed screens

No entry opens it: 1
  sheet:RefundSheet  src/ui/RefundSheet.tsx:3  opened from screen:/orders
    changed: RefundSheet

Entries to do again: 0

On the same screen, but not through the change: 1
  Print a receipt  (screen:/orders)
```

- A change counts for the smallest thing that shows it: the popup when only popups draw it (each of them, when several
  do), else the screens that draw it. An alert, which has no component of its own, changed when the line that shows it
  did; its component's screen then counts too.
- A change on at least half of the screens is one line, and on none of the lists above it.
- "Changed, but skipped in the list" names the changed ones that `skip` leaves out, with the reason.
- "Not checked" is as for [one screen](#what-changed-behind-a-screen), with the changes that only run behind screens.
- `--fail-uncovered` then exits with 2 only when a changed screen or popup is in neither list, so a list that is not
  complete yet can already be a gate. Entries to fix are listed, but do not fail it.

## CI and exit codes

```sh
waterline --diff origin/main --fail-over 10
waterline --conflicts --all-worktrees --fail-on builds-on
waterline --journeys
waterline --covers drawings.json --fail-uncovered
waterline --covers checks.json --diff origin/main --fail-uncovered
```

Use `--fail-over N` with the standard impact report. The first example exits with code 2 when **more than ten**
screens draw the change. Review and brief modes return before the threshold check. Compact mode rejects
`--fail-over` and `--all`.

For conflicts, `--fail-on same` catches changes to the same declaration. `--fail-on builds-on` also catches
dependencies that imply an order. Both fail on an unreadable worktree and on
files Git cannot merge.

| Exit code | Meaning |
| --- | --- |
| `0` | Command completed successfully. |
| `1` | Analysis or setup error. With `--json`, look for `error`. |
| `2` | A configured gate failed or the CLI rejected the arguments. |

## The HTML map

Run `waterline --html map.html` and open the file in a browser. Search for a file or function, or paste
the output of `git diff --name-only main...HEAD` to highlight affected screens. Select a screen to inspect
its dependencies. The file embeds the graph and the WebAssembly build of the CLI's engine. It works offline.

## Conflicts between agents

Use `--conflicts` to compare proposed changes or active work. With no selection it lists worktrees with
recent Git activity using the timestamps of `HEAD` and the index. The default window is 24 hours.
Choose worktrees by branch or path, name planned changes with `--set`, or combine both.

```sh
waterline --conflicts --since 7d
waterline --conflicts --worktree feature/menu --worktree ../app-b
waterline --conflicts --branch gift,coupon,receipt
waterline --conflicts --set 'ui=src/components/ui/Button.tsx:Button' \
                      --set 'home=src/components/ui/Card.tsx:Card'
waterline --conflicts --all-worktrees
waterline --conflicts --mine --since 24h
waterline --conflicts --focus menu --set 'menu=src/components/ui/Button.tsx:Button'
waterline --conflicts --prs
```

- **`--worktree`** compares changes against the base (`--diff BASE` or the default branch) in that worktree's graph.
  Detached worktrees use the directory name. Deleted, moved and renamed declarations count as `removed` using
  the base version of the file. Code moved word for word and re-exports of the same code are counted apart: they set no
  order, unless the old place is gone and a file the move did not touch uses it. A worktree with only changes outside the graph is listed as left out, unless Git cannot merge it with another one.
- **`--branch NAMES`** compares branches that are not checked out, by name, by the name on `origin`, or by commit. Each is read from
  its last commit, and Git's merge conflicts are looked for as they land on the base one after the other. Without a
  network: fetch first.
- **`--set NAME=FILE[:SYMBOL]`** uses the current checkout. Repeat a name to add another target to that set.
  Only the first `=` separates the name from the target, so paths with commas work. `--sets FILE` reads them from a
  JSON file ([Measure a plan](#measure-a-plan)).
- **`--all-worktrees`** compares worktrees with changes. Add `--since` to restrict the activity window.
- **`--mine`** compares the current worktree with each other recently active worktree and omits pairs between
  the others. This option is available on `main` after v0.1.1. It compares the edits already in this checkout: all
  the changes on its branch, not one task. With none it compares nothing, and a hint names `--focus`.
- **`--focus NAME`** checks one planned change before its first edit: the `--set` with that name. It compares the plan
  with every other worktree active in the last 24 hours (`--since` changes the window; `--worktree` or
  `--all-worktrees` pick others) and with any other `--set`. Pairs without the plan are left out of the findings, the
  order and `--fail-on`. The plan starts from this checkout, clean or not: its own edits are left out, and so is work
  its branch already has from another one. `--worktree` with this checkout's branch compares its edits too.
- **`--prs`** compares open pull requests, for branches on other machines. See [Open pull requests](#open-pull-requests).

What Git merges without a word comes first: two migrations of the same database object, and what works alone but not together.
Those are always listed, and what works alone once for all pairs of branches that share it. Of any other list longer than 20 the first ten are shown with a count of the rest, so the report on
every open pull request stays short. `--all` lists them all, and JSON always does.

Waterline matches declarations by `file:name` regardless of line number. For branches that share commits past
the base, it compares changes after their fork point.

| Finding | What to do |
| --- | --- |
| Stacked | One branch contains every commit of the other, whose worktree is clean. Land the lower one first. This ends the comparison for the pair. |
| Same declaration | Coordinate edits to that declaration or assign a single owner. |
| Already in both | Both worktrees change the declaration and its file is byte-identical in both, uncommitted edits included (a commit cherry-picked into a QA branch, say). Nothing to coordinate: `--brief` leaves it out and `--fail-on` ignores it. If the files differ anywhere, it is reported as the same declaration. |
| Builds on | One change uses the other. Check the chain and land the dependency first. A path through a hub, handler, effect, type, side-effect import or uncertain callback is advisory and sets no order. |
| Git cannot merge | The two clash in these files, in the graph or not: a table of data, a translation, a lock file. Land one, then rebase the other; build a generated file again instead of merging it. Between worktrees, edits and new files that are not committed count (Git 2.38 or later). It sets no order. |
| Same database object | Two migrations define the same function, view, policy, trigger, constraint, table or column. See [Migrations that replace each other](#migrations-that-replace-each-other). |
| Each works alone, but not together | One relies on what the other changes, and no merge order helps. See [Each works alone](#each-works-alone-but-not-together). |
| Same screens | The changes share a screen or its surrounding layout without a strong dependency. Check the common UI after both land. |

The order is advisory. Coordinate cycles and changes to the same declaration together, then land their dependents.
Sets without findings are independent in the graph. One that changes SQL is not called independent, as SQL is only partly
compared, and the report says so for every two of them that it puts in parallel. Parse errors and unresolved imports make results uncertain.

`--brief` prints declarations to coordinate, dependencies that set an order and worktrees that couldn't be read. With
`--mine` on a checkout with no change, it says that a `--set` was not checked.
See [CI and exit codes](#ci-and-exit-codes) for `--fail-on` and [JSON](json.md) for machine-readable findings.

A run that takes more than five seconds says on stderr what it is doing, every five seconds.

Only checked-out branches participate, those named with `--branch`, and pull requests with `--prs`. Removed declarations count in comparisons but don't contribute screens.
A rename Git misses appears as a removal and new code.

### Migrations that replace each other

Two branches that each add a migration with `create or replace function save_order` touch two files, so Git merges them.
The one with the later file name runs last, and what the other changed is gone, whichever branch lands first:

```text
Same database object in two migrations, which Git merges without a word: 1
  gift and coupon   function save_order(jsonb)
      supabase/migrations/20270102_gift.sql:1 and supabase/migrations/20270103_coupon.sql:1, gift started from supabase/migrations/20270101_init.sql:1
      the one of coupon runs last, by file name: it replaces the other, without what gift changed
      missing there: if p ? 'gift' then perform wrap(p); end if;  (supabase/migrations/20270102_gift.sql:4)
      the second one to land must start from the text of the first, in a file that runs after it
```

- **One block per object.** When more than two branches change the same one, it is told once: where each definition is, then a line for
  each thing that goes wrong, with every branch whose change is lost.
- **The base too.** An open branch is also compared with what the base got since the branch began.
- **Dropped and back.** One branch drops an object and the other defines it again, or the other way round. Two that add the
  same table or column are listed too: the second one fails, or `if not exists` skips it.
- **Refused.** `create or replace` can't change what a function gives back. When the two give back other columns or another type, and the
  later one doesn't drop the function first, the finding says that Postgres refuses it: the migration stops there.
- **A branch that is behind.** When it holds a migration that the base has by now with another text, the branch is listed once as
  behind, and the base's text is what the other branches are compared with. Rebase it and run again.
- **Quiet** when nothing is lost: the later text holds what the earlier one changed, the functions take other arguments, the
  file is a way back (`.down.sql`, `-- +goose Down`), or many migrations were joined into one. Also when the later file first
  renames the function (`alter function save_order rename to save_before_coupon`) and its new text calls it by that name.
- It reads every changed `.sql` file, with no config. Files in one directory run by name, numbers in order.
- **Calls.** A branch that defines a function, view, policy or trigger that calls a function the other branch changes is listed under
  "Builds on another set's change", with what to test: the database ends up the same whichever lands first, so no order helps and
  the two coordinate. One that uses a table, view, column or function that the other drops is listed under "Each
  works alone, but not together", without an order: whichever runs first, the other fails. A change of `search_path` alone is none. A
  caller that no branch changes is not listed: `--impact` shows it.
- Not seen: SQL inside code (Knex, TypeORM) and in a `do $$` block.

It sets no order, the two coordinate, and `--fail-on` counts it.

### Each works alone, but not together

Two branches can change different files, pass their own tests, and still break once both are in, whichever lands first:

```text
Each works alone, but not together, in any merge order: 1
  compare relies on what receipt changes   Order.receipt
      receipt adds the field `receipt` (lib/orderTypes.ts:4), and sets it on an object that is there already: lib/orders.ts:5
      compare compares whole Order objects (lib/reopen.ts:3), so a new `receipt` makes two copies differ
      it leaves out `serverId`: should `receipt` be left out too?
```

- **Whole objects.** One branch adds a field to a type and sets it later, and the other newly compares whole objects of that type: as
  text (`JSON.stringify`, a hash) or with a deep equal. Quiet when the text is only saved or sent, when named fields are
  compared, when the field is only set as the object is made, and when no file that sets it names the compared type.
- **A field left out.** One branch makes a shared function leave a field out of its result (`{ later, ...rest }`, `delete`, `omit`,
  `later: undefined`), and the other newly passes that result to a call that saves or sends (`insert`, `save`, `fetch` and the
  like), or to an action of a Zustand store with `persist` (`useQueue.getState().add(...)`), also when it goes through a function that
  hands the object on first (`clean(stamped(o))`). Helpers that take the field out count too, up to four calls deep, when they are
  in the same file or in another one that the branch changes. Quiet when it saved that part of the result before, or names the field itself, and when
  a selector takes another part (`useAccount((s) => s.id)`). What a store's actions or `migrate` take out doesn't count as its result.
- **A stored shape.** One branch stops writing a field of what it keeps under a key (`localStorage.setItem('cart', ...)`, MMKV,
  AsyncStorage, `kv.set`, `Preferences.set({ key, value })`), and the other newly reads that field from the same key. Quiet when the
  new shape can't be told (made by a function elsewhere, a new `...spread`), or when two places of a file write the key.

Quiet too when both branches hold the change, or both the code that relies on it, as two that share their work do.
Only the TypeScript and JavaScript that the two branches change is read, and a type must be named where it is used (`(o: Order)`). So
a clash through an inferred type isn't seen, and neither is a stored value whose fields are read in another file than its key. The two coordinate, and `--fail-on builds-on` counts the finding.

### Conflicts in Rust code

Rust code is compared in the same run, also beside an app. Two changes meet when they touch the same function, type or
trait, or when one uses, directly or through other code, what the other changes:

```sh
waterline --conflicts --set 'line=pricing/src/lib.rs:Line' --set 'cart=orders/src/cart.rs:Cart::total'
```

- **Shared types.** Code that names a type builds on a change to it. For what that type holds in turn, the finding
  is marked `[types only]` and sets no order.
- **Shared traits.** An `impl` builds on its trait. When one branch adds a function that the trait requires, or removes
  one, the trait counts as changed, so a branch that gives the trait to another type is told to land after it.
- **`[inferred]`.** The path goes through a call whose exact target the source does not name, such as a call through a
  trait. It is reported and sets no order.
- **`[a choice of command or route]`.** Two changes to the same `main` that picks a command, to the same enum or struct
  of clap, or to the same router can each add an entry of their own. They are listed under "Same declaration" and set no
  order. When they also change the same lines, Git cannot merge them, and that is listed too.
- **`[only through a choice of command or route]`.** A changed `main` leads to what its other commands run, and another
  change is there. It sets no order. What `main` did not use before the change still does, as the new command can need it.
- **`[through a saved file or table]`.** One change reads a file or table that the other saves, and neither calls the other.
  It sets no order. Only the functions that read and save are compared, not the code they call.
- Comments, layout and code moved word for word are no change. The files of test fixtures are left out.

Rust code has no screens, so only these findings apply to it.

### Open pull requests

`waterline --conflicts --prs` compares the open pull requests of the GitHub repository this clone came from, drafts
included. It works from a fresh clone and needs none of the branches checked out.

```sh
waterline --conflicts --prs                       # every open pull request with every other
waterline --conflicts --prs --since 7d            # only those updated in the last 7 days
waterline --conflicts --prs 12,15                 # only these, without listing
waterline --conflicts --prs --mine                # this branch with each of them, and with active worktrees
waterline --conflicts --prs --fail-on same        # a gate: also fails when Git cannot merge a pair
```

- **Network.** Only this option and the one-time lookup of the default branch use it. It lists pull requests through GitHub's REST API with `gh`, else
  with `curl` and `GH_TOKEN` or `GITHUB_TOKEN` (no token is needed for a public repository). Then it runs `git fetch`.
  Naming the numbers skips the API, for a machine that can fetch but not list.
- **Which repository.** `GH_REPO`, the one `gh repo set-default` chose, the remote `upstream`, or `origin`.
- **Errors.** If they cannot be listed or fetched, it says why and exits with code 1. It never reports that as no
  conflicts. One that is fetched but cannot be read is listed as skipped, and fails `--fail-on`.
- **Base.** `--diff BASE`, else `base` in `waterline.toml`, else the remote's default branch, just fetched.
- **What it changes here.** It updates the base's remote branch (`origin/main`), and gives a shallow clone its full
  history, once. It adds no branch or worktree.
- **Merge conflicts.** For each pair, `git merge-tree` (Git 2.38 or later) finds the files Git cannot merge when one
  lands on today's base and the other follows, also outside the graph: translations, sitemaps, committed builds.
  A file that one side moved is listed by its new path.
  Two that are built on the same pull request are compared as if that one had landed, when it is in the comparison too.
  Files marked `linguist-generated` in `.gitattributes` are listed apart. A worktree is checked with its uncommitted
  edits, a `--focus` plan is not.
- **Behind the base.** A pull request that clashes with the base itself is listed apart, and that alone doesn't fail
  `--fail-on`. Rebase it and run again: until then, its clashes with others can come from the base.
- **The same edit in two pull requests** is listed as already in both when the file is identical in their commits.
- **Your own pull request** is left out when a compared worktree already holds its commits.

**A clean result does not replace tests on the merged code.** Two pull requests can merge cleanly and still break
together: one adds a test over every page, the other adds a page that fails it. Run the tests on the merged result.

### Worktree cache

On current `main`, worktrees share results in the Git common directory under `waterline/cache`. The key accounts for
the commit, changed and untracked code, base, config and Waterline build. Unchanged worktrees reuse results.
Waterline prunes entries after three days, caches commit comparisons and coordinates concurrent builds with locks.
Other processes can take over an abandoned lock after 30 seconds. An unwritable cache only affects speed.

Waterline reads up to eight worktrees at once and builds up to four graphs concurrently. Set `WATERLINE_JOBS=N`
to adjust graph concurrency or `WATERLINE_STATS=1` to print Git process, graph build and cache hit counts to stderr, with
the time spent reading and linking the SQL of `[system]`.

## The agent hook

`waterline hook install` adds advisory hooks alongside existing settings in `.claude/settings.local.json` and
`.codex/hooks.json`. With `--global` it edits `~/.claude/settings.json` and `~/.codex/hooks.json` and limits
the hooks to worktrees of this repository. Open `/hooks` in Codex to trust a new hook. Each Waterline hook is
listed by name there (Waterline · Start session, Check edit impact, Check commit impact); a reinstall that adds the
names may ask you to review them again.

| Event | What the agent sees |
| --- | --- |
| Session start | A short guide. Waterline reads recently active worktrees in the background, newest first. |
| Before editing | Up to three lines on declarations another worktree changes or uses directly, including direct dependencies of the edited file. A Codex `apply_patch` counts for every file it adds or updates; one patch says at most four parts. |
| First edit of a route | The route's `--screen` view. |
| Before committing | A warning when a layout wraps every screen or a change draws on at least a quarter of the screens. Texts in a dictionary of [`[translations]`](#changed-translations) do not count toward it. With a feature map, the hook also flags new forbidden dependencies and load-time cycles. |
| Before finishing | Claude Code receives a short summary. Codex skips this event. |

The hook, `--brief`, `--review` and `--diff` with no value check the branch against the repo's
[default branch](#the-default-branch). A branch built on another one also counts the parent's changes. The start hook, the
hooks' summaries, `--brief` and `--review` then say so, and name the command that leaves them out:

```text
Includes 1 commit of feature/cards; to check this branch alone: waterline base feature/cards
```

That is the nearest local or `origin/` branch whose last commit this branch contains and the base does not. Nothing is
said while both branches are at the same commit, or when you chose the base with `waterline base` or `--diff BASE`.
In that worktree, `waterline base feature/cards` checks against the parent instead, and `waterline base --clear` goes
back to the default. `waterline base` shows the current base. Each worktree keeps its own, in `.git/waterline/base` (or the worktree's git directory). `--diff origin/main`
still checks the whole branch. `--conflicts` always compares worktrees against the default branch.

On a long branch the last edit is hard to find among the rest. When more than 12 files changed (in Rust, declarations),
`--review` says how many of them changed since your last commit, or in it when everything is committed. In Rust, those
come first in the list:

```text
Rust review · 31 declarations changed since main (1a2b3c4)
1 of them since your last commit; to review only that: waterline --review --diff HEAD
```

The hooks never block the agent. On current `main`, Waterline saves each worktree summary as it arrives in
`.git/waterline/others.json` and refreshes after a minute through the shared cache. Later edits can surface
findings that weren't ready for the first edit. Each finding appears once per session.
The latest full report lives in `.git/waterline/report.json`.

Hooks use the absolute path of the Waterline binary. Remove them with `waterline hook uninstall`.
Include `--global` if you installed them globally.

### Cloud sessions

For Claude Code cloud sessions, copy [scripts/agent.sh](../scripts/agent.sh) to `.claude/waterline.sh` in
your app repository. Run `sh .claude/waterline.sh --review`. The wrapper installs the pinned release on first
use after checking its SHA-256. Outside cloud sessions it uses `waterline` on `PATH`.

For cloud hooks, configure `.claude/settings.json` to call
`sh "$CLAUDE_PROJECT_DIR/.claude/waterline.sh" hook start` and the matching `edit`, `commit` and `stop` commands.
These wrapper hooks run only in cloud sessions. Where repository hooks aren't supported, put the
[verification rule](../README.md#give-the-agent-a-verification-rule) in your agent instructions.

## Adapters

Waterline detects the framework from the app's `package.json`. Set `adapter` to override it.

| Adapter | Screens | Layouts |
| --- | --- | --- |
| `expo-router` | Files under `app/` or `src/app/`, including `+not-found`. Other `+` files are skipped. Groups such as `(a)` disappear from URLs. A group like `(a,b)` places a route in several tab stacks. | `_layout` files. One in `(a,b)` also wraps the screens in `(a)` and `(b)`, as the router copies it into each. |
| `next` | App Router `page` files and Pages Router files outside `api/`. Group and `@slot` folders disappear from URLs. Waterline skips `_private` folders and intercepting routes. | `layout`, `template`, `loading`, `error`, `_app` and `_document` |
| `react-router` | Routes from `app/routes.ts` using `route`, `index`, `layout`, `prefix` or `flatRoutes`, plus flat file routes. | `layout()` routes, dot-prefix parents and `root.tsx` |
| `glob` | Files matching `screens`. The entry points are exports unused inside the file itself. | Files named by [`[[layout]]`](#layouts-without-a-framework) |

The default glob patterns cover `**/screens/**/*`, `**/*Screen.*`, `**/pages/**/*` and `**/*-page.*`
with `.tsx`, `.jsx`, `.ts` and `.js` extensions.

### Layouts without a framework

With `adapter = "glob"` no file name says what is a layout. Name the files that draw around the screens, such as the
header and footer of a site without React:

```toml
adapter = "glob"
screens = ["src/pages/**/*.ts"]

[[layout]]
file = "src/shell.ts"              # wraps every screen

[[layout]]
file = "src/docs/frame.ts"
screens = ["src/pages/docs/"]      # only these: globs, or a directory that ends in `/`
```

- Reports treat them as the layouts of any other adapter. A change to the header says that `src/shell.ts` draws it
  around every screen, and in `--review` any picked screen it wraps covers it.
- A layout may import the screens it wraps, as a hand-written router does. A change it reaches only through a screen
  counts for that screen, not for the layout.
- A file named here is not a screen, even when `screens` matches it.
- `--doctor` lists an entry whose file is missing or whose `screens` match nothing. The other adapters find layouts
  themselves and refuse `[[layout]]`.

### Addresses without a framework

With `adapter = "glob"` a screen is named by its path, such as `src/pages/pricing`. `[addresses]` gives it the address
people open:

```toml
[addresses]
"src/pages/*.ts" = "/*"                          # src/pages/docs/setup.ts is /docs/setup
"src/pages/costs-page.ts" = ["/pricing", "/de/preise"]
"src/pages/404.ts" = false                       # no address of its own
```

- The left side is a file, or a pattern with one `*` that stands for the rest of the path, folders included. Put the
  same `*` in the address. An `index` file is served at its folder: `src/pages/index.ts` is `/`.
- A file entry wins over a pattern, and a longer pattern over a shorter one. When no rule fits your names, list the files.
- A file with several addresses is one screen for each. Files with the same address are one screen.
- Write a part that varies in brackets: `"/blog/[slug]"`.
- Reports, `--screen /pricing`, `--scenarios` and `[[playwright]]` then use the addresses. A string in the code that is
  a whole address, such as `href: "/pricing"`, counts as a link to that screen. An address inside a longer string of
  HTML does not.
- A file without an address keeps its path as its name. `--doctor` lists an entry that matches no screen.

## Config

All keys in `waterline.toml` are optional. Paths are relative to the repository root.
An unknown key causes an error. Start with `waterline --doctor` to see which defaults need an override.

```toml
base = "main"
adapter = "expo-router"
app = "apps/mobile"
sources = ["apps/mobile", "packages/ui/src"]
routes = "apps/mobile/src/app"
hubs = ["apps/mobile/src/store/"]
ignore = ["**/__tests__/**", "**/*.test.*", "**/*.stories.*"]
platforms = ["web", "ios", "android", "native"]

[aliases]
"@/" = "apps/mobile/src/"

[packages]
"@acme/ui" = "packages/ui/src"
```

- `base` names the branch changes are checked against. Without it waterline finds the
  [default branch](#the-default-branch).
- `app` points to the package directory. The default is the first package with a recognized framework,
  starting at the root and then checking workspace packages in path order.
- `sources` defaults to the app and source directories of its direct workspace dependencies.
  Include any additional shared directories you need to trace.
- `routes` selects the routes directory or React Router's `routes.ts`. With `adapter = "glob"` use a
  top-level `screens` setting such as `screens = ["src/screens/**/*.tsx"]`.
- `[[layout]]` names the files that wrap screens when `adapter = "glob"`. See
  [Layouts without a framework](#layouts-without-a-framework).
- `[addresses]` gives the address of each screen file when `adapter = "glob"`. See
  [Addresses without a framework](#addresses-without-a-framework).
- `hubs` identifies shared state. Without this setting an imported store can make a change appear to
  draw on every screen. Check the suggestions from `--doctor`.
- `ignore` normally excludes tests, mocks and stories. `platforms` lists supported file suffixes.
- `[aliases]` adds to or overrides `tsconfig.json` paths. `[packages]` replaces package detection from
  `pnpm-workspace.yaml` or `package.json` workspaces. Map a package name to the directory containing
  the imported source files.
- `[translations]` names the JSON dictionaries and the functions that read them. See
  [Changed translations](#changed-translations).
- `[verify]` says what `--scenarios` cannot read from the source. See [Scenarios](#scenarios). `[verify.shown_on]` names
  [the screen that shows the main data](#the-screen-that-shows-the-main-data) for `--review`, and `queues` the
  [saves that wait for a connection](#a-save-that-waits-for-a-connection) for `--test-plan`.
- `[tests]` names Maestro flows, lists of manual checks and [packages to check on a device](#plan-the-tests). See
  [Maestro flows and manual checks](#maestro-flows-and-manual-checks).
- `[[playwright]]` maps existing Playwright specs to the routes and journeys they walk. See
  [Playwright specs](#playwright-specs).
- `[[refresh]]` declares things outside the app to refresh when a change reaches what they show. See
  [Refresh after release](#refresh-after-release).
- `[watch]` names the paths that only read although they are sent as POST. See [Watch a command](#watch-a-command).
- `[compiler]` makes `--review` say when a change stops React Compiler from compiling a component. See
  [What React Compiler skips](#what-react-compiler-skips).
- `[[guard]]` ties a text on a changed line to the tests that must run. See [Required tests](#required-tests).

## Architecture

Run `waterline --architecture` to inspect dependencies without editing the app. Add a feature map to
`waterline.toml` to define ownership and allowed imports.

```toml
[features]
# A trailing slash selects a directory. Other rules select one file.
shared = ["apps/mobile/src/components/ui/", "apps/mobile/src/theme/"]
workout = ["apps/mobile/src/components/workout/", "apps/mobile/src/app/workout/"]
programs = ["apps/mobile/src/components/program/"]

[features.allow]
workout = ["programs"]

# Optional: the files other features should import.
[features.entry]
programs = ["apps/mobile/src/components/program/index.ts"]
```

- **Feature pairs.** Waterline counts runtime and type-only dependencies separately. A feature can use
  itself, `shared` and the features in its allow list. `shared` can't depend on a feature. Disallowed
  edges show both declarations.
- **Entry files.** For a feature in `[features.entry]`, Waterline lists the imports from other features that load
  any other file of it, also where the pair is allowed. A feature without an entry is not checked, and neither are
  imports from unowned files. Naming one platform file of a set (`Sheet.tsx`, `Sheet.ios.tsx`) is enough.
- **Unowned files.** Files outside the map are grouped by directory. Waterline leaves them unassigned.
- **Fan-in and fan-out.** Find the files with the most runtime importers and those with the most imports.
- **Unused code.** Waterline starts at route files, screens and layouts. For unreachable files and
  declarations it reports possible reasons, including test-only references, unreachable callers, tooling
  and shared packages with external consumers. Review the findings before deleting anything.
- **Runtime import cycles.** Each group includes a shortest cycle through its first file by path.
  Load-time cycles come first, followed by cycles closed by dynamic `import()`. Type-only imports,
  references to or between SQL files and calls to edge functions are excluded.

Use `--architecture --diff [BASE]` to see only new forbidden edges, imports around an entry and cycles, with
counts for existing issues. The commit hook names the new ones too. Waterline reads the merge base into a
temporary directory, applies the same feature map and removes the directory afterwards. Overlapping owners and rules with no match fail validation on the current checkout.
The base tolerates unmatched rules and uses the first owner alphabetically for overlaps.

Add `--within <DIR>` to keep the report to one part of the repo, for example `--architecture --within packages/core/`.
It covers the files below that directory, the features that own files there, and the pairs, cycles and fan-in or
fan-out between those files. Imports that cross the limit are counted, with how many the map does not allow, and
a cycle that needs a file outside is left out. Whether code is unused is still checked against the whole app.
It also works with `--diff` and `--json`.

`--all` expands all edges, cycles and directories. Add `--json` for individual unowned files.
See the [JSON reference](json.md) for all fields.

## Limits

### Dynamic links and imports

Waterline recognizes literal route strings such as `router.push('/post/[id]')`. Paths assembled at runtime
can escape detection. Dynamic `import()` requires a literal path. Waterline follows names extracted through
destructuring, `.then((m) => m.f())`, `await import(...)` and `lazy(() => import(...))`.
When the symbol is ambiguous, it counts the entire module.

### Timing

A handler without JSX can qualify as `later` when passed to an `on*` prop or object key, `useEffect`,
`useLayoutEffect`, `useFocusEffect`, a timer or `addEventListener`. This also covers conditional expressions,
`&&`, `||`, `??` and local helpers called only from those contexts. Dynamic imports inside handlers still
count as drawing.

A callback returned from a hook or passed as a plain prop can have `unknown` timing. For a known child
component, Waterline follows the prop one hop through imports and re-exports. A call during rendering
counts as `render`. Handler-only use counts as `later`. Forwarding the prop again or wrapping the child in
a wrapper other than `memo` or `forwardRef` can leave the timing unknown.

### Platform resolution

A suffix-free import such as `./x` follows the platform-specific file where one exists. A plain file
handles the remaining platforms.

| Files beside `index.tsx` | Where the plain file runs |
| --- | --- |
| `index.web.tsx` | iOS and Android (`native`) |
| `index.ios.tsx` | Android and web (`not ios`) |
| `index.ios.tsx` and `index.android.tsx` | Web |
| `index.native.tsx` and `index.web.tsx` | Types only |

An explicit import like `./x.web` runs wherever the importer runs. An import that names an existing file with its
extension (`./x.tsx`) loads only that file, also wherever the importer runs. Route suffixes restrict the route itself.
Waterline recognizes `Platform.select` and simple `Platform.OS` comparisons (including constants) inside
`if`, ternaries, `&&` and `||`, also joined with other conditions: `Platform.OS !== 'web' && wide` holds on native only.
It doesn't infer platform limits from early returns or screen widths.

## How it is built

The [CLI](../src/) parses JavaScript and TypeScript with [Oxc](https://oxc.rs), resolves imports and builds
a declaration graph from each adapter's routes. [waterline-core](../core/) walks that graph in native Rust for
the CLI and in WebAssembly for the [offline map](../assets/map.html).

From the Waterline checkout, run the workspace tests and the same Clippy checks used in CI.

```sh
cargo test --locked --workspace
cargo clippy --locked --all-targets -- -D clippy::correctness -D clippy::suspicious
```

Each adapter has a [fixture app](../tests/fixtures/). Set `WATERLINE_ACCEPTANCE` to a private JSON file
outside this repository to run the [optional acceptance test](../tests/acceptance.rs).
After changing `core/`, run [scripts/build-wasm.sh](../scripts/build-wasm.sh) and commit the regenerated
`assets/waterline_core.wasm` alongside the change.

[Design overview](design/2026-12-20/architecture.md) · [Verification against TypeScript](verification.md)
