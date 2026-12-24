# How waterline's answers were checked

waterline's model came from a Node prototype. Matching the prototype only proves that waterline copies it, mistakes
included. So the answers were also checked against an independent oracle: the TypeScript language service.

## The oracle

`tools/ts-oracle.mjs` asks TypeScript itself (`findReferences`) who uses a declaration, then repeats the question for
each user, up to the route files. TypeScript resolves imports, re-exports, path aliases and scopes with the compiler's
own rules. None of waterline's parsing, resolving or barrel-following code is involved.

The oracle applies the same rules as waterline:

- A reference inside a top-level declaration reaches that declaration.
- A reference in other top-level code reaches the whole file.
- A route file that re-exports (`export { default } from`) is the screen.
- In `value` mode, type positions are skipped and the walk does not go through hub files.

```
node tools/ts-oracle.mjs <repo> <file>[:symbol] <app dir> <routes dir> [hub prefix] [value|all]
```

It is slow (seconds per target), which is why waterline exists. It serves as a check, not as the tool.

## Results (20 Dec 2026, a private Expo Router app: about 3,000 files, 145 screens)

Thirteen targets were checked: the six from the original acceptance table, plus seven picked by position in their
directory listing (components, libs, a store, a widely used formatter).

| Check | Result |
|---|---|
| Screens that draw the change (13 targets, 1 to 133 screens each) | Same screens in every case, no screen missing or extra |
| Layouts that draw the change | Same, except the one case below |
| Chains | Identical to the prototype's for all 326 screens in three large targets |

## What the check found in the prototype's model

**Side-effect imports were treated as drawing.** The root `_layout` imports some modules only for their side
effects (`import '@/lib/glanceSync'`), for example code that keeps a widget's state in sync. The prototype treated
that like a component import: every declaration in such a module counted as drawn by the root layout. Its output
then said "the root layout draws this around all 145 screens" for changes that only touch background code. One
acceptance row (`chartAxis.ts`, "1 layout") was this artifact.

waterline now:

- **links a side-effect import to the module's top-level code only.** A function the module defines but does not
  call at load is not reached.
- **reports what is reached that way as "only runs it",** the same tier as shared state: behaviour can change,
  nothing new is drawn.

The `chartAxis.ts` row now reads 63 screens and 0 layouts that draw it, plus 1 layout that runs it. The fixture test
`side_effect_import_runs_top_level_code_only` covers this.

**Shadowed names counted as uses.** A local variable or parameter with the same name as an import counted as using
the import. This affected 31 edges in the test app, and no screen count. waterline resolves names with real scopes
(`oxc_semantic`).

## What the oracle cannot check

These are modelling choices that waterline and the oracle share, so agreement does not prove them right:

- **Importing anything from a file runs its top-level code.** A change to that code reaches every importer of the
  file. A diff changes it when a statement that declares nothing (a `subscribe`, a listener, a plain call) is new or
  runs differently. A removed one is named, but what it did is not followed: the graph is of the current code.
- **Hubs.** Which files count as shared state is configured, not inferred; `--doctor` suggests candidates.
- **Links come from string literals.** A path built at runtime from parts is not found, and waterline says so in its
  output.
- **A layout wraps every screen under its folder.** This is how expo-router and Next.js nest layouts. In expo-router a
  folder such as `(a,b)` stands for both `(a)` and `(b)`.
