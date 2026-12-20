# routes: test specification

## Unit tests (expo-router)
- **groups_dropped**: `app/(tabs)/(home)/index.tsx` is `/`, stack group `(home)`.
- **multi_group**: `app/(tabs)/(a,b)/profile.tsx` is one screen in tabs `a` and `b`.
- **platform_merge**: `settings.tsx` and `settings.web.tsx` are one screen with two files.
- **special_files**: `_layout.tsx` is a layout; `+not-found.tsx` is a screen; `+native-intent.tsx` is skipped.
- **dynamic**: `post/[id].tsx` is `/post/[id]`; link `/post/*` and `/post/42` open it.

## Unit tests (Next.js)
- **app_router**: `app/blog/[slug]/page.tsx` is `/blog/[slug]`; `layout.tsx` is a layout; `(marketing)` dropped; `@slot` and `_private` skipped.
- **pages_router**: `pages/blog/[slug].tsx` is `/blog/[slug]`; `_app.tsx` is a layout over every page; `pages/api/*` skipped.
- **catch_all**: `[...slug]` opens `/docs/a/b`.

## Unit tests (React Router)
- **config_routes**: `route("post/:id", "routes/post.tsx")` and `index("routes/home.tsx")` in `app/routes.ts`; `layout(...)` wraps its children.
- **colon_params**: link `/post/7` opens `/post/:id`.

## Unit tests (glob)
- **glob**: `screens = ["src/screens/**/*.tsx"]` makes each match a screen named by its path.

## Boundary tests
- **no_routes**: an adapter on a repo with no route files returns an empty table, and the CLI says so.

## Behavior tests
- **detect**: `expo-router`, `next`, `react-router` in `package.json` select the adapter; `waterline.toml` `adapter` wins.
