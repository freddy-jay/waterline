# config: test specification

## Unit tests
- **empty_toml**: no file gives all defaults plus detected values.
- **override**: `adapter = "next"` wins over detection.
- **tsconfig_aliases**: `paths` with `baseUrl` and comments become aliases.
- **pnpm_workspaces**: `packages: ['apps/*', 'packages/*']` lists both.

## Boundary tests
- **bad_toml**: a syntax error names the file and line.
- **unknown_key**: an unknown key is an error (typos must not pass silently).

## Behavior tests
- **monorepo_detect**: a repo with `apps/app` using expo-router and `packages/core` gets both as sources.
