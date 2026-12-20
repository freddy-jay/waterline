# routes

## Functional responsibilities
Turn a list of files into screens and layouts for one routing convention, and decide whether a link literal opens a
screen. Adapters: expo-router, Next.js (`app/` and `pages/`), React Router (route config file), glob fallback.
Pick one from `package.json` dependencies; `waterline.toml` can override.

## Encapsulated knowledge
Per framework: which files are screens and layouts, URL from path (groups dropped, `index` dropped, dynamic segments),
platform files merged into one screen, multi-group screens (`(a,b)`), which special files to skip, and URL pattern
matching (`[id]`, `[...slug]`, `:id`, `*`).

## Subdomain classification
Supporting, with high external volatility: each framework changes its rules on its own schedule.

## Integration contracts
- **graph -> routes.** Contract. `trait Adapter { fn routes(&self, files: &[String]) -> RouteTable; fn opens(&self, link: &str, url: &str) -> bool; }`.
  `RouteTable { screens: Vec<Screen { id, url, group, tabs, files, platforms }>, layouts: Vec<Layout { file, dir, url }> }`.
- **impact -> routes.** Contract via the same values.

## Change vectors
A new framework (TanStack Router), a new convention in an existing one (Next parallel routes `@slot`, intercepting `(.)`), a new special file.
