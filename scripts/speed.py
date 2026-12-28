#!/usr/bin/env python3
"""Did a change make waterline slower? Compares the work two builds do for the same reports on a made-up app.

Usage: speed.py OLD NEW [LIMIT]

  OLD, NEW  the binaries to compare
  LIMIT     how much more work is too much, in percent (default 3)

The reports are made for a small change, and two of them for a large one: what is searched only for the functions that
a change touches hardly shows on a small one.

It counts instructions with valgrind on one thread, not seconds: a busy machine changes the time, not the count. Work
in a program that waterline starts (git) is not counted, nor is waiting. Exits 1 when a report does more work than the
limit allows. Needs Linux, git and valgrind.
"""

import os
import re
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

# The arguments, and whether the change is the large one.
REPORTS = {
    "--review": (["--review", "--diff", "HEAD^"], False),
    "--test-plan": (["--test-plan", "--diff", "HEAD^"], False),
    "--test-plan, a long send": (["--test-plan", "lib/sync.ts:sync"], False),
    "--test-plan, near a queue": (["--test-plan", "components/Note.tsx"], False),
    "--test-plan, an emptied queue": (["--test-plan", "lib/visits.ts"], False),
    "--test-plan, a store of many lists": (["--test-plan", "lib/basket.ts"], False),
    "--impact": (["--impact", "--diff", "HEAD^"], False),
    "--data": (["--data"], False),
    "--screen": (["--screen", "/page7"], False),
    "--review, large change": (["--review", "--diff", "HEAD^"], True),
    "--test-plan, large change": (["--test-plan", "--diff", "HEAD^"], True),
}

TABLES, MIGRATIONS, STORES, LIBS, PARTS, PAGES, TESTS, LOADS = 24, 72, 8, 120, 160, 48, 140, 96


def app():
    """The files of the app, by path: screens, components, helpers, stores, a database and tests that use one another."""
    out = {
        "package.json": '{"name":"shop","dependencies":{"expo-router":"*","react":"*","react-native":"*","zustand":"*","@supabase/supabase-js":"*"},"devDependencies":{"vitest":"*"}}',
        "tsconfig.json": '{"compilerOptions":{"jsx":"react-jsx","baseUrl":".","paths":{"@/*":["./*"]}}}',
        "waterline.toml": 'adapter = "expo-router"\n[system]\nmigrations = ["supabase/migrations"]\n',
        "lib/db.ts": "import { createClient } from '@supabase/supabase-js';\nexport const db = createClient('url', 'key');\n",
        "lib/fn0.ts": "export const fn0 = (n: number) => n;\n",
    }
    for t in range(TABLES):
        out[f"supabase/migrations/{t:04}.sql"] = (
            f"create table public.t{t} (id uuid primary key, owner uuid, name text, total int, at timestamptz);\n"
            f"alter table public.t{t} enable row level security;\n"
            f"create policy t{t}_own on public.t{t} for select using (owner = auth.uid());\n"
        )
    # Each function is written again in later migrations, as a database grows: only the last one is live.
    for m in range(TABLES, MIGRATIONS):
        text = ""
        for t in (m % TABLES, m * 7 % TABLES, m * 11 % TABLES):
            rows = "".join(
                f"  if new_total > {k} then\n    update public.t{t} set total = new_total + {k}, name = 'v{m}' where id = row_id and total < {k};\n  end if;\n"
                for k in range(12)
            )
            text += (
                f"create or replace function public.save{t}(row_id uuid, new_total int) returns int language plpgsql as $$\nbegin\n{rows}"
                f"  insert into public.t{(t + 1) % TABLES} (id, name, total) values (row_id, 'copy', new_total);\n"
                f"  perform public.save{t // 2}(row_id, new_total);\n  return (select count(*) from public.t{t});\nend $$;\n"
            )
        out[f"supabase/migrations/{m:04}.sql"] = text
    for i in range(1, LIBS):
        ifs = "".join(f"  if (n > {k * i}) return fn{i // 2}(n) + {k};\n" for k in range(1, 12))
        out[f"lib/fn{i}.ts"] = f"import {{ fn{i // 2} }} from '@/lib/fn{i // 2}';\nexport function fn{i}(n: number) {{\n{ifs}  return n;\n}}\n"
    for s in range(STORES):
        actions = "".join(
            f"  save{a}: async (id: string, n: number) => {{\n    if (n < {a}) return;\n    set({{ row{a}: fn{s * 5 + a + 1}(n) }});\n"
            f"    await db.rpc('save{(s * 3 + a) % TABLES}', {{ row_id: id, new_total: get().row{a} }});\n  }},\n"
            f"  add{a}: async (name: string) => {{\n    const {{ data }} = await db.from('t{(s * 3 + a) % TABLES}').insert({{ name }});\n    set({{ row{a}: data }});\n  }},\n"
            for a in range(5)
        )
        imports = "".join(f"import {{ fn{s * 5 + a + 1} }} from '@/lib/fn{s * 5 + a + 1}';\n" for a in range(5))
        rows = "".join(f"  row{a}: 0,\n" for a in range(5))
        out[f"lib/store{s}.ts"] = (
            f"import {{ create }} from 'zustand';\nimport {{ persist }} from 'zustand/middleware';\nimport {{ db }} from '@/lib/db';\n{imports}"
            f"export const useStore{s} = create(persist((set, get) => ({{\n{rows}  pending: [],\n{actions}}}), {{ name: 'store{s}' }}));\n"
        )
        # What was saved without a connection waits in the store, and is sent later.
        out[f"lib/flush{s}.ts"] = (
            f"import {{ db }} from '@/lib/db';\nimport {{ useStore{s} }} from '@/lib/store{s}';\nexport async function flush{s}() {{\n"
            f"  for (const row of useStore{s}.getState().pending) await db.from('t{s * 3 % TABLES}').insert(row);\n  useStore{s}.setState({{ pending: [] }});\n}}\n"
        )
    # One function that sends all the lists of a store, after much that depends on settings. A component is near it.
    lists = [f"list{k}" for k in range(9)]
    out["lib/waiting.ts"] = (
        "import { create } from 'zustand';\nimport { persist } from 'zustand/middleware';\nexport const useWaiting = create(persist((set) => ({\n"
        + "".join(f"  {k}: [],\n  add_{k}: (o) => set((s) => ({{ {k}: [...s.{k}, o] }})),\n  clear_{k}: () => set({{ {k}: [] }}),\n" for k in lists)
        + "  drop: (k, id) => set((s) => ({ [k]: s[k].filter((o) => o.id !== id) })),\n}), { name: 'waiting' }));\n"
    )
    out["lib/sync.ts"] = (
        "import { db } from '@/lib/db';\nimport { useWaiting } from '@/lib/waiting';\n"
        "const lost = (e) => e.message?.includes('Network') || !navigator.onLine;\n"
        "function kind(e) {\n  if (lost(e)) return { refused: false };\n  if (e.code?.startsWith('08') || e.status >= 500) return { refused: false };\n  return { refused: e.status >= 400 };\n}\n"
        "async function older(user, add) {\n"
        + "".join(f"  if (setting('a{k}') && user.b{k}) {{\n    const { '{' } data, error { '}' } = await db.from('t{k % TABLES}').select().eq('owner', user.id);\n    if (error) return;\n    for (const o of data) if (!o.gone && o.total > {k}) add(o);\n  }}\n" for k in range(30))
        + "}\nexport async function sync() {\n  const { data } = await db.auth.getUser();\n  const s = useWaiting.getState();\n  await older(data.user, s.add_list0);\n"
        + "".join(f"  for (const o of s.{k}) {{\n    const { '{' } error { '}' } = await db.from('t{i}').upsert(o);\n    if (error && !kind(error).refused) continue;\n    s.drop('{k}', o.id);\n  }}\n" for i, k in enumerate(lists))
        + "}\n"
    )
    out["components/Note.tsx"] = (
        "import { useWaiting } from '@/lib/waiting';\nimport { sync } from '@/lib/sync';\nexport function Note({ note }) {\n  const add = useWaiting((s) => s.add_list1);\n"
        "  return <Text onPress={async () => { add(note); await sync(); }}>{note.text}</Text>;\n}\n"
    )
    # Long functions that empty a queue, and then or before that send what waits.
    starts = "".join(
        f"export async function start{n}(o) {{\n  let total = 0;\n"
        + "".join(f"  if (o.a{i}) for (const x of o.b{i}) if (x.on) total += o.c{i} ? x.n : {i};\n" for i in range(14))
        + ("  if (o.other) forget();\n  await flush();\n" if n % 2 else "  await flush();\n  if (o.other) forget();\n")
        + "  return total;\n}\n"
        for n in range(6)
    )
    out["lib/visits.ts"] = (
        "import { create } from 'zustand';\nimport { persist } from 'zustand/middleware';\nimport { db } from '@/lib/db';\n"
        "export const useVisitQueue = create(persist(() => ({ rows: [], notes: [], pics: [] }), { name: 'visits' }));\n"
        "export const forget = () => useVisitQueue.setState({ rows: [], notes: [], pics: [] });\n"
        "const drop = (id) => useVisitQueue.setState((s) => ({ rows: s.rows.filter((x) => x.id !== id) }));\n"
        "export async function flush() {\n  for (const r of useVisitQueue.getState().rows) {\n    const { error } = await db.from('visits').insert(r);\n    if (!error) drop(r.id);\n  }\n}\n"
        + starts
    )
    # A long function sends two of the many lists of a store, and is called after they are emptied.
    lists = [f"list{i}" for i in range(14)]
    none = ", ".join(f"{k}: []" for k in lists)
    ifs = "".join(f"  if (o.a{i}) total += o.b{i} ? 1 : {i};\n" for i in range(40))
    sends = "".join(
        f"  for (const r of useBasketQueue.getState().{k}) {{\n    const {{ error }} = await db.from('{k}').upsert(r);\n    if (error) return;\n"
        f"    useBasketQueue.setState((s) => ({{ {k}: s.{k}.filter((x) => x.id !== r.id) }}));\n  }}\n"
        for k in lists[-2:]
    )
    out["lib/basket.ts"] = (
        "import { create } from 'zustand';\nimport { persist } from 'zustand/middleware';\nimport { db } from '@/lib/db';\n"
        f"export const useBasketQueue = create(persist(() => ({{ {none} }}), {{ name: 'basket' }}));\n"
        f"export const forget = () => useBasketQueue.setState({{ {none} }});\n"
        f"export async function flush(o) {{\n  let total = 0;\n{ifs}{sends}  return total;\n}}\n"
        f"export async function leave(o) {{\n  let total = 0;\n{ifs}  forget();\n  await flush(o);\n  return total;\n}}\n"
    )
    # What is loaded goes through helpers, some of which only choose with it, to other files that save it.
    for i in range(LOADS):
        j, s = (i * 7 + 1) % LOADS, i % STORES
        out[f"lib/load{i}.ts"] = (
            f"import {{ db }} from '@/lib/db';\nimport {{ useStore{s} }} from '@/lib/store{s}';\nimport {{ keep{j}, same{j}, sorted{j} }} from '@/lib/load{j}';\n"
            f"type Row = {{ id: string; name: string; total: number }};\n"
            f"export async function load{i}(owner: string): Promise<Row[]> {{\n  const {{ data }} = await db.from('t{i % TABLES}').select('*').eq('owner', owner);\n  return sorted{i}(data ?? []);\n}}\n"
            f"export function sorted{i}(rows: Row[]) {{\n  return rows.map((r) => ({{ ...r, name: r.name.trim() }})).sort((a, b) => a.total - b.total);\n}}\n"
            f"export const same{i} = (all: Row[], row: Row) => all.find((r) => r.id === row.id);\n"
            f"export async function keep{i}(rows: Row[], all: Row[]) {{\n  const known = rows.filter((r) => same{i}(all, r));\n  await db.from('t{(i + 5) % TABLES}').upsert(rows);\n"
            f"  useStore{s}.setState({{ row{i % 5}: known.length }});\n  return known;\n}}\n"
            f"export async function pull{i}(owner: string) {{\n  const rows = await load{i}(owner);\n  const first = same{j}(rows, rows[0]);\n  await keep{j}(sorted{j}(rows), first ? [first] : []);\n  return rows;\n}}\n"
            f"export async function refresh{i}(owner: string) {{\n  const rows = await pull{i}(owner);\n  useStore{s}.getState().save{i % 5}(owner, rows.length);\n  await keep{i}(rows, []);\n}}\n"
        )
    for c in range(PARTS):
        s, a, f = c % STORES, c % 5, c % (LIBS - 1) + 1
        inner = [k for k in (c * 2 + 1, c * 2 + 2) if k < PARTS]
        imports = "".join(f"import {{ Part{k} }} from './Part{k}';\n" for k in inner)
        draws = "".join(f"      {{open ? <Part{k} title={{title}} /> : null}}\n" for k in inner)
        out[f"components/Part{c}.tsx"] = (
            f"import {{ useState }} from 'react';\nimport {{ Pressable, Text, View }} from 'react-native';\nimport {{ useStore{s} }} from '@/lib/store{s}';\n"
            f"import {{ fn{f} }} from '@/lib/fn{f}';\n{imports}export function Part{c}({{ title }}: {{ title: string }}) {{\n"
            f"  const [open, setOpen] = useState(false);\n  const row = useStore{s}((s) => s.row{a});\n  const save = useStore{s}((s) => s.save{a});\n"
            f"  return (\n    <View>\n      <Pressable onPress={{() => save(title, fn{f}(row))}}><Text>Save {c}</Text></Pressable>\n"
            f"      <Pressable onPress={{() => setOpen(!open)}}><Text>{{title}} {{row}}</Text></Pressable>\n{draws}    </View>\n  );\n}}\n"
        )
    for p in range(PAGES):
        uses = sorted({p * 3 % PARTS, (p * 5 + 40) % PARTS, (p * 7 + 90) % PARTS})
        imports = "".join(f"import {{ Part{k} }} from '@/components/Part{k}';\n" for k in uses)
        draws = "".join(f"<Part{k} title=\"{p}\" />" for k in uses)
        out[f"app/page{p}.tsx"] = f"import {{ View }} from 'react-native';\n{imports}export default function Page{p}() {{\n  return <View>{draws}</View>;\n}}\n"
    for t in range(TESTS):
        c, s = t * 3 % PARTS, t % STORES
        mock = f"vi.mock('@/lib/store{s}', () => ({{ useStore{s}: () => 1 }}));\n" if t % 3 else ""
        out[f"test/part{t}.test.tsx"] = (
            f"import {{ render }} from '@testing-library/react-native';\nimport {{ Part{c} }} from '@/components/Part{c}';\n{mock}"
            f"it('draws part {c}', () => {{\n  render(<Part{c} title=\"a\" />);\n}});\n"
        )
    return out


# The change that is reviewed: a helper, a store's save, a component and a database function.
EDITS = [
    ("lib/fn3.ts", "return n;", "return n + 1;"),
    ("lib/store2.ts", "if (n < 1) return;", "if (n < 2) return;"),
    ("components/Part20.tsx", "Save 20", "Save now"),
    (f"supabase/migrations/{MIGRATIONS - 1:04}.sql", "'copy'", "'copied'"),
]

# A large one: a line in most files of helpers, loads and components.
LARGE = [
    *((f"lib/fn{i}.ts", "return n;", "return n + 1;") for i in range(1, LIBS, 2)),
    *((f"lib/load{i}.ts", "r.name.trim()", "r.name.trim().toLowerCase()") for i in range(LOADS)),
    *((f"lib/load{i}.ts", ".select('*')", ".select('id, name, total')") for i in range(LOADS)),
    *((f"components/Part{c}.tsx", f"Save {c}", f"Save now {c}") for c in range(0, PARTS, 2)),
]


def write(root, edits):
    def git(*args):
        who = ["-c", "user.name=speed", "-c", "user.email=speed@example.com", "-c", "commit.gpgsign=false"]
        subprocess.run(["git", *who, *args], cwd=root, check=True, capture_output=True)

    for path, text in app().items():
        (root / path).parent.mkdir(parents=True, exist_ok=True)
        (root / path).write_text(text)
    git("init", "-q", "-b", "main")
    git("add", "-A")
    git("commit", "-qm", "start")
    for path, a, b in edits:
        text = (root / path).read_text()
        assert a in text, f"{path} has no {a}"
        (root / path).write_text(text.replace(a, b))
    git("commit", "-qam", "change")


def work(binary, args, root):
    """Instructions, in millions. None when the build does not have the report."""
    cmd = ["valgrind", "--tool=cachegrind", "--cache-sim=no", "--cachegrind-out-file=/dev/null", binary, *args]
    p = subprocess.run(cmd, cwd=root, capture_output=True, text=True, env=dict(os.environ, RAYON_NUM_THREADS="1"))
    if "unexpected argument" in p.stderr:
        return None
    if p.returncode:
        sys.exit(f"{' '.join([binary, *args])} failed:\n{p.stderr}")
    return int(re.search(r"I\s+refs:\s+([\d,]+)", p.stderr).group(1).replace(",", "")) / 1e6


def main():
    if len(sys.argv) not in (3, 4):
        sys.exit(__doc__)
    binaries = [os.path.abspath(b) for b in sys.argv[1:3]]
    limit = float(sys.argv[3]) if len(sys.argv) == 4 else 3
    slower = []
    with tempfile.TemporaryDirectory(prefix="waterline-speed-") as tmp:
        roots = {False: Path(tmp) / "small", True: Path(tmp) / "large"}
        write(roots[False], EDITS)
        write(roots[True], LARGE)
        with ThreadPoolExecutor(os.cpu_count()) as pool:
            runs = {name: [pool.submit(work, b, args, roots[large]) for b in binaries] for name, (args, large) in REPORTS.items()}
            print("| Report | Before | After | Change |\n| --- | ---: | ---: | ---: |")
            for name, pair in runs.items():
                old, new = (r.result() for r in pair)
                if old is None or new is None:
                    print(f"| `{name}` | | | in one build only |")
                    continue
                change = (new / old - 1) * 100
                print(f"| `{name}` | {old:,.0f}M | {new:,.0f}M | {change:+.1f}% |")
                if change > limit:
                    slower.append(name)
    print(f"\nInstructions on a made-up app, in millions. More than {limit:g}% more is too much.")
    if slower:
        print(f"\nSlower: {', '.join(slower)}.")
        sys.exit(1)


if __name__ == "__main__":
    main()
