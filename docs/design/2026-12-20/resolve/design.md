# resolve

## Functional responsibilities
Turn an import specifier in a file into every file it can load: relative paths, aliases (tsconfig `paths` plus
`waterline.toml`), workspace packages mapped to their source, `index` files, directory packages with a `main`, and every
platform variant (`Foo.tsx`, `Foo.web.tsx`, `Foo.ios.tsx`, `Foo.android.tsx`, `Foo.native.tsx`). Assets resolve to
themselves. Bare npm packages resolve to nothing.

## Encapsulated knowledge
Extension and platform probing order. Alias matching (longest prefix wins). Workspace package to source directory.

## Subdomain classification
Supporting. Bundler rules, stable.

## Integration contracts
- **graph -> resolve.** Contract. `Resolver::resolve(from: &str, spec: &str) -> &[String]`, cached per directory and
  specifier. Plus `is_local(spec)`, so graph can report unresolved local imports.

## Change vectors
`package.json` `exports` maps, a new platform suffix, Metro's `resolver.sourceExts`.
