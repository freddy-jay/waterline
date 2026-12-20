# impact

## Functional responsibilities
From start nodes, three reverse breadth-first walks: value edges not passing through hubs (draws it), value edges
through hubs (data only), all edges (types only). Each screen gets its first tier and its shortest chain. Layouts
reached in the first walk are reported once with how many screens they wrap. For each changed screen, the screens
whose own code holds a link literal that opens it. Also: per-screen forward closures (what a screen is built from),
file and declaration counts for `--top`, and hub suggestions.

## Encapsulated knowledge
Tier rules, hub blocking (a walk that starts in a hub passes through it), chain building, platform tagging of chains,
layout wrapping by directory.

## Subdomain classification
Core.

## Integration contracts
- **impact -> graph.** Model coupling at low distance (balanced).
- **report -> impact.** Model: `Impact { draws: Vec<Hit>, data: Vec<Hit>, types: Vec<Hit>, layouts: Vec<LayoutHit>, linked_from: Vec<Linked> }`, `Hit { screen, chain, platform, tier, later, via }` (`later`: every chain runs through an event handler or an effect, a `LATER` edge), `LayoutHit { layout, chain, tier }`. A layout reached only through a hub or a side-effect import has tier `Data` (it only runs the change).

## Change vectors
New tiers, weighting chains, suggesting hubs, `--top` by declaration, different chain choice (shortest vs most direct).
