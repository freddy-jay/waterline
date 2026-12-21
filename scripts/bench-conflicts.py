#!/usr/bin/env python3
"""Time `waterline --conflicts` and the agent hook on a repo with many worktrees.

Usage: bench-conflicts.py WATERLINE REPO CONFIG EDIT_FILE CHANGE_WORKTREE CHANGE_FILE [REPS]

  WATERLINE        the binary to time
  REPO             a checkout of the repo (its worktrees are the ones compared)
  CONFIG           a waterline config file, or "" for the repo's own
  EDIT_FILE        a repo-relative file the hook-edit case pretends to edit (not under the routes directory)
  CHANGE_WORKTREE  a worktree the refresh case changes
  CHANGE_FILE      a code file in it, repo-relative: a declaration is appended to it, then the file is restored

Runs each case REPS times (default 20) and prints p50 and p95 wall time, CPU (user + sys), peak memory, and the
counts waterline prints with WATERLINE_STATS=1. A cold run removes the summary cache first; the OS file cache stays
warm. Run it on a frozen copy of the worktrees, not on worktrees agents are using: the refresh case edits a file.
"""

import json
import os
import re
import shutil
import statistics
import subprocess
import sys


def timed(cmd, cwd, stdin=None):
    """Wall seconds, CPU seconds, peak RSS in MB and the stats line of one run."""
    env = dict(os.environ, WATERLINE_STATS="1")
    p = subprocess.run(["/usr/bin/time", "-l", *cmd], cwd=cwd, input=stdin, capture_output=True, text=True, env=env)
    err = p.stderr
    real = float(re.search(r"([\d.]+) real", err).group(1))
    user = float(re.search(r"([\d.]+) user", err).group(1))
    sys_ = float(re.search(r"([\d.]+) sys", err).group(1))
    rss = int(re.search(r"(\d+)\s+maximum resident set size", err).group(1)) / 1e6
    stats = re.search(r"waterline stats: (.*)", err)
    return real, user + sys_, rss, stats.group(1) if stats else "", p.stdout


def pct(xs, q):
    xs = sorted(xs)
    return xs[min(len(xs) - 1, round(q * (len(xs) - 1)))]


def case(name, runs, before=None):
    walls, cpus, rss, last = [], [], [], ""
    for i in range(REPS):
        if before:
            before(i)
        w, c, r, s, _ = runs(i)
        walls.append(w)
        cpus.append(c)
        rss.append(r)
        last = s
    print(f"{name:34} p50 {statistics.median(walls)*1000:6.0f} ms  p95 {pct(walls, .95)*1000:6.0f} ms  "
          f"cpu {statistics.median(cpus):5.2f} s  rss {max(rss):5.0f} MB  | {last}")


if __name__ == "__main__":
    exe, repo, config, edit_file, change_wt, change_file = sys.argv[1:7]
    REPS = int(sys.argv[7]) if len(sys.argv) > 7 else 20
    cfg = ["--config", config] if config else []
    common = subprocess.run(["git", "rev-parse", "--path-format=absolute", "--git-common-dir"], cwd=repo,
                            capture_output=True, text=True).stdout.strip()
    state = subprocess.run(["git", "rev-parse", "--path-format=absolute", "--git-dir"], cwd=repo,
                           capture_output=True, text=True).stdout.strip()
    cache = os.path.join(common, "waterline", "cache")
    scan = [exe, "--conflicts", "--all-worktrees", "--json", *cfg]

    def clear(_):
        shutil.rmtree(cache, ignore_errors=True)

    case("cold active-worktree scan", lambda i: timed(scan, repo), before=clear)
    timed(scan, repo)
    case("cached comparison", lambda i: timed(scan, repo))
    # WATERLINE_BENCH_OLD=1: a waterline from before --mine.
    if not os.environ.get("WATERLINE_BENCH_OLD"):
        mine = [exe, "--conflicts", "--mine", "--json", *cfg]
        case("cached --mine", lambda i: timed(mine, change_wt))

    path = os.path.join(change_wt, change_file)
    original = open(path, encoding="utf-8").read()

    edits = iter(range(10**6))

    def change(_):
        # A new declaration each time, so no run finds its state already kept.
        n = next(edits)
        with open(path, "w", encoding="utf-8") as f:
            f.write(original + f"\nexport const waterlineBench{os.getpid()}x{n} = {n};\n")

    try:
        case("refresh one changed worktree (CLI)", lambda i: timed(scan, repo), before=change)
        case("refresh one changed worktree (hook)", lambda i: timed([exe, "hook", "warm", *cfg], repo), before=change)
    finally:
        with open(path, "w", encoding="utf-8") as f:
            f.write(original)
    timed([exe, "hook", "warm", *cfg], repo)
    edit = [exe, "hook", "edit", *cfg]
    target = os.path.join(repo, edit_file)

    def first_edit(i):
        stdin = json.dumps({"session_id": f"bench-{os.getpid()}-{i}", "cwd": repo, "tool_input": {"file_path": target}})
        return timed(edit, repo, stdin)

    case("cached first-edit conflict lookup", first_edit)
    print(f"(state: {state})")
