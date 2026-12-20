# report: test specification

## Unit tests
- **chain_text**: hops in the same file merge (`a.tsx:A>B`).
- **no_colour_off_tty**: piped output has no escape codes.

## Integration contract tests
- **json_schema**: JSON output on a fixture has every documented field and `schema: 1`.
- **html_map**: `--html` on a fixture writes a page with every template marker filled, the graph JSON and the WASM engine (`tests/expo.rs`). The page runs the same engine as the CLI, so it needs no parity test of its own.

## Boundary tests
- **fail_over**: `--fail-over 1` exits 2 when two screens are reached, 0 otherwise.
- **unknown_file**: a path outside the graph prints an error and exits 1.

## Behavior tests
- **cli_end_to_end**: run the binary on each fixture app and compare text output with a snapshot.
