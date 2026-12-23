# changes

## Functional responsibilities
Run `git merge-base`, `git diff -U0` and `git ls-files --others` against a base (default: the repo's default branch),
map each hunk's lines onto the declaration line ranges of the changed file, and return the changed declarations.
Untracked files count whole. A hunk that touches only imports or comments reaches nothing: both versions of a touched
declaration are compared as syntax trees (`same_code`). A `const` object that only gained members reaches nothing until
unchanged code reads one (`members`). A changed route file also
starts at its screen node.

## Encapsulated knowledge
Unified diff hunk headers, pure deletions sitting between two lines, default branch detection (`origin/HEAD`).

## Subdomain classification
Supporting.

## Integration contracts
- **changes -> graph.** Contract: per-file declaration line ranges.
- **report -> changes.** Contract: `Vec<Changed { file, names: Option<Vec<name>> }>` for labels.

## Change vectors
Staged-only mode, a commit range, reading a patch from stdin.
