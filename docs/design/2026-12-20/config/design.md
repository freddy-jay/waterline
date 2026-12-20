# config

## Functional responsibilities
Load `waterline.toml` from the repo root (all keys optional) and fill the rest by detection: the app package (by its
framework dependency), the adapter, source roots (the app package and the workspace packages it uses), aliases from
tsconfig `paths`, workspace packages from `pnpm-workspace.yaml` or `package.json` `workspaces`, routes directory,
platforms, ignore globs, hubs.

## Encapsulated knowledge
Where each framework keeps its routes. JSONC tsconfig parsing and relative `extends`. Workspace globs.

## Subdomain classification
Supporting.

## Integration contracts
- **everyone -> config.** Contract: one plain `Config` value, built once.

## Change vectors
New keys, new monorepo tools (Nx, Turborepo `turbo.json`), Bun workspaces.
