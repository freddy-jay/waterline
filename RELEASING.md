# Releasing

Cut a release after each batch of merged fixes, so the install script (and every cloud session using it) gets them.

1. On a branch: set `version` in `Cargo.toml` and `core/Cargo.toml`, and the `waterline-core` dependency in `Cargo.toml`
   (`"=X.Y.Z"`), to the new `X.Y.Z`. Run `cargo build` (updates `Cargo.lock`), and merge it by PR.
2. Real-app check: on at least one real app you work on, run `scripts/compare.sh OLD_BIN NEW_BIN REPO [--config FILE]
   TARGET...` with the last release and a build of `main` (`cargo build --release`), naming a shared component, a
   store and a screen file as targets. It runs doctor, top, architecture and each target with both and lists
   what changed. Read every `CHANGED` diff: each must be one a merged change meant to make. Anything else is a bug to
   fix before the tag. Keep each app's targets in your own notes, not in this repository.
   Then ask whether the reports still agree with each other there: `scripts/agree.py NEW_BIN REPO [--config FILE] --sample
   60`. It asks six reports about the same files and lists answers that cannot both be right. CI runs it on the test apps
   only.
3. Full checks on the exact `main` commit you will tag: `cargo test --locked` and `cargo clippy --locked --all-targets --
   -D clippy::correctness -D clippy::suspicious`. A PR can merge without being up to date with `main`, so two PRs that
   only break together show up here first. Run this on an Apple silicon Mac: CI tests on Linux only, and nothing else
   tests macOS before the release is out.
4. Tag that commit: `git tag -a vX.Y.Z -m "waterline X.Y.Z" && git push origin vX.Y.Z`. The Release workflow builds
   the binaries (the macOS one on Linux, with Zig) and publishes them with `SHA256SUMS`, then publishes both crates to
   crates.io ([how](#publishing-to-cratesio)). A version on crates.io can be yanked, never replaced or deleted. A pushed
   `v*` tag cannot be moved or deleted either, and a published release keeps its files: to fix one, release the next
   version.
   Its `macos-test` job does not block publishing, and GitHub may cancel it when no macOS runner is free. If a test fails
   there, fix it on `main` and release the next version.
   Then download the macOS binary and run it on a Mac: `waterline --version`, and one report on a real app.
5. On a branch: in `scripts/agent.sh`, set `VERSION=X.Y.Z` and the three sums from the release's `SHA256SUMS`. Check
   that it installs (for example in a Linux container with `CLAUDE_CODE_REMOTE=true sh scripts/agent.sh --version`),
   and merge it by PR.
6. Repositories that copied `scripts/agent.sh` as `.claude/waterline.sh` copy it again.

Between releases, maintainers run `main` on their own machine (`cargo install --path . --locked` after each merge), so
real use finds problems before a release does.

## Publishing to crates.io

The Release workflow's `crates` job publishes with a short-lived token, so there is no token to store. crates.io accepts it
because both `waterline` and `waterline-core` list a GitHub trusted publisher in their settings: owner `freddy-jay`,
repository `waterline`, workflow `release.yml`, no environment. Renaming that file means changing both.

If the job fails, fix the cause and rerun it: it publishes only what is missing.
