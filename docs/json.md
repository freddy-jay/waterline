# waterline JSON

Every command takes `--json`. This file lists the keys of each output. `tests/contract.rs` checks that every key
waterline prints is named here, so this list cannot fall behind the code.

## Versioning

- Every output starts with `schema`, `waterline` and `build`. `schema` is the format number. `waterline` is the version.
  `build` is the commit waterline was built from (`unknown` outside git).
- Before waterline 1.0 the format is `schema: 1` and its shape can still change. Read `waterline` and `build` to tell
  builds apart.
- From 1.0 on, a schema number is never reused. Within a schema, fields are only added. Any other change raises the
  number and is listed in this file with what a reader must change.
- A key that has no value is `null`, not left out. The exception is `broad`, which is present only when `true`.

## Shared shapes

- **id**: `file:name` for a declaration. A whole file, or a file's top-level code, has the file path as its id. An id
  is also a target: `waterline <id>` works. The `line` of changed top-level code is that of the first statement that
  changed; it is `null` when statements were only removed.
- **screen**: `id`, `url`, `section`, `tabs`, `files`. `url` is what to open. `id` is the route file without its
  extension.
- **chain**: a list of steps from the screen to the change. Each step has `file` and `declarations` (a list of `id`,
  `name`, `line`). A step through top-level code has one declaration: the file id, name `(top-level code)`, line
  `null`.
- **platform**: `null` (all platforms), `web`, `ios`, `android`, `native`, `not ios` or `not android`: the platforms
  on which a whole chain runs, from the route file through each import. A screen that no platform reaches is not
  listed. Earlier versions said `mixed` for that case.
- **timing**: `render` (drawn when the screen draws), `later` (only on an event or an effect), `unknown` (passed on
  in a way waterline cannot follow, such as a hook's return value).
- **graph**: `files`, `declarations`, `screens`, `layouts`, `adapter`, `commit` (the commit the graph was built at),
  `ms` (build time). `files` and `declarations` count the SQL of `[system]` only when the answer needed it.
- **layout hit**: `file`, `tier` (`draw` when the layout draws the change, `run` when it only runs it, such as through
  a side-effect import), `wraps` (how many screens it wraps), `platform`, `timing`. Impact output adds `chain`.

## Impact: `waterline <targets>` and `waterline --diff`

- `graph`
- `changed[]`: `file`, `declarations` (a list of `id`, `name`; `null` for a whole file), `note` (such as
  `imports, comments, types, local names or removed declarations only`, `adds members that no unchanged code reads: size.huge`, or
  `re-exports only`, `moved code only`, `removes top-level code: ` and how it started, or `new file`, which lists every declaration in it but not what it only
  re-exports or what moved there word for word)
- `draws[]`: a screen (`id`, `url`, `section`, `tabs`, `files`) plus `platform`, `timing`, `chain`
- `layouts_draw[]`, `layouts_run[]`: layout hits, split by tier
- `data[]`, `types[]`: screens that get the change only as shared state, or only as types
- `opened_from[]`: a reached screen that other screens link to: `screen` (a screen) and `from` (a list of screens,
  each with the `chain` to the link). `--screen` gives the same facts flat, as URLs.
- `unresolved[]`: imports in the changed files that waterline could not resolve
- `skipped[]`: `file`, `reason`
- `notes[]`: limits of the analysis that apply to this answer

## Rust: `waterline FILE.rs[:NAME]`

- `rust`: `packages`, `files`, `declarations`, `ms` (build time)
- `changed[]`: `id`, `path` (as code in another crate writes it), `kind` (`fn`, `struct`, `trait`, ...), `line`, `package`
- `users[]`: what uses it, nearest first: the keys of `changed[]`, plus `test` (it is a test), `distance` (1 is a direct
  use), `sure` (`confirmed` or `inferred`) and `chain`, the steps down to the change, each with `id` and the `line` where
  it uses the next one (`null` for the change itself)
- `unsure[]`: calls with the name of a changed method, on a value whose type is not clear: `id`, `line`, `name`
- `parse_errors[]`: `file`, `error`

### `waterline --review`

A repository that is Rust alone prints `base`, `merge_base` and `rust`. Beside an app, `rust` is one more key of the
[review](#review-waterline---review), only when Rust code changed. With `--compact` there are no chains.

- `changed[]`: the keys above, plus `new` (the base does not have it)
- `recent` (only when more than 12 declarations changed): as in the [review](#review-waterline---review), with ids in
  `changed[]`. `stacked`, beside `rust`, is the same too.
- `removed[]`: ids only the base has
- `no_code_change[]`: changed Rust files in which nothing runs differently: comments, imports, layout, or code moved word
  for word
- `other_files[]`: changed files that are not Rust code, or did not parse
- `data_files[]`: the changed files that Rust code reads, from where the review goes on as if that code had changed:
  `file`, `read_by[]` (`id`, `line` and `sure`: `inferred` when part of the path is only known when it runs, as in
  `data/{name}.csv`), and `may_be_read_by[]` (`id`, `line`): code that reads a file of that name in an unknown folder,
  which the review does not follow
- `reaches`: where the change comes out
  - `commands[]`: `command` (`shop report --dry-run`; the program alone when it needs no command or flag) and its `main`:
    `id`, `line`, `sure`, `chain`
  - `endpoints[]`: `endpoint` (`GET /price/{cents}`) and the function that answers it, with the same keys
  - `public[]`: functions that other crates can name: `name` and the same keys
  - `files[]` and `tables[]`: `file` or `table`, `sure`, `saved_by[]`, `read_by[]` and `read_by_tests[]` (the tests that
    read it, looked up only when `read_by` is empty), each `id` and `line`. In a file, `{name}` is a part known only when
    it runs. `written_by[]` (not on a table): the commands that write it, `command` (`shop report`) and `run` (`cargo
    run -- report`)
- `write_again[]`: what to run before the tests: `command` and `files[]`, the files of the repository, tracked by git,
  that it writes and that can change; in the order to run them, each after those that write what it reads
- `tests`: the tests that can run the change
  - `total`: every test in the repository
  - `recorded`: `null` without a record of [`waterline record`](#record-waterline-record), else its `commit` and
    `behind`, how many commits `HEAD` has since (`null` when the record is of another branch)
  - `start_with`: `command` and `tests[]` (ids) of the tests closest to the change by name, or `null`. Only when many
    tests start the program, and never with a record.
  - `run[]`: `command`, and its `tests[]`: `id`, `name` (as `cargo test` writes it; `null` when a macro makes several),
    `how` (`calls`, or `program` when it starts a program with a command that reaches the change), `sure`, `ignored`,
    `ran` (it ran the change when it was recorded; `null` without a record) and `chain` (`null` for `program`, and
    when the test ran the change in a way that the source does not show). Tests that ran the change come first, in
    commands of their own.
  - `untested[]`: ids of the changed functions that no test was found for. Without a record that is what the source shows:
    a test can still run one in another way.
- `usual_check`: the command whose gaps `builds_skipped` lists
- `builds_skipped[]`: `command`, `package`, `note` (what to install first, or why no command does it; else `null`), and
  `holds`, the code only that build has and that uses the change: `id`, `line`, `chain`
- `parse_errors[]`, and `ms` (build time)

### Record: `waterline record`

- `commit`: the commit whose tests ran
- `total` and `recorded`: how many tests were found, and how many are in the record
- `failed[]`, `slow[]`, `ignored[]`, `unseen[]`: the others: they did not pass in the copy, took longer than `--limit`, are
  marked `#[ignore]`, or ran no marked function. Each is `package directory|part of the cargo command|test`.
- `functions`: how many functions were marked, and `unmarked[]`, the ids of those that did not build with a mark
- `file`: where the record is, and `ms`

## Review: `waterline --review`

- `base`, `merge_base`: the branch compared against and its merge base; `null` when targets are given instead of a
  diff
- `compiler` (only with `review = true` in `[compiler]`, and when there is something to say): `skipped[]`, as in
  [`waterline compiler`](#skipped-waterline-compiler), of the functions that React Compiler no longer compiles, each with `new`
  (it was not there before), and `error`: why the compiler could not be asked, or null
- `stacked` (only when the branch holds commits of another branch that is not in the base): `on`, the nearest such
  branch, and `commits`, how many of its commits are counted here. `waterline base ON` leaves them out.
- `recent` (only when more than 12 files changed, and some of them since the last commit or in it): `diff`, what `--diff`
  takes to review those alone (`HEAD`; `HEAD~1` when everything is committed), and `changed[]`, those files
- `commit`: the commit the graph was built at
- `files[]`: `file`, `note`; one entry per changed file, however many targets name it
- `changed[]`: one row per changed declaration, or per whole changed file. Declarations of one file with the same
  reach share a row.
  - `id`: the row's first declaration, or the file for a whole file
  - `file`, `declaration` (name or `null`), `line`
  - `declarations[]`: every declaration in the row: `id`, `name`, `line`
  - `draws`: how many screens draw it; `later` and `unknown`: how many of those only later or unknown
  - `timing`: the earliest timing over its screens
  - `url_count`, `urls` (the first 10), `urls_more` (how many were cut)
  - `layouts_draw`, `layouts_run`: how many shared layouts draw it, and how many only run it
  - `data`, `types`: screen counts
  - `why`: `screen`, `chain`: one path, on the screen picked to check it
  - `broad`: `true` when it draws on at least half of all screens (and at least 8); it does not drive the pick
  - `changed_keys` (only for a dictionary in `[translations]`): the keys added, removed or with another value
  - `screens` (only with `--all`): `draws`, `data`, `types` (screens) and `layouts` (layout hits)
- `verify`: `ios`, `android`, `web`, each a list of `screen`, `platform`, `covers` (row ids). Opening the screens of a
  platform checks every row that reaches a screen on that platform.
  - `states` (only when there are some): the screen draws some of the rows it covers in branches that never render
    together (`if (wide) return <A/>`, then `return <B/>`), so one visit shows only one side. One entry per test:
    `test` (as written, without a leading `!`), `line` (of the test), `when_true` and `otherwise` (the rows drawn on
    each side: `id`, and `line` of the reference), `site` (the declaration that holds the test: `id`, `file`). Which
    side a platform or a screen width shows is not known.
  - `runs` (only when there are some): ids of the changed store actions a caller on this screen runs (see
    [Changed store actions](#changed-store-actions)). A store changed only in its actions is in no `covers`.
  - `copy` (only when there is some): the changed dictionary keys the screen was picked for. Each has `id` (the
    dictionary's row), `key`, `language` (or `null`), `match` (`literal`: the call names the key; `possible`: it may
    ask for it), `why` (what makes it only possible, else `null`), `call` (as written), `file`, `line`, and `also`
    (only when there are some): the other places the key is drawn, a shared layout or a screen with a less sure call.
    Each has `layout` (`file`, and `wraps`, the number of screens in it) or `screen` (its URL), and `match`, `why`,
    `call`, `file` and `line` of the call there
  - `file_only` (only when there are some): dictionaries in `covers` that the screen loads, with no changed key matched
    to it. Opening it does not check the changed copy.
  - `passes` (only when there are some, and only for a diff): an edit in a row it covers shows only where a caller passes
    some prop. One entry per such edit that this screen shows best: `id` (the row), `component`, `with` (what the call
    must have: `warning`, `no warning`, `size="lg"`), `shown` (`yes`: the call has it, written out; `value_unknown`: it
    is passed, with a value known only when it runs; `unknown`: a spread, a wrapper or a use that is not an element;
    `no`: no screen has it), `file` and `line` of the call (`null` for `no`).
  - `later` (only when `true`): the screen runs everything it covers only on an event or effect, and is not known to
    show what that writes. Opening it may show nothing of the change.
  - `look_first` (only when there is one; its URL with `--compact`): the screen to open before this one, which only
    starts the change. It shows the result, is one of the screens in `shows_result`, and does not itself run the change,
    so it has no entry of its own.
  - `started_by[]` (only when there are some): files of shared layouts that start a change no screen draws. This screen
    shows its result, and is then also in `shows_result`. The change is in `covers` (a store action: in `runs`) when such
    a layout wraps the screen, so that opening it starts the change; else it is in `uncovered`.
  - `no_result` (only when `true`): with `later`, the changes save or send something, and no screen was found that shows
    it.
  - `shows_result` (only when there is some): the changes it covers or runs write to a Zustand store, the query cache or
    a table, and screens outside this platform's list show what they wrote. Inferred. One entry per store, one for the
    cache and one for tables, those with a screen from `[verify.shown_on]` first, then the nearest writes: `kind` (`store`, `query cache`, `tables`), `store` (id, else
    `null`), `keys` (written, and read on the screens below: keys of the store or the cache, or names of tables), `any_key` (`true` when a write names no key waterline can read), `calls` (how many
    calls away the nearest write is; `0` is in the changed function itself), `on_suggested` (`true`: a screen of the list
    reads these keys too), `written_by` (ids of the changes),
    `after[]` (ids of functions that call a change and then write it for them, or write what it gives; usually empty), `screens[]` (`screen`, and `reader`: the id of the declaration that reads the store on it, the best first: those from `[verify.shown_on]`, then those that may draw the value)
    and `screens_more`
  - `not_followed[]` (only when there are some): functions that the changes call and that write to too many stores, none
    of them in `[verify.shown_on]`, so what they write is not in `shows_result`: `id`, `stores` (how many)
  - `other_callers` (only when there are some): declarations that use a changed function in a row it covers and that no
    screen of this platform's list draws: `id`, `uses` (ids of the changed functions), `screen` (the nearest that draws
    it), `screens_more` (how many more do). Not given for a `broad` row.
- `verify_same`: `true` when the three lists are the same
- `uncovered[]`: rows that reach a shared layout but no screen picked under it: `id`, `file`, `declaration`, `line`,
  `layouts` (layout hits), `contexts` (as in [`--impact`](#impact-across-the-system-waterline---impact)). When
  it writes something and it is not clear which one screen shows it, also `shows_result`, `not_followed` or `no_result`,
  as in `verify`
- `copy_to_verify[]` (only when there is some): changed copy no screen is known to show: `id` (the dictionary), `keys`
  (the ones no call on a screen may ask for), `reason` (why no key of the file was matched, else `null`),
  `run_time_calls` (how many calls take a key known only at run time, so may ask for any of `keys`) and `run_time_call`
  (the first: `call`, `file`, `line`, or `null`)
- `skipped[]`: `file`, `reason`

## Compact review: `waterline --review --compact`

One line, for an agent's context. The same answer as the review, with fewer keys.

- `base`, `merge_base`, `commit`, `stacked`
- `changed[]`: `id`, `file`, `declarations` (`id`, `name`, `line`), `timing`, `draws`, `url_count`, `urls`,
  `urls_more`, `layouts_draw`, `layouts_run`, `data`, `types`, `broad`, `changed_keys`
- `verify`: `ios`, `android`, `web`, each a list of `url`, `covers` (row ids)
  - `runs`: as in the review
  - `states`: as in the review, without `site`; `when_true` and `otherwise` are row ids
  - `copy`, `file_only`: as in the review
  - `passes`: as in the review
  - `look_first`: a URL, else as in the review
  - `started_by`, `later`: as in the review
  - `shows_result`: as in the review, with `url` in place of `screen`; the first 10 screens
  - `not_followed`: as in the review
  - `other_callers`: as in the review, with `url` in place of `screen`: the first 10, and `other_callers_more`
- `verify_same`
- `uncovered[]`: `id`, `layouts` (layout hits), `contexts` (as in the review, at most 10 `screens` with their `url`), and
  `shows_result`, `not_followed`, `no_result` as above
- `copy_to_verify[]`: as in the review
- `skipped`: a count

## Re-exports

With a diff, impact and `--review` answers (`--compact` too) get a `reexports` key when a changed line only hands on a
declaration (`export { x } from`, `export * from`) that is the same as before, or gives it a new name to import. These
are in no `changed` declarations and no counts. Each has `file`, `line`, `name` and `from[]`: the files that declare it,
or the package.

## Moved code

With a diff, the same answers get a `moved` key when a declaration came from another file. Each has `file`, `line`,
`name`, `from[]` (the files it was in) and `change`: `null` when it is the same code, which is then in no `changed`
declarations and no counts. Else it is a change: `edited`, `reads` (it names something that is not the same in its new
file; `reads[]` lists the names), `replaces` (a file that imports it used another declaration of that name before) or
`directive` (only one of the two files has one such as `'use client'`).

## Changed store actions

When a change is inside an action of a Zustand store, or a target names one (`store.ts:useBag.add`), the impact, review
and `--impact` answers get an `actions` key:

- `checks`: always `invocation`: a visit to a listed screen checks that the action runs, not what it changes elsewhere
- `list[]`, one per action:
  - `id` (`store.ts:useBag.add`), `declaration` (the store, or the slice that holds it), `action`, `line`
  - `status`: `called`, or `unresolved` when no screen is known to call it; `why` then says why, else `null`
  - `callers[]`: `id`, `line`, `handler` (`onPress` when it is handed to an event, else `null`), `through` (the actions
    and hooks between the caller and this action, the caller's side first)
  - `screens[]`: `screen`, `platform`, `timing`, `caller` (an id), `chain` (screen first, store last). Compact: the first
    ten as `url`, `caller`, with `screens_more`
  - `not_followed[]`: places that may run it and could not be followed: `id`, `line`, `why`

When the changed lines of a store cannot be matched to an action, its entry has `action: null` and is `unresolved`.

## Compare: `waterline --review --compare A B`

- `a`, `b`: `target` (as given), `ids` (the declaration IDs it names; a whole file is its path), `screens` (how
  many screens draw it)
- `groups[]`, always three, in this order: `group` (`both`, `a_only`, `b_only`), `screens`, `urls` (unique
  URLs), `example` (the first of `list`, or `null`), `list[]` (every screen: `id`, `url`, `platform`). A
  screen's `platform` in a group is the platforms that group holds it on: a screen can be in `a_only` for
  `ios` and in `b_only` for `web`. A group with no screen has `screens: 0` and an empty `list`.

## Built pages: `waterline --built OLD NEW`

- `old`, `new`: the folders as given
- `compared`: how many pages both builds have (a moved page counts). `changed`: how many of them differ. `files_only`:
  how many differ only in a file they name
- `changes[]`, each a set of differences found on exactly the same pages, the widest first:
  - `id`: a number, used in `covers`
  - `kinds`: `title`, `description`, `address` (canonical link, `og:url`, `hreflang` links), `share_text`,
    `share_image`, `text`, `image`, `structured_data` (JSON-LD), `order` (the same parts in another order), `markup`,
    `inline_style`, `inline_script`
  - `page_count`, `urls` (the first ten; every one with `--all`), `urls_more`
  - `pieces[]` (the first ten; every one with `--all`), `pieces_more`: `kind`, `name` (which head value: `og:title`,
    `canonical`; else `null`), `before`, `after`. One of them is `null` when nothing took its place. A value over 300
    characters is cut around the first difference, with `…`; `--all` prints it whole
- `check[]`: the pages to open to see every change: `url`, `file` (in the new build), `covers` (ids)
- `added`, `removed`: URLs. `moved[]`: `from`, `to`, `title` (the one title both pages have)
- `files[]`: changed files that pages name: `kind` (`style`, `script`, `file`), `before`, `after` (the same path when only
  the bytes changed; `null` when it is newly named or no longer named), `page_count`, `urls`, `urls_more`
- `unnamed_files`: paths of changed files no page names (`sitemap.xml`, a script another script loads)

## Scenarios: `waterline --scenarios`

- `commit`, `files[]` (`file`, `note`)
- `scenarios[]`, one per visit:
  - `id`: a stable name for the visit (`checkout-700-de-guest`)
  - `screen`, `path` (what to open; `null` when the URL has a parameter and `[verify]` gives no path), `platforms`
  - `viewport` (`width`, `height`) for the web, else `null`; `device` (`phone`, `tablet`) for iOS and Android, else `null`
  - `locale`, `role`, `state`: `null` when not known or not set
  - `needs[]`: what must hold for the changes in `covers` to draw: `test`, `holds` (`false`: it must not hold), `file`,
    `line`, `flags[]` (build flags the test reads through a constant: `name`, `value` as the source writes it, `line`).
    Changes whose tests exclude each other, or may, are in visits of their own. When a change draws in more than one way,
    these are the tests of one of them
  - `fields[]`: `element`, `name`, `numeric`, `max_length`, `value` (what to type), `file`, `line`
  - `sections`: what `[verify]` says must fit in the window: `each`, `below` (`null` without a bar), CSS selectors; `null`
    when not set, and for iOS and Android
  - `readable`: CSS selectors of the labels that `[verify]` says must be readable in full; empty when not set, and for iOS
    and Android
  - `covers`: ids of the changes this visit can show, one per changed declaration (a whole changed file is one), `why`
  - `uncertain_with[]`: ids of visits in the same window whose changes this one might also show. The source does not
    tell whether their tests can hold at once, so they are apart
  - `uncertain_needs[]`: ids in `covers` that draw here in a way that was not read, so `needs` may lack one of their tests
  - `switch`: the layout switch it starts at: `at`, `test`, `file`, `line`; `null` when there is none
- `states[]`: other states the change draws: `url`, `kind` (`loading`, `error`, `empty`, `disabled`, `offline`), `test`,
  `file`, `line`
- `roles_in_source`: roles the code compares with, when `[verify]` lists none
- `left_out[]`: `url`, `switches`: layout switches past the limit, not checked
- `never_shown[]`: `url`, `platforms`: where a test the change needs always fails on that screen, so no visit is planned
- `unplanned[]`: `url`, `change` (id), `needs[]`: a changed declaration that no visit shows, because the tests on its way
  exclude each other or fail in every window planned
- `copy[]` (only for a changed dictionary): `url`, `platforms`, `changed` (as `copy` in the review), `file_only`
- `copy_to_verify[]`: as in the review
- `uncovered`: ids of the changes no screen draws, and of the changed store actions no screen is known to call
- `skipped[]`: `file`, `reason`

## Tests: `--tests`

With `--tests`, the impact and review answers get a `tests` key:

- `test_files`: how many test files the graph holds
- `types_only`: `true` when the change is to type aliases and interfaces alone. No test runs them: run the type check
- `direct[]`, `integration[]`, `mocked[]`: `file`, `chain` (test first, change last). `integration` rows add
  `distance` (hops from the test to the change); `mocked` rows add `mock`, the id of the first mocked declaration on the
  chain, and their `chain` is the way the test would take without its mocks. `direct` and `integration` rows add
  `needs[]` when every way to the change sits behind a branch: what must hold on `chain` for the test to run it, as in
  a scenario's `needs[]`.
- `reads_source[]`: tests that read a changed file as text (`readFileSync` and the like) with its exact path, and no
  import edge: `file` (the test), `reads` (the changed file), `line` (where the test writes the path), `path` (as the
  test writes it), `certain` (`true` when the path is an argument of the reader call on that line, `false` for a
  possible guard, such as a list of paths read in a loop). A test can be here and in another group.
- `guards`: the tests that [`[[guard]]` rules](reference.md#required-tests) require:
  - `declared`: how many rules the config declares
  - `matched[]`: `rule` (its name), `tests` (as the rule lists them), `matches[]` (the first 10: `file`, `line`,
    `change`, `contains`), `matches_more`. `change` is `added`, `removed` (`line` is the number before the change) or
    `named` (in the code named on the command line)
  - `missing[]`: `rule`, `test`: tests that do not exist, for every rule; they are not in `run`
- `run[]`: one per `[system.run]` command that matches a test, then one per package for the other tests: `dir` (empty
  for the repo root, where a `[system.run]` command runs), `runner` (the `[system.run]` command as written, else
  `npx vitest run`, `npx jest`, or `null` when none is found), `command` (copyable), `files` (relative to `dir`). Mocked tests are left
  out; tests that read the source and tests that a guard requires are in.
- `playwright`: existing Playwright specs that may visit what the change reaches. Suggestions: they are in no other key
  and no count.
  - `suggested[]`: `file`, `coverage` (`inferred`: it opens the URL of an affected screen; `configured`: a
    `[[playwright]]` entry maps it), `visits[]` (`line`, `url` as the spec writes it, `by`: `goto`, or `address` when the
    spec checks the address after a click or a redirect, `screens`: the affected screens it opens), `routes[]` and `journeys[]` (`journey`, `step`): the mapped ones the change reaches, as written, with the first
    step it reaches. A configured spec can have `visits` too. A visit's `skipped` says whether a `test.skip` or
    `test.fixme` leaves it out. `skips[]`: those on the file and its visits: `line`, `when` (the condition as written,
    `null` for always), `reason`, `covers` (`file`, `describe`, `test`), `sometimes` (decided per browser or while the
    test runs, so the spec still counts)
  - `skipped[]`: the same rows, for specs whose visits are all skipped: no cover in a default run, and not in `run[]`
  - `run[]`: `dir`, `runner`, `command`, `files`, as in `run[]` above; empty when no Playwright setup is found
  - `unresolved[]`: what a `[[playwright]]` entry names that is not there: `spec`, `kind` (`spec`, `route`, `journey`),
    `name`, `reason`

A spec that imports the change is confirmed: it is in `direct` or `integration`, and `run[]` has it under its own
Playwright command.

With `--compact` the rows have no `chain`.

## Test plan: `waterline --test-plan`

- `commit`, `changed[]` (`file`, `names`, `note`), `skipped[]` (`file`, `reason`)
- `plan[]`, one per changed declaration, per changed action of a store, or per database object:
  - `id`, `file`, `line`
  - `parts[]`: for a database object, the ids of its changed columns, policies, triggers, grants and later changes, which
    have no row of their own; else empty. `parts_only`: only those changed, not the object itself
  - `form`: `component` (it holds JSX), `hook` (it calls hooks), `code` (any other function, class or object of
    functions), `value` (nothing in it runs), `sql` (a database object, whose paths are not read), `data` (a JSON file, which
    has none); `null` when the source could not be read
  - `level`: the lowest level that can take its paths: `unit` (call it) `component` (draw it) or
    `database` (run it in a database); `null` for a value or data
  - `paths[]`: the ways through it. `kind` (`if`, `ternary`, `and`, `or`, `fallback` for `??`, `switch`, `loop`,
    `catch`, `default` for a default value, `compare` for an order comparison outside a condition), `text` and `line` as
    written, `parts` (the operands when a condition joins several), `cases` and `has_default` (of a `switch`; else empty
    and `null`), `bounds[]` (order comparisons: `left`, `op`, `right`), `ends` (for an `if` or a `catch`: `returns`,
    `throws`, `continues`, `breaks` or `null`), `returns` (the value it returns there as written; over 40 characters in a
    short form, such as `<Loading …>` or `res.status(404).json(…)`;
    `null` when there is none), `changed` (`null` without a diff), `coverage`
  - `paths[].coverage`: with `--coverage`: `state` (`run`: every outcome the report tells apart ran, `partly`,
    `not run`) and `missing[]` (the outcomes that never ran: `holds`, `does not hold`, an operand or case as written,
    `default`, `left out`, `an item`, `it fails`). `null` when the report does not know the path. A report does not
    tell a default that was given, or a loop over nothing
  - `paths_unchanged`: with a diff, how many paths no changed line is in. They are left out of `paths` without `--all`
  - `callbacks[]`: the functions it hands a callback to that run it under conditions of their own: `id`, `line` (of the call),
    `paths[]` (as above; `changed` and `coverage` are `null`). With a diff, those with no changed line in the call are
    left out without `--all`
  - `by_position[]`: lists that are read with the index of another list, so the two are matched by position: `list` and `with`
    (as written), `line`, `has_id` (the items of `with` are seen to have an id), `changed` (`null` without a diff; without
    `--all`, those with no changed line in the code that runs per item are left out)
  - `mixed_by_merge[]`: merges that mix what the change makes two things: `fields[]` (what it changes while the id stays), `line`,
    `merge` (the declaration), `file`, `merge_line`, `by` (the field that the merge finds the copies by) and `combines[]` (the
    fields it makes from both copies)
  - `saved_by[]`: other code that saves the data it returns, nearest first, and what gets `only_id` of it last: `id` (a function, or an action of a store), `file`,
    `line` (of the call that saves it, or of the action or function when it writes a store), `to` (`database`, `device`,
    `store` or `request`), `store` (its id, else `null`) and `called_from` (what loads the data and hands it on; `null` when
    `id` loads it itself)
  - `saved_by_stopped[]`: ids of code that saves the data itself, one call after the three that are followed. What this
    code hands the data to is not read
  - `overwrites[]`: saves in it, or in what saves the data it returns, that write over what another device added: `kind` (`missing`:
    deletes the rows its list lacks, `replaced`: deletes rows and adds its own, `column`: sets a whole list), `of` (the table), `part`
    (the column, else `null`), `by` (an id) and `line`
  - `late_answers[]`: answers that it saves after a wait, though the value they were asked for may have changed: `store` (an id),
    `asks_with[]` (the keys it reads before the wait), `writes[]` (the keys it saves; empty when they could not be read), the lines
    `read`, `wait` and `write`, and `changed_by[]`, the code that changes the value, what clears it first: `id` (a function, or an action of a store),
    `line` and `clears`
  - `returns_unsaved[]`: for a database function, where it returns without saving: `when` (the condition as written), `why` (`unsaid`, `told`, `done_already` or `nothing_given`), `file`,
    `line`
  - `saves[]`: the functions in it that can stop with a part saved, or call a database function that may save nothing: `function` (its name, or `null`), `line` and `steps[]`, in
    the order they run:
    - `line`, `through` (the function called for it, else `null`), `transaction` (its saves are one transaction)
    - `saves[]`: `what` (`update orders`), `target` (`orders`, or `null`), `file`, `line`, `sure` (`false` when the source does
      not say whether the call saves), `returns_unsaved[]` (of the database function it calls, as above)
    - `stays[]`: the steps that stay saved when this one fails: `line`, `sure` (`false`: only if that step ran)
    - `looped`: it runs once per item, so what was saved for earlier items stays too
    - `goes_on`: the loop goes on with the later items after this step failed: `line` (what lets it: a `continue`, a check
      without a way out, a `catch`; `null` when there is no such line), `unchecked` (nothing looks at the result), `by` (the
      called function that returns after the failure: `function` and `file`, which `line` is in; else `null`) and `sure`
      (`false`: only after some failures, or, without a `line` and `by`, not clear from the called function). `null` when
      it stops, or the source does not show it
    - `together[]`: lines of the steps that run at the same time
    - `after_failure`: it runs only when another step failed; `undone_by[]`: lines of such steps that save to the same place
      as one in `stays[]`
  - `downloads[]`: loops that load page after page and keep nothing until the last one: `function` (the one inside the
    declaration that it is in, else `null`), `line` (of the loop), `kept_at` (the line that first uses the pages)
  - `skips[]`: items that a loop leaves out without a word when a read failed: `function` (as in `downloads[]`), `line` (of the
    condition), `read_at` (the line of the read), `error_seen` (`false`: the condition only asks whether there is data)
  - `tests[]`: `file`, `reach` (`direct`, `integration`, `mocked`: the test replaces the declaration), `via` (for
    `integration`: the first declaration the test itself uses), `mock` (for `mocked`: what it replaces), `needs[]` (as
    in [`--tests`](#tests---tests)) and `needs_more`, `cases[]` (`title`, `line`, `skipped`) and `cases_more`. `cases`
    are the ones that use the declaration or `via`; `null` when they were not read, as `via` is further away
  - `further`: other test files with some way to it, not looked at without `--all`
  - `beside[]`: when no test uses it directly, the test files that use something else of the same file
  - `meets[]`: what it uses itself that a test can leave real or replace: `id`, `kind` (`shared state`, `context`,
    `database`, `endpoint`, or `code` that one of `tests` mocks), `object` (for the database: `function`, `table`,
    `view`), `unmocked` and `mocked` (files of `tests`), `without[]` (tests that run it but mock a package it uses itself:
    `file`, `packages`; they are not in `unmocked`), `own_tests` (for the database and endpoints, where the other
    lists are empty: the test files that use it themselves)
- `types[]`: ids of changed declarations that are types alone
- `screens[]`: `url`, `later` (`true`: only an event or effect runs the change), nearest first; `layouts`: how many shared
  layouts draw it
- `playwright`, `guards`: as in [`--tests`](#tests---tests)
- `end_to_end`: what else opens the screens in `screens[]`:
  - `maestro[]`: `file`, `coverage` (`inferred`), `visits[]` (`line` in that file, `url`, `via`: the flow that holds the
    `openLink` when a `runFlow` leads to it, else `null`, `conditional`: it is in a block with `when` or `while`,
    `screens`)
  - `manual[]`: rows of the files in `[tests] manual`: `file`, `line`, `text`, `screens`
  - `unopened[]`: URLs of `screens[]` that no Playwright spec, flow or row is seen to open
  - `unclear[]`: address checks in Playwright specs that may be on one of those: `file`, `line`, `url` as written, `fits[]`:
    the screens it fits, empty when it can't be read
  - `missing[]`: paths in `[tests]` that are not there
- `same_answer[]`: functions that give the same "no" after a failure and for another reason, with a caller that acts on
  it: `id`, `file`, `answer` (`false`, `null` or `undefined`), `reasons[]` (`when` in words, `line`, `failed`) and
  `callers[]`: `id`, `file`, `gets` (the "no" that it gets), `through[]` (ids of the functions that hand it on), `loses`
  (whether it deletes, clears or signs out) and `acts[]` (`does`: `removes`, `empties`, `saves` or `asks`; `what`, `line`,
  `offered` when only a button of a question runs it, `compared_by_name` for `=== false`)
- `new_answer[]`: with a diff, functions that the change lets give a "no" that they did not give before, with a caller that
  takes the value for an older one, or lets it past a check that kept one out: `id`, `file`, `line`, `answer` and `callers[]`:
  `id`, `file`, `takes_it_for[]` (the older values), `changed` (the change touches the caller too, and it does not ask for the
  value), `through[]`, `loses` and `acts[]` as in `same_answer[]`, with the `condition` that decides and its `condition_line`.
  `gets_past` is that check: `condition`, `line` and `keeps_out[]`; then `takes_it_for[]` is empty and the two are `null`.
  Else `gets_past` is `null`
- `same_data[]`: each table, store or key on the device the change saves that other code uses too: `kind` (`table`, `store`, `device`), `name`, `keys[]`
  (what the change writes in a store, `*` for any), `changed[]` (`id`, `does[]`), `saved_by[]` (`id`, `line`, `does[]`:
  `insert`, `update`, `delete` or `write`, `screens[]`: URLs, `tests_with_both`: the test files that run it together with
  the change, neither mocked, or `null` when not looked up without `--all`) and `read_by[]` (`id`, `line`, `screens[]`)
- `risk`: `level` (`low`, `medium`, `high`: the worst of the declarations) and `reasons[]`, one per declaration above
  low: `id`, `level`, and
  - `saves`: it saves, sends or deletes data: `what`, `file`, `line` (`null` in SQL), `sure` (`false` when the source
    does not say whether the call writes); else `null`
  - `reaches[]`: `shared state`, `the database`, `an endpoint`, `a shared layout`, `24 screens` (more than 10)
  - `test_gap`: `null`, or `tests` (how many run it) and `all_mock` (what every one of them mocks; empty with no test)
- `run_twice[]`: ids of the declarations that save over the network, where a save can succeed while its answer is lost
- `sent_later[]`: queues on the device that send what the change is about: `kind` (`store` or `device`), `name` (`useOrders.finishes`
  when `[verify]` `queues` names one part of a store), `sent_by[]` (`id`, with
  the action after a dot when the store sends itself, and `line`; empty for a queue that the config names and whose sender was not found), `tables[]` (saved by both; empty when the change only sends for the queue or fills it), `changed[]` (ids) and
  `after_failed_send[]`, one per function that sends and part of a store: `by` (id), `file`, `part` (or `null`), `fates[]`
  (`failure`: `no_answer`, `server_error` or `refused`; `item`: `kept`, `dropped`, `moved` or `unclear`; `line` where it is
  dropped; `when`: the `condition` it depends on, whether it `holds`, its `file` and `line`; `to`: where it was moved),
  `drops_the_rest` (the line that also drops the items not sent yet, or `null`), `sends_again` (whether the items that
  arrived before it stay in the queue), `sent_with[]` (`insert`, `POST`; empty when no send was seen) and `skipped` (not
  looked at, because there are too many: each item is then `unclear`).
  `emptied_by[]` and `taken_out_by[]`: what takes all or some items out without sending them: `id`, `line`, `called_by[]`
  (ids; empty for a component)
- `removes[]`: what the change removes something from: `kind` (`table` or `store`), `name`, `changed[]` (ids), `columns[]` (new
  ones that record a removal), `put_back_by[]` (named after Undo) and `saved_by[]` (other code that adds to it, or saves it),
  both with `id` and `line`
- `mocked_packages[]`: npm packages the change uses that at least one of `tests` mocks: `package`, `used_by` (the
  declarations that use it: a changed one, or one at most two steps from it), `mocked` and `unmocked` (the tests that
  run what uses it, by whether it is seen to be replaced for them), and `in_setup` (those of `mocked` where a setup file,
  an alias in the test config or a `__mocks__` folder does it, not the test). React, React Native and the router packages
  are left out. `unmocked` is no proof that a test runs the package: a config that computes its values is not followed
- `device_checks[]`: what of the change only a phone or tablet shows: `feature` (`gestures`, `camera`, `iOS only`),
  `package` (`null` for code of one platform) and `used_by` (the changed declarations that use it, themselves or through a
  function that wraps it)
- `old_copies[]`: stores that `persist` keeps on the device, where a copy of an older version stays, when the change is to
  their state, their options or a type they are made with, not to actions alone, and an older version kept them: `id` and
  `on_device` (as in [`--data`](#data-waterline---data-name))
- `realtime[]`: new columns that can grow, in a table whose changes the app gets over Supabase Realtime: `id`, `column`
  (`orders.removed`), `type` and `heard[]` (`file`, `line`)
- `private`: the fields of [`[[private]]`](reference.md#where-a-private-field-leaves-private) that the change has to do with, both lists
  empty without them. `skips[]`: a place that some code sends to with the field while other code takes it out first: `field`, `kind`, `to`,
  `taken_out[]` and `leaves[]` (both as in [`--data`](#data-waterline---data-name)), `sometimes_taken_out[]` (as in `leaves[]`: sends that
  take it out in some cases or of a part). `never[]`: where a changed declaration lets a field go
  that the config says must not: as in `leaves[]`, with `field`. `unasked[]`: the same, where nothing from `asked_by` is asked first
- `coverage`: with `--coverage`, else `null`: `files[]` the report knows, `missing[]` it does not, and `stale[]`, changed
  after it was written, so not marked
- `guide`: how to read the plan

Nothing here is an expected result. Without `--coverage`, no test is known to take a given path.

## Impact across the system: `waterline --impact`

- `changed[]` (`file`, `names`, `note`; a `db:` or `entry:` target is its own `file`), `skipped[]` (files)
- `could_break[]`: entry points the change reaches at runtime, confirmed first: `kind` (`screen`, `endpoint`,
  `webhook`, `worker`, `job`), `name` (URL or entry name), `label` (the name with its tab stack, for a screen in
  several), `sure` (`confirmed`, `inferred`), `does` (for a change to tables or columns: `read`, `save` or both, what the
  entry point does with them; else empty), `who` (who would notice), `roles` (of the row-level security policies on
  the chain), `check` (how to check it by hand), `chain` (entry point first, change last)
- `layouts[]`: layouts the change reaches. A layout has no URL, so it is not in `could_break`, but a break in it shows on
  every screen it wraps: `file`, `sure` (`confirmed`, `inferred`, `through shared state`, `types only`), `platform` (as
  on a screen hit), `screens` (URLs of the screens it wraps on that platform) and `wraps` (how many), `who`, `roles`,
  `check` (one wrapped screen to open, or `null`), `chain` (layout first, change last)
- `contexts[]`: each context the change gives its value to from a shared layout, as its provider or as a function that the
  provider calls: `id`, `provider`, `calls` (how many calls away the provider is), `screens[]` (`screen`, `reader`: the
  id of the declaration that takes the value) and `screens_more`
- `fills[]`: each store (Zustand) that gets a value from the change, itself or through functions that hand it on: `id`,
  `keys[]` (`*`: not known which), `by` (the id of the declaration that writes it; with the action when that is the store),
  `calls` (how many calls away), `screens[]` (`screen`, `reader`: the id of the declaration that reads a key) and
  `screens_more`
- `kept[]`: each key the change saves on the device, itself or in functions it calls: `storage` (`AsyncStorage`,
  `SecureStore`, `localStorage`, `sessionStorage`, `IndexedDB` or `SQLite`), `key` (as text, `*` for a part the source does not tell), `calls`,
  `by[]` (`id`, `line`), `screens[]` (`screen`, `reader`, `key_known`: `false` when the two keys may differ, `later`: read
  only on an event or in an effect), `screens_more` and `layouts` (how many shared layouts read it)
- `passes[]`: each screen that the change passes route parameters to, itself or in functions it calls: `screen`, `calls`,
  `by[]` (`id`, `line`), `params[]` (`name`, `read_by`: the ids of the declarations that read it on that screen),
  `more_params` (`true`: it passes others that the source does not tell) and `unread[]` (the names that nothing was found
  to read there; empty when that is not sure)
- `refreshes`: the queries the change refreshes in the query cache (React Query, SWR), itself or in functions it calls:
  - `keys[]`: `key` (as text, `*` for a part the source does not tell; `null`: every query), `calls` (how many calls away
    from the change), `by[]` (`id`, `line`: where it is refreshed), `screens[]` (`screen`, `reader`: the id of the
    declaration that reads it there, `key_known`: `false` when the two keys may differ), `screens_more` (`0`)
  - `unread[]`: ids of declarations with a query whose key could not be read, which may show it too; `unread_more` (`0`)
- `through_shared_state[]`, `types_only[]`: the same rows as `could_break`, for entry points reached only through a
  `hubs` file or only through types
- `verify`: `test_files` (code and SQL tests in the graph), `tests[]` (`file`, `sure`: also
  `conditional`, when a branch on every sure way decides whether the test runs the change, `needs[]`: what must hold on
  `chain`, as in a scenario, `chain`: test first),
  `mocked[]` (`file`, `mock`: the first mocked declaration, `chain`: the way without the mocks; tests that reach the
  change only through a module they mock, left out of `run`), `guards` (as in [`--tests`](#tests---tests)), `run[]` (`command` with `{files}` or `{files:DIR}`
  filled in, `files` repo-relative, from `[system.run]`, and Playwright's own command for a spec that imports the
  change), `playwright` (suggested specs, as in [`--tests`](#tests---tests))
- `depends_on[]`: database objects and entry points the change uses: `id`, `name`, `kind` (`function`, `table`,
  `column`, `policy`, `trigger`, `view`, `job`, or `entry`), `sure`, `chain` (change first)
- `depends_through_shared_state[]`: the same rows, for what the change reaches only through a `hubs` file
- `unknown[]`: `at` (a declaration id), `why`: calls near the change that the readers could not follow

The `id` of a database node is `<migration file>:<name>`, such as `supabase/migrations/x.sql:save_order()`.

### Compact impact: `waterline --impact --json --compact`

One line, for an agent's context. What the change reaches and uses directly is listed in full, without chains. A part
that is left out is a number under the same key, so `0` always means none and a list is never cut without saying so.

- `changed[]`: as above; `skipped`: a count
- `could_break[]`: `target` (what `waterline --impact` takes to ask about it: a screen's route file, or `entry:NAME`),
  `kind`, `name`, `sure`, `does`, `roles`, `who`, `check`. For a screen `who` and `check` are `null`: open its `name`.
- `layouts[]`: as in the full answer, without `screens` and `chain`
- `refreshes`: as above, with at most 10 `screens` (`url`, `reader`, `key_known`) per key and 10 `unread`; `screens_more`
  and `unread_more` count the rest
- `contexts[]`, `fills[]`, `kept[]`: as above, with at most 10 `screens` (`url` in place of `screen`)
- `passes[]`: as above, at most 10 (`url` in place of `screen`)
- `through_shared_state`, `types_only`: counts of entry points
- `verify`: `test_files` (a count, as above), `tests[]` (`file`, `sure`: not those through shared state),
  `tests_through_shared_state` and `mocked` (counts), `guards` (as in [`--tests`](#tests---tests)), `playwright` (a count
  of the suggested specs, without the skipped ones), `run[]` (`command`), `tests_without_command` (how many of `tests` and the tests guards
  require no command runs). Unlike the full answer, `run` leaves out the
  tests that reach the change only through shared state, as the text does.
- `depends_on[]`: `target` (`db:save_item` for every overload of a function, `db:table profiles`,
  `db:profiles.name`, `entry:NAME`), `id`, `kind`, `sure`
- `depends_on_statements`: a count of the later statements about those objects (grants, alters)
- `depends_through_shared_state`: a count
- `shared_state[]`: the shared modules that the two shared-state counts go through, the most used first, at most 10:
  `id` (also a target), `could_break` and `depends_on` (how many of each go through it). `shared_state_more` counts the
  rest.
- `unknown[]`: the first 10, as above; `unknown_more` counts the rest

Run the same command without `--compact` for the chains and the parts left out.

## Lookalikes: `--lookalikes`

With `--lookalikes`, the impact and review answers get a `lookalikes` key: one entry per changed component.

- `of`: the component's id
- `candidates[]`: `id`, `name`, `file`, `line`, `screens` (how many screens draw it), `url_count`, `urls` (the first
  10), `shares` (components and hooks both use directly), `strength` (`parts` when `shares` is not empty, else
  `name`), `reason` (one line). Type aliases and interfaces are never candidates; a component on no screen is
  (`screens: 0`)
- `platform_variants[]`: the same component for another platform (same directory, file stem and export, another
  platform suffix: `Picker.ios.tsx` for `Picker.tsx`). Not lookalikes, and not in `candidates`: check them for
  parity. `id`, `file`, `line`, `platform` (`ios`, `android`, `web`, `native`, or `null` for the plain file),
  `screens`, `url_count`, `urls`

## Refresh after release: `[[refresh]]`

When `waterline.toml` declares `[[refresh]]` entries, the impact and review answers get a `refresh` key. The entries
are report-only: they are not screens, edges or tests, and no other key changes.

- `declared`: how many entries the config declares
- `entries[]`: the entries the change reaches, in config order: `name`, `parts` (the files or pages to refresh, as
  written), `made_by` (as written, or `null`), `reached[]`: one per declared use or journey the change reaches: `uses`
  (as written, or `null` for a journey), `journey` (as written, or `null` for a use), `step` (for a journey: the id of
  the step nearest the change; else `null`), `changed` (the id of the changed declaration it reaches) and `chain` (the
  declared declaration, or the step's, first, the changed one last; one step when it itself changed)
- `unresolved[]`: declared uses and journeys that name nothing: `name` (the entry), `uses`, `journey` (one of them is
  `null`), `reason`

With `--compact` the `reached` rows have no `chain`.

## Screen: `waterline --screen <url>`

- `graph`
- `screens[]`: a screen plus `components`, `logic`, `state`, `context`, `shared_ui` (each a list of `id`, `name`,
  `file`, `line`, `platform`), `layouts` (files), `opened_from` (URLs), `popups` (the surfaces it can show: `id`,
  `kind`, `name`, and `opener_found`: whether a control on this screen is known to open it), `opens` and `reached_from`
  (edges, below), `control_not_found` (the URLs in `opened_from` that no edge of `reached_from` leaves from) and, with `--all`, `built_from`

With `--diff BASE`, only what changed behind it: `base` (`ref`, `commit`: the one it was read against) and
`screens[]`, a screen plus:

- `changes[]`: the nearest first. `id` (null for a text), `kind` (`declaration`, or `text` for a key of
  `[translations]`), `name`, `file`, `line`, `tier` (`draws`, or `data` when it only runs through shared state or a
  side-effect import), `timing`, `platform`, `certainty` (`confirmed` or `inferred`), `chain`, `commits[]` (`id`,
  `subject`, the newest first), `uncommitted` (it also has edits that are not committed)
- `layout_changes[]`: the same, for the layouts that wrap the screen, without what is in `changes`
- `not_checked`: `packages[]` (`name`, `from`, `to`, `imported`: code behind the screen imports it), `lockfiles[]`,
  `imports_or_types_only[]` (files behind the screen where nothing else changed), `files[]` (changed files that
  waterline does not follow, without tests and Markdown), `texts[]` (why some changed texts are not placed),
  `texts_near` (always 0 for a screen)

`--surface <id> --diff BASE` answers `surface`: `id`, `kind`, `name` and the same lists. There, `texts_near` counts the
changed texts that a screen showing it asks for outside the popup.

## Texts: `waterline --screen <url> --texts` and `--surface <id> --texts`

- `screens[]`: a screen plus `shown[]`: what it says, then what each popup it can show says
- `surface` (with `--surface`): one entry of `shown[]`
- An entry of `shown[]`: `id` (`screen:<url>` or a surface id), `count` (of `texts`), `texts[]`, `aside[]` (texts in code that only
  runs behind it, such as a store or an effect, not known to show there; same fields)
- `texts[]`: `key` (null for text in the code; with `*` for each part made at run time), `text` (in the first dictionary
  that has the key, or as written with `{…}` for each value; null when not known), `values` (dictionary file to its
  text), `read` (false when the key is made at run time), `why` (null, or why the match is not certain or has no text),
  `call` (`t('cart.title')`, or null), `element` (its name, or null), `control` (whether the element is a control),
  `declaration`, `file`, `line`, `platform`

## Surfaces: `waterline --surfaces` and `--surface <id>`

- `surfaces[]`: `id` (`sheet:FinishSheet`, `alert:Workout/Finish this workout?`, `notice:streak`), `kind` (`sheet`,
  `menu`, `modal`, `alert`, `toast` or `notice`), `name`, `how` (`renders Sheet`, `draws Modal`, `calls Alert.alert`,
  `key of CARDS`), `declarations[]` (`id`, `line`), `screens` (how many show it), `url_count`, `urls`
- `edges[]`: every move the app makes, as below
- `problems[]`: the `[surfaces]` rules that matched nothing or clash, as text naming the part that failed
  (`notices: src/x.tsx:cards: src/x.tsx has no object ...`)
- `--surface <id>` answers `surface`: one entry as above plus `shown_on[]` (`url`, `id`, `platform`, `timing`,
  `chain`) and `opened_by[]` (edges)

An edge: `from` (the ids it comes from: `screen:<url>` for each screen that draws its declaration, and the popup it
is part of, and the notice whose card draws it), `to` (`screen:<url>` or a surface id), `via` (`push`, `replace`,
`link`, `opens` or `shows`), `trigger` (null, or
`element`, `label` and `key`: the translation key when the label came from one; `label` is null when the key is
not in the locale file), `declaration`, `file`, `line`

## Data: `waterline --data [NAME]`

Without a name: `list[]`, everything the app keeps: `kind` (`table`, `view`, `store`, `context`, `query` or
`device`), `name`, `id` (null for a query key and a key on the device), `saved_by` and `read_by` (how many declarations), `inside_database` (only the database itself reads it), `on_device`.

`on_device` is `null`, or for a store that `persist` keeps on the device: `names[]` (as the list prints them, `'cart'`; empty when
not known), `storages[]` (`AsyncStorage`, `IndexedDB`, or what the code calls a storage that is not known), `version` (`0` when none is
written, `null` when not known), `migrate` and `merge` (whether there is one, `null` when not known).

`private[]`: the fields of `[[private]]`, with `field`, `leaves` (in how many places it leaves the device), `never` (how many of
them are places where it must not go) and `also_named` (how many other declarations name it and were not followed to a send).

With a name: `private[]` (empty when it is no field of `[[private]]`), with `field` and `leaves[]`: `kind` (`request`, `database`,
`error report`, `event` or `log`), `to` (an address, a table, or the call), `under[]` (the keys it is sent under, such as a column), `id`, `file`,
`line`, `through[]` (the functions it goes through after `id`, the last one sends it), `named` (`false` when only its type says that it
may be there), `sometimes_taken_out_by[]` (what takes it out on another way through the same code),
`partly_taken_out_by[]` (what takes it out of a part, while the rest is not known), `may` (`never`, `allowed`, or
`unsaid` when the config says nothing), `asked` (`false` when a way leads there on which no function from `asked_by` is asked first;
`null` without `asked_by`, and for a send that is allowed or sometimes takes it out) and `unasked_from[]` (the declarations where those
ways begin, `id` itself when nothing that asks leads to it). `taken_out[]`: the sends that it is taken out of first, with `kind`, `to`, `id`, `file`, `line`,
`through[]` and `taken_out_by[]` (the declarations that do it; `id` itself when it does). `not_followed[]`: functions that send and are called from more places than were followed.
`also_named[]`: other code that names the field
and was not followed to a send, with `id`, `file`, `line`, `gives` (it gives the field back, so what uses it has it) and `used_by[]`.

And `data[]`, one for each kind that has it (empty for a private field that is nothing else):

- `kind` (`table`, `store`, `context`, `query` or `device`), `name`, `id`, `line`
- `saved_by[]`: `id`, `line`, `does[]` (`insert`, `update`, `delete`; `add`, `change`, `remove`, `empty` or `write` for a store, `refresh` for a query, `give` for the provider of a context,
  `add`, `change`, `remove`, `empty` and `write` for a key on the device),
  `lists[]` (`name` and `does[]`: the same for each list or value of a store; empty where that is not known),
  `keys[]` (of the store, `*` for any, or of the query cache; empty for a table), `started_by[]`
- `started_by[]`: `kind` (`control`, `effect`, `entry`, `load` for code that runs when its file loads, `unknown` when no
  control was found), `id`, `line`, `element`, `prop`, `label` and `key` (as in the `trigger` of an edge), `entry`
  (`job nightly`), `screens[]` (URLs that draw it), `layouts` (how many shared layouts draw it)
- `read_by[]`: `id`, `line`, `keys[]`, `live` (it draws again when the data changes), `screens[]` (URLs), `later[]` (those
  of `screens` that use it only on an event), `layouts`, `entries[]` (entry points that run it)
- `on_device`: as in the list
- `unread[]`: declarations with a query whose key could not be read, which may read it too

## Journeys: `waterline --journeys [FILE]`

- `ok`: every journey connects (the exit code is 2 when not)
- `journeys[]`: `persona`, `name`, `ok`, `steps[]`: `id`, `edge` (the edge from the step before, or null for the first
  step and a broken one), `problem` (null, `names no screen or popup`, `names <n> popups: ...`,
  `no edge from <id>`, or for a popup kind with nothing in `[surfaces]`, `no notices are configured; ...` or
  `no <kind> is configured; ...`)

## Covers: `waterline --covers FILE`

- `ok`: nothing is missing and `problems` is empty (with `--fail-uncovered` the exit code is 2 when not)
- `screens`, `popups`: `count`, `covered`, `skipped`, `missing`
- `missing[]`: `id`, `file`, `line` (null for a screen), `opened_from` (ids of screens and popups), `shown_on` (the
  screens that show a popup; null for a screen)
- `covered[]`: `id`, `by` (the names of the entries); `skipped[]`: `id`, `why`
- `problems[]`: `entry` (its name, or `skip`), `id` (as written), `problem` (`names no screen or popup`,
  `names <n> popups: ...` or `is also covered by ...`)

With `--diff BASE`, only the screens and popups with a change of their own:

- `base` (`ref`, `commit`: the one it was read against), `screen_count` (addresses in the app)
- `ok`: `missing` is empty (with `--fail-uncovered` the exit code is 2 when not)
- `changed[]`, popups first: `id`, `file`, `line`, `changes` (the names of what changed, those that show in the
  fewest places first), `opened_from`, `shown_on` (null for a
  screen), `by` (the entries that open it), `skipped` (the reason, or null)
- `missing[]`: the ids in neither list
- `again[]`: `entry` (its name), `through` (the changed ids it opens)
- `same_screen[]`: `entry`, `screens`: it opens a screen that shows a changed popup, but nothing that changed
- `broad[]`: `name`, `file`, `screens` (how many): changes on at least half of the screens, in none of the lists above
- `not_checked`: `behind[]` (names of changes that only run behind screens), and `packages`, `lockfiles`, `files` and
  `texts` as for a screen
- `problems[]`: as above; they do not change `ok`

## Top: `waterline --top`

- `graph`
- `top[]`: `draws` plus `file`, or plus `declaration` (an id) with `--by-declaration`

## Doctor: `waterline --doctor`

- `graph`
- `config`: `adapter`, `app` (`.` for the repo root), `sources`, `routes` (`null` for glob), `screens` (globs; `null`
  unless glob), `layouts` (`file` and `screens`, its globs or `null` for every screen; `null` unless glob), `addresses`
  (file or pattern to its list of addresses, empty for none; `null` unless glob), `aliases`, `packages`, `hubs`
- `unresolved[]`, `parse_errors[]` (`file`, `error`), `hub_suggestions[]` (`dir`, `files`)
- `screens[]`: the URLs found
- `warnings[]`: what to fix, such as no screens found, or a `[[layout]]` that names no source file or wraps no screen,
  or an `[addresses]` entry that matches no screen, or a `[verify.shown_on]` entry that names no store or no screen,
  or a `[verify]` `queues` entry that names no store or key, or a field, place or function under `[[private]]` or `[wrappers]`
  that does not exist
- `no_known_opener` (when there are screens): `screens_not_linked` (URLs no code links to), `screens_without_control`
  (URLs in the code of another screen, with no known move) and `popups_without_opener` (surface ids)
- `system` (with `[system]`, or server code that was detected): `detected` (what it was found by; empty when
  `[system]` is written), `migrations` (files read), `definitions` (count per kind), `entries` (count per
  kind), `sql_tests`, `unknown`
- `notices[]` (with `[surfaces] notices` only): `spec`, and `declaration` and `keys` when it matches, or `problem`
  naming the part that failed

## Init: `waterline init`

- `config`, `created`, `hubs`, `adapter`, `screens`, `files`, `unresolved`, `parse_errors`
- `hook`: `file` (Claude Code settings), `codex` (Codex hooks file), `added` (the entries); `null` with `--no-hook`

## Plan: `waterline --set NAME=FILE ...`

Without `--conflicts`:

- `sets[]`, in the order given: `name`, `screens` (how many draw it), `urls` (all of them), `data_urls` (the ones that
  only get it as data), `layouts[]` (`file`, `wraps`: how many screens a layout that draws it is around), `targets[]`
- `targets[]`, the widest first: `target` (as written), the same `screens`, `urls`, `data_urls` and `layouts` for it
  alone, and `only` (the URLs of screens no other target of the set draws on)

## Conflicts: `waterline --conflicts`

With nothing picked: `worktrees` (how many git knows), `since_seconds`, and `active`: each `name`, `path`, `branch`,
`head`, `idle_seconds` (since git last wrote its `HEAD` or `index`).

With sets picked:

- `base`: what each worktree is diffed against.
- `sets`: each `name`, `source` (`worktree`, `branch`, `pr` or `declared`), `branch`, `path`, `head`, `changed` and `removed` (ids:
  declarations the set changes, and declarations it deletes, renames or moves away), `same` (ids that are no change of
  their own: code moved word for word, by its old and its new place, and re-exports of the same code), `screens` (how many draw the
  change) and `graph`: `files`, `declarations`, `unresolved`, `parse_errors`, `ms` (build time when it was built),
  `cached` (`true` when the summary came from the cache and no graph was built in this run). `pr`: for a pull request,
  its `number`, `url` and `draft` (both `null` when it was named, not listed); else `null`. `outside_files`: how
  many files the set changes when none is in the graph; else `null`. `sql_files`: how many SQL files it changes. Without `--prs`, such a worktree is here only when
  Git cannot merge it with another one, else in `outside`. `base_conflicts`:
  with `--prs`, the files Git cannot merge into the base as it is now. `old_migrations`: the SQL files that it holds and the
  base has by now with another text.
- `prs`: with `--prs`, `repo` (`owner/repo`, or the remote when they were named), `count` (how many are compared),
  `older` (left out by `--since`) and `held` (left out because a worktree holds them: each `name` and `worktree`).
  `null` without it.
- `mine`: with `--mine`, the name of this worktree's set (`null` when it has no change in the graph: nothing is
  compared); `null` without `--mine`.
- `focus`: with `--focus`, the name of the planned set. Only pairs with it are compared: `conflicts` and `order` hold
  only the sets it meets (sets in one layer are not compared with each other), `order.independent` is that name or
  empty, and `sets` still lists every set it was compared with. `own`: this worktree's name, left out because the plan
  starts from it. Its set's `head` is the commit it starts from. `null` without `--focus`.
- `hint`: what to run instead when `--mine` has nothing to compare; else `null`.
- `clean`: picked worktrees with no changes. `outside`: picked worktrees whose changes are all outside the graph,
  each `name`, `path` and `files` (changed files). `skipped`: worktrees that could not be read, each `path` and `reason`.
- `conflicts`: each has `kind`:
  - `stacked`: `set` holds every commit of `on`.
  - `same`: `sets` (two names) and `declarations`, each `id` and `lines` (the line in each set, keyed by set name).
    `note`, only for Rust code that picks a command or a route, says why it sets no order.
  - `shared`: the same keys as `same`, for declarations both worktrees change in files that are byte-identical in
    both. It sets no order and never fails `--fail-on`.
  - `merge`: `sets` (two names) and what Git cannot merge when one lands after the other: `files` and
    `generated` (paths marked `linguist-generated`).
  - `builds_on`: code `set` changes uses `declaration` (`id`, `line`), which `on` changes; `chain` lists `{ id, line }`
    from the changed declaration to it (for a call between two branches' SQL, the last `id` is the name alone); `note` is `null` or why the use is weak (`via a hub`, `types only`, `later`,
    `side-effect import`, `timing unknown`; in Rust code `inferred`, `through a saved file or table`,
    `only through a choice of command or route`), or `in any order` for SQL that calls a function `on` changes: the two
    coordinate, and `--fail-on builds-on` counts it; `more` counts the other declarations of `on` it also uses.
  - `sql`: two migrations define one database object. `sets`: the one whose change is lost and the one that stays, where
    `null` is the base. `object` (as shown), `type` (`function`, `view`, `policy`, `trigger`, `constraint`, `table`,
    `column`), `problem` (`replaced`; `back`: dropped, then defined again; `dropped`: defined, then dropped; `twice`: both
    add it) and `definitions` (`file` and `line` of each, in the order of `sets`). For `replaced`: `start` (where the lost one
    began, or `null`), `missing` (`text` and `line` of what it added) and `back` (text it took out that the other still
    has). `by_name`: `false` when the one that stays runs last only on a database that already has the other.
    `refused`: Postgres refuses the one that stays, since a function can't be replaced by one that gives back something else.
  - `relies`: what `set` relies on and `on` changes, in any merge order. `subject` (as shown), `field`, `changed` and
    `relies` (`file` and `line` in each), and `reason`: `whole_object` (with `written`, where `on` sets the field, and
    `without`, the fields the comparison leaves out), `left_out` (with `to`, the call that the result is passed to, and
    `part`, the key it is put under there, or `null`),
    `stored_shape` (with `key`, and `new_fields`, what `on` newly writes there) or `dropped` (`on` drops a database object,
    `field` is its name, and `in` the definition of `set` that uses it).
  - `screen`: `sets` and `screens` (ids) that both draw on a platform they share (an iOS-only and a web-only change never meet), with no strong chain between them. `layout` is `null`, or
    `file`, `platform` (`null` for every platform) and `set` when one set draws a layout that wraps screens the
    other draws. When both draw the layout, `set` is `null` and `screens` is empty: any screen under it shows both.
- `order`: `advisory` (always `true`), `layers` (lists of set names; each layer can run in parallel), `coordinate`,
  `after` (layers of sets that wait on the ones that coordinate), `independent`, and `partly` (they change SQL, which is
  only partly compared, and have no finding or are in one layer with another set that changes SQL).
- `uncertain`: each `set` and `reason`, when its graph has unresolved imports or parse errors.

## Architecture: `waterline --architecture`

- `base`, `merge_base`: with `--diff`, the base and the commit compared; else `null`.
- `within`: with `--within`, `dir` (repo-relative, ending in `/`), `from_outside` and `to_outside` (pairs of files with
  an import that crosses the limit) and, of both, `not_allowed` (by the feature map) and `entry_bypasses` (how many go
  around an entry file); else `null`. Everything below is then about the files in `dir` only.
- `files`: source files in the graph (assets left out).
- `features`: each `name` and `files` (how many it owns).
- `unowned`: `count`, `dirs` (each `dir` and `files`) and `files` (every unowned file with `--all`, else `null`).
- `pairs`: one per pair of features with a dependency: `from`, `to`, `allowed`, `value` and `types_only` (file
  edges of each kind), `new` (with `--diff`, edges not in the base; else `null`) and `edges`, each `from` and `to`
  (declaration ids), `types_only` and `new`. `edges` lists a pair that is not allowed (with `--diff`, only its new
  edges), and every pair with `--all`.
- `entry_bypass_count`: every import that goes around the entry files of the feature it enters (`[features.entry]`);
  0 with no entry files. `entry_bypasses`: each `from` and `to` (features), `edge` (its `from` and `to`: declaration
  ids, or files when no declaration makes the import) and `new` (with `--diff`; else `null`). With `--diff` and no
  `--all`, only new ones are listed.
- `unused`: code nothing reaches from the entry points (every file under the routes directory, screens and
  layouts); candidates to review, never to delete. `entries` (entry files), `files` (each `file`, `feature` and
  `reason`: `no_incoming`, `unreachable` (only unused code references it), `test_only` (a test file imports a path ending in its name),
  `tooling` (in the app package outside the routes' source root: config, plugins, scripts) or `package` (in a
  workspace package, which code outside the graph may use)), `declarations` in used files that nothing references
  (each `id`, `line`, `reexport` and `named_in_test`), `unresolved` (imports not found, which can hide a use) and
  `test_files` (test files searched for names). `file_count` and `declaration_count` always; with `--diff` the
  `files` and `declarations` lists are `null` unless `--all` (unused code is not compared to the base). A declaration
  named `global` (`declare global`) is never listed; `named_in_test` needs a test that imports its file and names it.
- `fan_in`, `fan_out`: the 25 source files (all with `--all`) with the most source files importing them, or
  that they import, at runtime: each `file`, `feature` (`null` when unowned), `in` and `out`.
- `cycle_count`: every runtime import cycle. `cycles`: load-time cycles first, then those only a dynamic `import()`
  closes; each `files` (how many in the set), `path` (one shortest
  cycle through its first file by path, that file again at the end), `lazy` (closed only by a dynamic `import()`) and `new` (with `--diff`: no base cycle holds all its files). With `--diff`
  and no `--all`, only new cycles are listed. References to and between SQL files, and calls
  to edge functions (`.functions.invoke('x')`, a function URL), are not imports: they are in `pairs`, never in `cycles`,
  `fan_in` or `fan_out`.

## Watch: `waterline watch`

- `command[]`, `exit` (its exit code), `ms`, and `processes`: how many sent a request or drew
- `requests`: `total`, `by_tests` (sent by the tests themselves or by the script that
  opens the pages, not judged), `unclear` (sent as POST, taken for
  saves because nothing tells that they only read), and two lists. Each entry has `method`, `path`
  (`:id` for an id), `query[]` (names only) and `code[]` (`name`, `file`, `line`, the nearest first; empty when no file of
  the repo is known).
  - `again[]`: the same read with nothing saved in between: `times` (not needed), `most` (in one test or process), `together`
    (of `times`, sent before the first had its answer), `ms`
  - `loops[]`: one request for each item: `runs`, `most` (requests in one run), `one_by_one` (each waits for the one
    before), `ms`
- `redraws`: `drew` (component redraws), `idle` (of these, how many drew the same), and two lists of components that drew by
  themselves, `nothing_changed[]` and `much_for_little[]`. Each entry has `name`, `code` (`name`, `file`, `line`, or null),
  `times`, `drew` and `idle` (all times together), `most` (components in one update), `ms`, `why` (`what`: `state` or
  `context`, `fields[]` that changed, `equal`: another object that holds the same), `compiled` (by React Compiler; null: not known), and in `much_for_little` often `along`: the
  component that costs most, with `code`, `times`, `idle` and `new_props[]` (empty: `memo` skips it)
  - `compiler`, null when nothing drew again: `state` (`compiled`: some components were, `not_compiled`: none, `both`: the
    same component ran both ways, `unknown`), `compiled` of how many `components` of the app, and `used_in`: the config file
    that names React Compiler, or null
- `taps[]`: from a tap to its visible result in the pages Playwright opened, the slowest first: `element` (its tag), `test_id` (or
  null), `code[]` (the components of the app around it, the nearest first; one that several places use has the line that uses it), `times`, `ms` (the middle one), `most`, `first`
  (until the first change), `waited` (of `ms`, with a request open), `requests`, and `unfinished` (times the page was left before
  the last answer)
- `notes[]`: what to know about the run: `release` (React ran in its build for release), `no_map` (a page's
  script has no source map), `lost_map` (it names one that can't be read), `strict_mode` (React's development build ran with
  Strict Mode on), `not_compiled` (a config file names React Compiler, which compiled nothing that ran: the redraws are
  not those of the shipped app) and `no_code` (no file of the repository was in what ran: give `--repo`)

With `--times` the lists are those of the last run, and `exit` is the first code that was not 0. With `--against` there is also
`compared`: `runs_before`, `runs_after`, `same_command` (false: the runs before were of another command, not only on another directory), and four lists, `totals[]`,
`worse[]`, `unsure[]` (higher now, by too few runs or too small a gap to be sure) and `better[]`. Each entry has `what` (`idle`: components drawn for nothing, `again`: reads that were not needed,
`loop`: requests sent one for each item, `tap`: ms from a tap to its result, in the runs that have it, and in the totals `total_idle` and `total_requests`), `name`, `code`, and one number for
each run in `before[]` and `after[]`. `reached` is false when neither its code nor what it uses changed, and null when that is not known.

## Skipped: `waterline compiler`

- `compiler`: the version of React Compiler, or null; `used_in`: the config file that names it, or null; `ms`; `screens`: how
  many the app has; `compiled`: how many components and hooks were compiled
- `skipped[]`: those that were not, the most used first (with `--screen` the least used first) and the ones turned off last: `name`, `file`, `line`, `screens` (how
  many use it), `turned_off` (a directive such as `use no memo`), and `why[]`: `line`, `reason` in the compiler's words, `rule`:
  the compiler's name for the kind of reason, both `line` and `rule` null when it names none
- `unread[]`: files that Babel could not read: `file`, `error`

## Errors

- `error`: the message. The exit code is 1.
