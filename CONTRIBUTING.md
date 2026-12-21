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

Fill in the pull request template. `cargo test` must pass.
