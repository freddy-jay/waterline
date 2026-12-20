# extract: test specification

## Unit tests
- **declarations_and_lines**: `function A`, `const b = 1, c = 2`, `type T`, `interface I`: four declarations with line ranges.
- **default_export_named_function**: `export default function Home()`: declaration `Home`, export `default -> Home`.
- **default_export_expression**: `export default memo(X)`: declaration `default` that references `memo` and `X`.
- **reexport_of_import**: `import { a } from './a'; export { a }`: a re-export, not a local export.
- **type_only_imports**: `import type { T }` and `import { type U, v }`: `T`, `U` type-only, `v` not.
- **shadowing**: an import `x` and a function with a parameter `x`: the function does not reference the import.
- **links**: `'/a/b'`, `` `/a/${id}` `` becomes `/a/*`, `'/a?x=1'` becomes `/a`; `'/logo.png'`, `'//cdn'` are not links.
- **dynamic_imports**: `import('./a')`, `require('./b')`, `type X = import('./c').Y` (type only).

## Integration contract tests
- **module_contract**: every field of `Module` is filled for a file that has each statement kind.

## Boundary tests
- **syntax_error**: a broken file returns `parse_error` and whatever declarations parsed; it never panics.
- **empty_file**: no declarations, no `(module)` node.

## Behavior tests
- **route_file**: a screen file with a default export and top-level hooks gives its declarations and a `(module)` node.
