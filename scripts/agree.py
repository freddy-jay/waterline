#!/usr/bin/env python3
"""Do waterline's reports agree? Asks each report about the same files and declarations, and lists where two of them
give answers that cannot both be right.

Usage: agree.py WATERLINE REPO... [--config FILE] [--sample N]

  WATERLINE  the binary to check
  REPO       a repo, or a directory of one (the fixtures of this repo). It is only read.
  --sample   check about N targets of each repo, spread over its files (default: every file and top-level name)

Exits 1 when two reports disagree. The rules are in `disagreements`, each with what it compares.
"""

import argparse
import json
import os
import re
import subprocess
import sys
from collections import Counter
from concurrent.futures import ThreadPoolExecutor

CODE = re.compile(r"\.(tsx?|jsx?)$")
DECLARED = re.compile(r"^(?:export )?(?:default )?(?:async )?(?:function|const|class|type|interface|enum) (\w+)", re.M)
# The platforms that can run a screen's chain, from its `platform`.
RUNS = {"web": {"web"}, "ios": {"ios"}, "android": {"android"}, "native": {"ios", "android"}}


def targets(repo, sample):
    """Every code file, and `file:name` for what it declares."""
    skip = {"node_modules", ".git", "dist", "build", "target"}
    out = []
    for d, dirs, files in os.walk(repo):
        dirs[:] = sorted(x for x in dirs if x not in skip and not x.startswith("."))
        for f in sorted(files):
            if CODE.search(f) and not f.endswith(".d.ts"):
                path = os.path.join(d, f)
                rel = os.path.relpath(path, repo)
                with open(path, errors="replace") as text:
                    names = sorted(set(DECLARED.findall(text.read())))
                out += [rel] + [f"{rel}:{n}" for n in names]
    return out if not sample or len(out) <= sample else out[:: -(-len(out) // sample)]


def ask(binary, repo, config, *args):
    cmd = [binary, "--repo", repo, *(["--config", config] if config else []), *args, "--json"]
    out = subprocess.run(cmd, capture_output=True, text=True)
    try:
        return json.loads(out.stdout)
    except ValueError:
        return {"error": (out.stderr or out.stdout).strip()[:200]}


def urls(rows):
    return {r["url"] for r in rows}


def disagreements(look, review, impact, plan, tests, scenarios):
    """What the reports say of one target, compared with the plain lookup (`waterline TARGET`)."""
    draws, data = urls(look["draws"]), urls(look["data"])
    layouts = {l["file"] if isinstance(l, dict) else l for l in look["layouts_draw"]}
    runs = {}
    for r in look["draws"]:
        runs.setdefault(r["url"], set()).update(RUNS.get(r["platform"], {"web", "ios", "android"}))
    say = []

    # --review: the same screens drawn, and it opens only those (or one under a layout), on a platform that runs it.
    rows = review["changed"]
    if not any(c["urls_more"] for c in rows):
        seen = {u for c in rows for u in c["urls"]}
        if seen != draws:
            say.append(("--review draws on other screens", seen ^ draws))
    picks = [(p, x["screen"]["url"]) for p, l in review["verify"].items() for x in l]
    if draws and not picks:
        say.append(("--review suggests no screen", draws))
    if not layouts:
        if {u for _, u in picks} - draws:
            say.append(("--review suggests a screen that does not draw it", {u for _, u in picks} - draws))
        wrong = {f"{u} on {p}" for p, u in picks if u in runs and p not in runs[u]}
        if wrong:
            say.append(("--review suggests a platform that does not run it", wrong))

    # --impact: every screen that draws it, and no screen the lookup has neither as drawing nor as data.
    hits = {h["name"] for h in impact["could_break"] if h["kind"] == "screen"}
    shared = {h["name"] for h in impact["through_shared_state"] if h.get("kind") == "screen"}
    if draws - hits:
        say.append(("--impact leaves out a screen", draws - hits))
    if hits - draws - data:
        say.append(("--impact adds a screen", hits - draws - data))
    if data - hits - shared - draws:
        say.append(("--impact leaves out a screen that gets it as data", data - hits - shared - draws))
    if bool(look["layouts_draw"]) and not impact.get("layouts"):
        say.append(("--impact leaves out the layouts", layouts))

    # --test-plan: the same screens.
    if plan["plan"] and urls(plan["screens"]) != draws:
        say.append(("--test-plan has other screens", urls(plan["screens"]) ^ draws))

    # --tests and --impact: the same tests run it, and the same tests mock it.
    for what, a, b in [
        ("run", [t for k in ("direct", "integration") for t in tests["tests"][k]], impact["verify"]["tests"]),
        ("mock", tests["tests"]["mocked"], impact["verify"].get("mocked", [])),
    ]:
        a, b = {t["file"] for t in a}, {t["file"] for t in b}
        if a != b:
            say.append((f"--tests and --impact differ on the tests that {what} it", a ^ b))

    # --scenarios: visits only screens that draw it, on platforms that run it, and types in fields of that platform.
    for v in scenarios["scenarios"]:
        url, on = v["screen"]["url"], set(v["platforms"])
        if not layouts and url not in draws:
            say.append(("--scenarios visits a screen that does not draw it", {url}))
        if not layouts and url in runs and not on & runs[url]:
            say.append(("--scenarios visits a platform that does not run it", {f"{url} on {p}" for p in on}))
        for f in v["fields"]:
            m = re.search(r"\.(web|ios|android|native)\.\w+", json.dumps(f))
            if m and not on & RUNS[m[1]]:
                say.append(("--scenarios types in a field of another platform", {f"{url} on {p}" for p in on}))
    return [(what, sorted(which)) for what, which in say]


def data_disagreements(binary, repo, config, pool, sample):
    """`--data` of what the app keeps: a screen that shows it is one that draws the declaration that reads it."""
    names = set()
    for row in ask(binary, repo, config, "--data").get("list", []):
        names.add({"store": row["id"], "context": row["id"], "query": row["name"], "device": row["name"]}.get(row["kind"], "db:" + row["name"]))
    names = sorted(names)
    if sample and len(names) > sample:
        names = names[:: -(-len(names) // sample)]
    say, shown = [], {}
    for name, answer in zip(names, pool.map(lambda n: ask(binary, repo, config, "--data", n), names)):
        if "data" not in answer:
            say.append((name, "--data fails on a name it lists", [answer.get("error", "")]))
        for view in answer.get("data", []):
            starts = [s for w in view["saved_by"] for s in w["started_by"] if s["kind"] != "entry"]
            for row in view["read_by"] + starts:
                # Top-level code goes by its file, which holds more.
                if ":" in row["id"]:
                    shown[row["id"]] = (name, set(row["screens"]))
    of = list(shown)
    for one, look in zip(of, pool.map(lambda t: ask(binary, repo, config, t), of)):
        name, screens = shown[one]
        if "draws" in look and screens != urls(look["draws"]):
            say.append((name, f"--data shows {one} on other screens", sorted(screens ^ urls(look["draws"]))))
    return say


def check(binary, repo, config, target):
    modes = [[], ["--review"], ["--impact"], ["--test-plan"], ["--tests"], ["--scenarios"]]
    answers = [ask(binary, repo, config, *m, target) for m in modes]
    if "draws" not in answers[0]:
        return None  # Not in the graph: a config or an ignored file.
    for m, a in zip(modes, answers):
        if "unexpected argument" in a.get("error", ""):
            answers[3] = {"plan": []}  # A release from before --test-plan.
        elif "error" in a:
            return [(f"{m[0]} fails where the lookup answers", [a["error"]])]
    return disagreements(*answers)


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("waterline")
    p.add_argument("repo", nargs="+")
    p.add_argument("--config")
    p.add_argument("--sample", type=int)
    a = p.parse_args()
    binary = os.path.abspath(a.waterline)
    config = os.path.abspath(a.config) if a.config else None
    found, checked = Counter(), 0
    # Each waterline uses many threads and starts git: one per core would leave no room for anything else.
    with ThreadPoolExecutor(max(2, (os.cpu_count() or 1) // 4)) as pool:
        for repo in map(os.path.abspath, a.repo):
            for name, what, which in data_disagreements(binary, repo, config, pool, a.sample):
                found[what] += 1
                print(f"{os.path.basename(repo)}  --data {name}\n    {what}: {', '.join(which)}")
            some = targets(repo, a.sample)
            for t, says in zip(some, pool.map(lambda t: check(binary, repo, config, t), some)):
                checked += says is not None
                for what, which in says or []:
                    found[what] += 1
                    print(f"{os.path.basename(repo)}  {t}\n    {what}: {', '.join(which)}")
    print(f"{checked} targets checked, {sum(found.values())} disagreements")
    for what, n in found.most_common():
        print(f"  {n}  {what}")
    if not checked:
        print("nothing was checked", file=sys.stderr)
    return 1 if found or not checked else 0


if __name__ == "__main__":
    sys.exit(main())
