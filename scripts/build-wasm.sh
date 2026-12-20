#!/bin/sh
# Builds the engine for the HTML map into assets/waterline_core.wasm, which the CLI embeds.
# Run it after any change to core/, then commit the .wasm with the change.
set -eu
cd "$(dirname "$0")/.."
rustup target add wasm32-unknown-unknown >/dev/null
# The .wasm is committed: keep the builder's home directory out of the panic paths it holds.
RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=~" cargo build -p waterline-core --target wasm32-unknown-unknown --profile wasm
cp target/wasm32-unknown-unknown/wasm/waterline_core.wasm assets/waterline_core.wasm
ls -l assets/waterline_core.wasm
