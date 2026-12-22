# resolve: test specification

## Unit tests
- **relative**: `./Foo` from `src/a.ts` finds `src/Foo.tsx`.
- **platform_variants**: `./Foo` with `Foo.tsx`, `Foo.web.tsx`, `Foo.ios.tsx` returns all three.
- **index**: `./ui` finds `ui/index.ts`.
- **alias_longest_prefix**: `@/assets/x.png` uses `@/assets/` before `@/`.
- **workspace_package**: `@acme/core` and `@acme/core/sub` map into `packages/core/src`.
- **directory_package_main**: `../modules/foo` finds `modules/foo/index.ts`.
- **asset**: `./logo.png` resolves to itself when it exists.

## Integration contract tests
- **npm_package**: `react` resolves to an empty list and is not reported as unresolved.

## Boundary tests
- **missing_local**: `./nope` returns empty and `is_local` is true.
- **explicit_extension**: `./Foo.tsx` and `./Foo.js` (TS ESM style) both find `Foo.tsx`, and only it when `Foo.web.tsx` is
  there too and the import names `Foo.tsx`.

## Behavior tests
- **tsconfig_paths**: a fixture with `paths: {"@/*": ["./src/*"]}` and an `extends` that does not exist still resolves `@/x`.
