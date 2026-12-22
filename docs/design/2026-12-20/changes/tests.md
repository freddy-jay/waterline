# changes: test specification

## Unit tests
- **hunk_lines**: `@@ -3,0 +4,2 @@` touches lines 4 and 5; `@@ -7 +6,0 @@` touches lines 6 and 7.
- **imports_only**: a hunk on an import line reaches no declaration.
- **untracked**: every declaration of a new file counts, staged or not.

## Integration contract tests
- **fixture_repo**: in a temp git repo, editing one function selects that declaration only.

## Boundary tests
- **no_git**: outside a git repo, `--diff` fails with a clear message.
- **deleted_file**: a deleted file is skipped.

## Behavior tests
- **default_base**: with `origin/HEAD` set, `--diff` without a value uses it.
