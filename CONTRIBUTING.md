# Contributing

## Issues

Use one of the issue forms: Bug, Wrong result or Feature request. Agents filing with `gh issue create` write the
body with the form's sections as `### Heading` lines:

- Bug: `### Version`, `### Command`, `### Output`, `### Expected` (and `### Setup` if it helps)
- Wrong result: `### Version`, `### Kind`, `### Command`, `### What it said`, `### Evidence` (the file:line chain
  that proves the right answer)
- Feature request: `### Problem`, `### Proposal`

An issue without these gets the `needs-form` label and a comment until it is edited. This repository is public: give
file paths, symbol names and small renamed examples, never private source code, data or secrets. Security issues go
to [private vulnerability reporting](https://github.com/freddy-jay/waterline/security/advisories/new).

## Pull requests

Fill in the pull request template. `cargo test` must pass, and so must `python3 scripts/agree.py target/debug/waterline
examples/shop tests/fixtures/*`, which checks that the reports agree with each other.

A new report joins `scripts/agree.py` in the pull request that adds it. When two reports were found to disagree, add the
shape of code that showed it to `tests/fixtures/awkward`.

The `speed` check counts the work each report does on a made-up app, before and after the pull request, and fails when
one does over 3% more. Make it cheaper, or say in the pull request why it is worth it: the check does not block a merge.
On Linux with valgrind, `python3 scripts/speed.py OLD NEW` does the same for two binaries. A new report joins its list.
