# Releasing

Cut a release after each batch of merged fixes, so the install script (and every cloud session using it) gets them.

1. On a branch: set `version` in `Cargo.toml` and `core/Cargo.toml` to the new `X.Y.Z`, run `cargo build` (updates
   `Cargo.lock`), and merge it by PR.
2. Tag `main`: `git tag -a vX.Y.Z -m "waterline X.Y.Z" && git push origin vX.Y.Z`. The Release workflow builds the
   binaries and publishes them with `SHA256SUMS`.
3. On a branch: in `scripts/agent.sh`, set `VERSION=X.Y.Z` and the three sums from the release's `SHA256SUMS`. Check
   that it installs (for example in a Linux container with `CLAUDE_CODE_REMOTE=true sh scripts/agent.sh --version`),
   and merge it by PR.
4. Repositories that copied `scripts/agent.sh` as `.claude/waterline.sh` copy it again.
