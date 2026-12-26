// The pages that Playwright opens. The same scripts run in each page, before its own, and hand their lines to this
// process, which knows the files behind a bundle: it reads the source map the page's server has beside it.
'use strict';
const fs = require('node:fs');
const path = require('node:path');
const Module = require('node:module');

const BINDING = '__waterline_say';
const PLACE = /(https?:\/\/[^\s()]+?):(\d+):(\d+)(?=\)?$)/;

const part = (name) => `(module) => {${fs.readFileSync(path.join(__dirname, name), 'utf8')}\n}`;

/** What runs in a page. Each document is compared with itself alone, as a test is. */
const inPage = () => `(() => {
  const clock = performance.now.bind(performance), zero = performance.timeOrigin;
  const id = 'page ' + Math.random();
  const hash = (text) => {
    let a = 0xdeadbeef, b = 0x41c6ce57;
    for (let i = 0; i < text.length; i++) {
      a = Math.imul(a ^ text.charCodeAt(i), 2654435761);
      b = Math.imul(b ^ text.charCodeAt(i), 1597334677);
    }
    return (a >>> 0).toString(36) + (b >>> 0).toString(36);
  };
  const tools = {
    say: (event) => { try { window.${BINDING}(JSON.stringify(event)); } catch {} },
    now: () => zero + clock(), hash, test: () => id,
  };
  const load = (part, given) => { try { const module = {}; part(module); return module.exports(given); } catch {} };
  let taps;
  const requests = load(${part('requests.cjs')}, { ...tools, sent: () => taps?.sent() });
  if (requests) load(${part('xhr.cjs')}, requests);
  const who = load(${part('redraws.cjs')}, tools);
  taps = load(${part('taps.cjs')}, { ...tools, who });
})()`;

module.exports = ({ say, fetch }) => {
  /** The source map of a script, by its address: null when it has none. */
  const maps = new Map();
  const load = async (url) => {
    const code = await (await fetch(url)).text();
    // Expo writes another comment after it.
    const name = [...code.matchAll(/^\s*\/\/[#@] sourceMappingURL=(\S+)\s*$/gm)].at(-1)?.[1];
    if (!name) return null;
    const read = async (address) => new Module.SourceMap(await (await fetch(address)).json());
    // The address can be that of a dev server that does not run: then the map is beside the script.
    return read(new URL(name, url)).catch(() => read(`${url.replace(/[?#].*$/, '')}.map`)).catch(() => {
      say({ kind: 'note', note: 'lost_map' });
    });
  };
  const mapOf = (url) => {
    if (!maps.has(url)) {
      const entry = { map: undefined };
      entry.ready = load(url).catch(() => null).then((map) => {
        entry.map = map;
        if (map === null) say({ kind: 'note', note: 'no_map' });
      });
      maps.set(url, entry);
    }
    return maps.get(url);
  };

  /** Where the app can be: the repository, and the directories of its packages. The command can run anywhere. */
  let where;
  const places = () => {
    try {
      where ??= JSON.parse(fs.readFileSync(path.join(__dirname, 'places.json'), 'utf8'));
    } catch {
      where = { root: process.cwd(), packages: [] };
    }
    return where;
  };
  /** A file named by a source map, on this disk. */
  const onDisk = (source) => {
    const name = source.replace(/^\w+:\/\/[^/]*/, '').replace(/\?.*$/, '');
    const inside = path.normalize(name).replace(/^[./\\]+/, '');
    const { root, named, packages } = places();
    const there = (dirs) => dirs.map((d) => path.join(d, inside)).find((f) => fs.existsSync(f));
    if (path.isAbsolute(name) && fs.existsSync(name)) return name;
    const cwd = process.cwd();
    // The command can run in another checkout of the named repository, which has a file of the same name.
    const elsewhere = named && path.relative(root, cwd).split(path.sep)[0] === '..';
    const found = there(elsewhere ? [root] : [cwd, root]);
    if (found) return found;
    // Two packages can have a file of this name: then it is not known which one ran.
    const [one, ...others] = packages.map((p) => path.join(p, inside)).filter((f) => fs.existsSync(f));
    return others.length ? undefined : one ?? there([cwd]);
  };
  const original = (line) => {
    const [, url, row, column] = line.match(PLACE) ?? [];
    const map = url && maps.get(url)?.map;
    if (!map) return line;
    const at = map.findEntry(row - 1, column - 1);
    const file = at.originalSource && onDisk(at.originalSource);
    return file ? line.replace(PLACE, `${file}:${at.originalLine + 1}:${at.originalColumn + 1}`) : line;
  };

  /** Each stack of an event, wherever it is. */
  const stacks = function* (event) {
    if (event.stack) yield [event, 'stack'];
    if (event.kind === 'tap') yield [event, 'at'];
    for (const owner of event.owners ?? []) yield* [[owner, 'inside'], [owner, 'outside']];
    for (const top of event.tops ?? []) for (const of of [top, ...top.parts]) yield* [[of, 'inside'], [of, 'outside']];
  };
  const waiting = new Set();
  const write = (event) => {
    if (!waiting.delete(event)) return;
    for (const [of, key] of stacks(event)) of[key] = of[key].map(original);
    say(event);
  };
  // The process can end before a map was read: then without it.
  process.on('exit', () => waiting.forEach(write));
  const heard = (_, line) => {
    try {
      const event = { ...JSON.parse(line), page: true };
      waiting.add(event);
      const urls = new Set([...stacks(event)].flatMap(([of, key]) => of[key].map((l) => l.match(PLACE)?.[1]).filter(Boolean)));
      const open = [...urls].map(mapOf).filter((m) => m.map === undefined);
      if (open.length) Promise.all(open.map((m) => m.ready)).then(() => write(event));
      else write(event);
    } catch {}
  };

  const watched = new WeakSet();
  const watch = async (context) => {
    if (context && !watched.has(context)) {
      watched.add(context);
      try {
        await context.exposeBinding(BINDING, heard);
        await context.addInitScript({ content: inPage() });
      } catch {}
    }
    return context;
  };
  /** Runs `then` on what a method of this object's class gives, once for each class. */
  const after = (object, method, then) => {
    const proto = Object.getPrototypeOf(object);
    const real = proto?.[method];
    if (typeof real !== 'function' || watched.has(real)) return;
    const wrapped = async function (...args) {
      return then(await Reflect.apply(real, this, args));
    };
    watched.add(wrapped);
    proto[method] = wrapped;
  };
  const browser = (b) => {
    if (b) after(b, 'newContext', watch);
    return b;
  };

  const real = Module._load;
  Module._load = function (name, ...rest) {
    const loaded = Reflect.apply(real, this, [name, ...rest]);
    try {
      if (/playwright/.test(name) && loaded?.chromium?.launch) {
        for (const method of ['launch', 'connect', 'connectOverCDP']) after(loaded.chromium, method, browser);
        after(loaded.chromium, 'launchPersistentContext', watch);
      }
    } catch {}
    return loaded;
  };
};
