# Security policy

## Reporting a vulnerability

Please report security issues privately through GitHub's
[private vulnerability reporting](../../security/advisories/new) for this repository. Do not open a public issue.

Expect an answer within 7 days. Please include the version (`waterline --version`), what you ran, and what happened.

## Scope

waterline reads a repository's source files and git history on your machine and writes only to:

- `.git/waterline/` (the agent hook's state),
- `waterline.toml`, `.claude/settings.local.json` and `.codex/hooks.json` when you run `waterline init` or
  `waterline hook install`, and `~/.claude/settings.json` and `~/.codex/hooks.json` with `waterline hook install --global`,
- the file you name with `--html`,
- a temporary directory for `--architecture --diff`, removed when it ends.

It makes no network requests. The HTML map (`--html`) is a single self-contained file. Reports about waterline running
code from the analysed repository, writing outside these places, or leaking file contents are in scope.

## Supported versions

Only the latest release gets fixes.
