# extract

## Functional responsibilities
Parse one TS/TSX/JS/JSX file and return its top-level declarations (component, hook, function, const, type, enum,
namespace, plus one `(module)` node for other top-level code), its imports (with type-only flags), its exports,
re-exports and `export *`, and for each declaration: the top-level bindings it references, the path-like literals it
holds, its dynamic imports, and its line range.

## Encapsulated knowledge
The oxc AST shape. Which statements count as declarations. How `export default x` and `export { x }` of an import
become re-exports. How a reference is attributed to a declaration (source span lookup). Which strings look like links.

## Subdomain classification
Supporting. Follows TypeScript syntax, which changes slowly.

## Integration contracts
- **graph -> extract.** Model coupling. Shared: the `Module` struct (`bindings`, `side_imports`, `decls`, `exported`,
  `reexports`, `export_all`, `parse_error`). Contract: `parse(path, text) -> Module`. No oxc types leak.

## Change vectors
New syntax (decorators, `using`), a new kind of dynamic import, a better link heuristic, a newer oxc.
