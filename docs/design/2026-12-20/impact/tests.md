# impact: test specification

## Unit tests
- **draws**: a component used by two screens reaches both, with chains screen-first.
- **hub_blocks**: a change reached only through a store file is in the data tier, chain names the hub.
- **hub_as_start**: a change inside the store walks normally (draws).
- **types_only**: a type imported with `import type` puts screens in the types tier only.
- **first_tier_wins**: a screen reached by value and by type is listed once, as draws.
- **layout_once**: a change drawn by `_layout` is one layout entry with its wrap count, not one per screen.
- **linked_from**: a screen whose code holds `'/post/' + id` style literal (`/post/*`) is listed as opening `/post/[id]`.
- **platform_tag**: a chain through `Foo.web.tsx` only is tagged `web`.

## Integration contract tests
- **closures**: `--screen` closure contains the screen's files and stops at hubs.

## Boundary tests
- **no_start**: empty starts give an empty report.
- **unknown_symbol**: `file:nope` is an error, not an empty result.

## Behavior tests
- **acceptance**: on a real app (opt-in: `WATERLINE_ACCEPTANCE` names a JSON file of targets and expected counts, kept outside the repo) every count matches.
