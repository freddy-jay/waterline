# graph: test specification

## Unit tests
- **barrel_named**: `import { Button } from '@/ui'` with `ui/index.ts` re-exporting from `ui/Button.tsx`: edge to `Button.tsx:Button` only.
- **barrel_star**: `export * from './Button'` is followed the same way.
- **default_reexport**: `export { default } from './Real'`: edge to `Real.tsx`'s default declaration.
- **unknown_name_fallback**: importing a name a file does not export lands on its `(module)` node.
- **namespace_import**: `import * as m` reaches every declaration of `m`.
- **type_edge**: `import type { T }` gives a type-only edge; a value import of the same file gives a value edge; value wins.
- **module_init**: every declaration in a file with top-level code depends on its `(module)` node.

## Integration contract tests
- **csr_consistency**: every forward edge appears once in the reverse CSR with the same type flag.
- **determinism**: two builds of the same repo give identical node ids and edges.

## Boundary tests
- **cycles**: barrels that re-export each other terminate.
- **unresolved_reported**: a local import with no file is listed once in `unresolved`.

## Behavior tests
- **route_module**: a route file's `(module)` node depends on every declaration in it and every re-export.
