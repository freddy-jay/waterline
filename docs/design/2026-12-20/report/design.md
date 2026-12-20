# report

## Functional responsibilities
The CLI: flags (`<file>[:symbol]...`, `--diff`, `--screen`, `--top`, `--json`, `--html`, `--fail-over`, `--doctor`,
`--repo`, `--config`, `--all`), text output grouped by section with chains, colour only on a TTY, stable JSON, the HTML
map (template and WASM engine embedded with `include_str!` and `include_bytes!`), and exit codes.

## Encapsulated knowledge
Wording, layout, colour, JSON field names, the HTML payload format, exit codes.

## Subdomain classification
Supporting. The JSON format is an external contract.

## Integration contracts
- **report -> impact.** Model (`Impact`).
- **outside -> report.** Contract: JSON schema `schema: 1` documented in the README; exit code 2 when `--fail-over` trips.
- **HTML page -> engine.** Contract: the `Graph` as JSON, plus `{ prefix, commit, built, counts, built_from }`; the page calls the WASM exports `load`, `impact`, `built_nodes`, `hops` (JSON in and out over linear memory).

## Change vectors
New output formats (Markdown for PR comments), new flags.
