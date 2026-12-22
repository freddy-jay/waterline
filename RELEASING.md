# Releasing

Cut a release after each batch of merged fixes, so the install script (and every cloud session using it) gets them.

1. On a branch: set `version` in `Cargo.toml` and `core/Cargo.toml` to the new `X.Y.Z`, run `cargo build` (updates
   `Cargo.lock`), and merge it by PR.
2. Real-app check: on at least one real app you work on, run `scripts/compare.sh OLD_BIN NEW_BIN REPO [--config FILE]
   TARGET...` with the last release and a build of `main` (`cargo build --release`), naming a shared component, a
   store and a screen file as targets. It runs doctor, top, architecture and each target with both and lists
   what changed. Read every `CHANGED` diff: each must be one a merged change meant to make. Anything else is a bug to
   fix before the tag. Keep each app's targets in your own notes, not in this repository.
3. Full checks on the exact `main` commit you will tag: `cargo test --locked` and `cargo clippy --locked --all-targets --
   -D clippy::correctness -D clippy::suspicious`. A PR can merge without being up to date with `main`, so two PRs that
   only break together show up here first. CI tests on Linux only, so run this on a Mac if you can.
4. Tag that commit: `git tag -a vX.Y.Z -m "waterline X.Y.Z" && git push origin vX.Y.Z`. The Release workflow runs
   the tests on macOS, builds the binaries and publishes them with `SHA256SUMS`. If the macOS tests fail, nothing is
   published: fix it on `main` and release the next version.
5. On a branch: in `scripts/agent.sh`, set `VERSION=X.Y.Z` and the three sums from the release's `SHA256SUMS`. Check
   that it installs (for example in a Linux container with `CLAUDE_CODE_REMOTE=true sh scripts/agent.sh --version`),
   and merge it by PR.
6. Repositories that copied `scripts/agent.sh` as `.claude/waterline.sh` copy it again.

Between releases, maintainers run `main` on their own machine (`cargo install --path . --locked` after each merge), so
real use finds problems before a release does.
