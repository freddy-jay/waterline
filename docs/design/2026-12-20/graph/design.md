# graph

## Functional responsibilities
Build the declaration graph for a repo: walk the source roots (respecting `.gitignore` and ignore globs), parse files
in parallel, create one node per declaration (and one `*` node per imported asset), add an edge for each reference
(value or type only), follow barrels to the declaration that defines each name, make a route file's `(module)` node
depend on everything it declares or re-exports, and store the result in flat vectors with CSR adjacency both ways.

## Encapsulated knowledge
Barrel following (`definers`, `moduleNodes`). Namespace and dynamic imports reach the whole module. A side-effect
import (`import './setup'`) links the importer's `(module)` node to the target's `(module)` node only, with the
`SIDE_EFFECT` flag: it runs the target's top-level code and draws nothing. Type-only edges come from the import, not the use site.
Deterministic node ids (files sorted).

## Subdomain classification
Supporting.

## Integration contracts
- **graph -> extract.** Model. See extract.
- **graph -> resolve.** Contract. See resolve.
- **graph -> routes.** Contract: `Adapter::routes(&[file]) -> RouteTable`; `Adapter::opens(link, url) -> bool`.
- **impact -> graph.** Model: `waterline_core::Graph { files, node_file, node_name, edge_start, edges, screens, layouts, links, hub_files }`. Edges are forward CSR, each `target << 2 | flags` (`TYPE_ONLY`, `SIDE_EFFECT`); the engine builds the reverse. Line ranges, unresolved imports and parse errors stay in the CLI's `Built`.

## Change vectors
Faster build (cache by file hash), new edge kinds (CSS modules, context providers), per-declaration line ranges for new syntax.
