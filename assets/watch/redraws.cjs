// The components React draws again, and whether what they draw changed. React tells the hook of its developer tools about
// each commit; this is such a hook. It works where React runs: a test, a page, a phone. Values the app holds can be
// private: a line names props and fields, never what is in them.
'use strict';

module.exports = ({ say, now, test }, target = globalThis) => {
  const FUNCTION = 0, CLASS = 1, TEXT = 6, FORWARD_REF = 11, MEMO = 14, SIMPLE_MEMO = 15;
  const HOST = new Set([5, 26, 27]);
  const COMPONENT = new Set([FUNCTION, CLASS, FORWARD_REF, MEMO, SIMPLE_MEMO]);
  const RAN = 1;

  const nameOf = ({ type }) => type?.displayName || type?.name || type?.render?.displayName || type?.render?.name || type?.type?.displayName || type?.type?.name || '';

  /** Whether two values hold the same. Functions count as the same: a new one draws nothing new. */
  let budget = 0;
  const same = (a, b, depth) => {
    if (Object.is(a, b)) return true;
    if (typeof a !== typeof b) return false;
    if (typeof a === 'function') return true;
    if (!a || !b || typeof a !== 'object' || depth === 0 || --budget < 0) return false;
    if (Object.getPrototypeOf(a) !== Object.getPrototypeOf(b) || a instanceof Map || a instanceof Set || a instanceof Date) return false;
    // An element of React: its owner leads back to the whole tree.
    if (a.$$typeof) return a.type === b.type && a.key === b.key && same(a.props, b.props, depth - 1);
    const keys = Object.keys(a);
    return keys.length === Object.keys(b).length && keys.every((k) => k in b && same(a[k], b[k], depth - 1));
  };
  const alike = (a, b) => ((budget = 2000), same(a, b, 6));

  const isText = (v) => typeof v === 'string' || typeof v === 'number';
  const hostChanged = (a, b) => {
    for (const k of new Set([...Object.keys(a), ...Object.keys(b)])) {
      if (k === 'children' ? (isText(a[k]) || isText(b[k])) && a[k] !== b[k] : !alike(a[k], b[k])) return true;
    }
    return false;
  };

  /** Which props are not the same object, by name. */
  const newProps = (a, b) => (a === b || !a || !b ? [] : [...new Set([...Object.keys(a), ...Object.keys(b)])].filter((k) => !Object.is(a[k], b[k])));

  /** What made a component draw by itself, or undefined when the one above it did. */
  const cause = (p, n) => {
    const of = (what, a, b) => {
      const fields = a && b && typeof a === 'object' && typeof b === 'object' && !Array.isArray(a) ? newProps(a, b).slice(0, 5) : [];
      return { what, fields, equal: typeof a === 'object' && a !== null && alike(a, b) };
    };
    if (n.tag === CLASS) {
      if (p.memoizedState !== n.memoizedState) return of('state', p.memoizedState, n.memoizedState);
    } else {
      for (let a = p.memoizedState, b = n.memoizedState; a && b; a = a.next, b = b.next) {
        if (a.queue && !Object.is(a.memoizedState, b.memoizedState)) return of('state', a.memoizedState, b.memoizedState);
      }
    }
    for (let a = p.dependencies?.firstContext, b = n.dependencies?.firstContext; a && b; a = a.next, b = b.next) {
      if (!Object.is(a.memoizedValue, b.memoizedValue)) return of('context', a.memoizedValue, b.memoizedValue);
    }
  };

  /**
   * Whether React Compiler made this component. What it makes begins by asking for a cache of a fixed size, which React
   * keeps with the component. A compiled hook asks for one too, so the size must also be in the component's first lines.
   * Undefined when it cannot be told: a class, or code whose text is not there.
   */
  const compiled = ({ tag, type, updateQueue, memoizedState }) => {
    const code = tag === FORWARD_REF ? type.render : type;
    const text = typeof code === 'function' && tag !== CLASS ? Function.prototype.toString.call(code) : '';
    if (!text.includes('{') || /\[(native code|bytecode)\]/.test(text)) return undefined;
    // React 19 has a place for it, before that it is in the first hook.
    const hook = memoizedState?.memoizedState?.[0];
    const cache = updateQueue?.memoCache?.data?.[0] ?? (hook?.[Symbol.for('react.memo_cache_sentinel')] ? hook : undefined);
    if (!cache) return false;
    const start = text.slice(text.indexOf('{') + 1).slice(0, 300);
    return new RegExp(`=\\s*(\\(0,\\s*)?[\\w$.\\["'\\]]+\\)?\\(${cache.length}\\)`).test(start);
  };

  /** Where a component is written, and whether it was compiled: an element it makes keeps the stack it was made on (React 19) or its file (18). */
  const places = new WeakMap();
  const lines = (fiber) => {
    const { _debugStack: stack, _debugSource: source } = fiber;
    if (source) return [`at ${source.fileName}:${source.lineNumber}:1`];
    return typeof stack?.stack === 'string' ? stack.stack.split('\n').slice(1, 12).map((l) => l.trim()) : [];
  };
  const place = (fiber) => {
    let found = places.get(fiber.type);
    if (!found) {
      let left = 200;
      const made = (f) => {
        for (; f && left-- > 0; f = f.sibling) {
          if (f._debugOwner && (f._debugOwner === fiber || f._debugOwner === fiber.alternate)) return lines(f);
          const below = made(f.child);
          if (below) return below;
        }
      };
      found = { inside: made(fiber.child) ?? [], outside: lines(fiber), compiled: compiled(fiber) };
      // One that makes no element of its own yet, such as before its data is there, can make one later.
      if (found.inside.length) places.set(fiber.type, found);
    }
    return found;
  };

  /**
   * Walks what was drawn again below `n`. Gives whether anything there changed, how many components drew, how many of
   * them for nothing, and the topmost of these.
   */
  const walk = (n, inside, tops) => {
    const p = n.alternate;
    if (!p) return { changed: true, drew: 0, idle: 0, parts: [] };
    const drew = COMPONENT.has(n.tag) && (n.flags & RAN) !== 0;
    const out = { changed: false, drew: 0, idle: 0, parts: [] };
    if (n.memoizedProps !== p.memoizedProps) {
      if (HOST.has(n.tag)) out.changed = hostChanged(p.memoizedProps, n.memoizedProps);
      else if (n.tag === TEXT) out.changed = true;
      // It draws nothing here, as a stand-in in a test does: the real one would show its props.
      else if (drew && !n.child && !p.child) out.changed = !alike(p.memoizedProps, n.memoizedProps);
    }
    if (n.deletions?.length) out.changed = true;
    if (n.child !== p.child) {
      for (let c = n.child; c; c = c.sibling) {
        const below = walk(c, inside || drew, tops);
        out.changed ||= below.changed;
        out.drew += below.drew;
        out.idle += below.idle;
        out.parts.push(...below.parts);
      }
    }
    if (!drew) return out;
    out.drew++;
    if (!out.changed) {
      out.idle = out.drew;
      out.parts = [{ fiber: n, idle: out.idle }];
    }
    const why = inside ? undefined : cause(p, n);
    if (why && out.idle) tops.push({ fiber: n, why, ...out });
    return out;
  };

  /** The parts drawn for nothing, the same component once. */
  const summary = (parts) => {
    const by = new Map();
    for (const { fiber, idle } of parts) {
      const props = newProps(fiber.alternate.memoizedProps, fiber.memoizedProps);
      const s = by.get(fiber.type) ?? by.set(fiber.type, { name: nameOf(fiber), ...place(fiber), times: 0, idle: 0, props: new Set() }).get(fiber.type);
      s.times++;
      s.idle += idle;
      props.forEach((k) => s.props.add(k));
    }
    return [...by.values()].sort((a, b) => b.idle - a.idle).slice(0, 6).map((s) => ({ ...s, props: [...s.props].slice(0, 8) }));
  };

  /** Whether React's Strict Mode is on somewhere on the way to the app: it is near the top of the tree, or nowhere. */
  const STRICT = 8;
  let strict = false;
  const lookForStrict = (root) => {
    let left = 50;
    for (let f = root.current.child; f && left-- > 0 && !strict; f = f.child) strict = (f.mode & STRICT) !== 0;
    if (strict) say({ kind: 'note', note: 'strict_mode' });
  };

  const commit = (root) => {
    const tops = [];
    const { drew, idle } = walk(root.current, false, tops);
    if (!drew) return;
    say({
      kind: 'commit',
      at: now(),
      test: test(),
      drew,
      idle,
      tops: tops.map(({ fiber, why, changed, drew, idle, parts }) => ({
        name: nameOf(fiber), ...place(fiber), why, changed, drew, idle, ms: fiber.actualDuration, parts: changed ? summary(parts) : [],
      })),
    });
  };

  const nothing = () => {};
  const hook = (target.__REACT_DEVTOOLS_GLOBAL_HOOK__ ??= {
    supportsFiber: true,
    renderers: new Map(),
    inject(renderer) {
      this.renderers.set(this.renderers.size + 1, renderer);
      return this.renderers.size;
    },
    checkDCE: nothing,
    onScheduleFiberRoot: nothing,
    onCommitFiberUnmount: nothing,
    onPostCommitFiberRoot: nothing,
  });
  const { inject } = hook;
  hook.inject = function (renderer) {
    if (renderer?.bundleType === 0) say({ kind: 'note', note: 'release' });
    return inject.call(this, renderer);
  };
  const before = hook.onCommitFiberRoot;
  hook.onCommitFiberRoot = function (id, root, ...rest) {
    try {
      // Only the development build does more because of it.
      if (!strict && this.renderers?.get(id)?.bundleType === 1) lookForStrict(root);
      commit(root);
    } catch {}
    return before?.call(this, id, root, ...rest);
  };

  /** Where an element of a page is written, and the components around it, the nearest first. */
  return (element) => {
    const owners = [];
    const key = Object.keys(element).find((k) => k.startsWith('__reactFiber$'));
    for (let f = element[key]; f && owners.length < 12; f = f.return) {
      if (COMPONENT.has(f.tag)) owners.push({ name: nameOf(f), inside: place(f).inside, outside: lines(f) });
    }
    return { at: element[key] ? lines(element[key]) : [], owners };
  };
};
