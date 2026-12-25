// What React hands to its developer tools, made by hand: a tree before and after an update. No package to install.
import { fileURLToPath } from 'node:url';

const file = fileURLToPath(new URL('./src/List.js', import.meta.url));
const at = (name, line) => ({ stack: `Error\n    at ${name} (${file}:${line}:1)` });
const List = Object.assign(() => {}, { displayName: 'List' });
const Row = Object.assign(() => {}, { displayName: 'Row' });
const Clock = Object.assign(() => {}, { displayName: 'Clock' });

/** A component or an element, before and after; `state` is what its hook held. */
function node({ type, props = [{}, {}], state, children = [], line }) {
  const host = typeof type === 'string';
  const [before, after] = [0, 1].map((i) => ({
    tag: host ? 5 : 0, type, flags: host ? 0 : i, memoizedProps: props[i],
    memoizedState: state ? { queue: {}, memoizedState: state[i], next: null } : null,
  }));
  after.alternate = before;
  children.forEach((c, i) => {
    for (const [n, own] of [[before, c.alternate], [after, c]]) {
      if (i === 0) n.child = own;
      else (n === before ? children[i - 1].alternate : children[i - 1]).sibling = own;
      own._debugOwner = n;
      if (line) own._debugStack = at(type.displayName, line);
    }
  });
  return after;
}

const commit = (child) => {
  const top = node({ type: 'root', children: [child] });
  globalThis.__REACT_DEVTOOLS_GLOBAL_HOOK__.onCommitFiberRoot(1, { current: top });
};
const text = (a, b) => node({ type: 'span', props: [{ children: a, onClick: () => a }, { children: b, onClick: () => b }] });
const row = (i, b = i) => node({ type: Row, props: [{ id: i, style: {} }, { id: i, style: {} }], line: 3, children: [text(i, b)] });
const rows = Array.from({ length: 30 }, (_, i) => i);

// One row of thirty changed.
commit(node({ type: List, state: [{ picked: 'private' }, { picked: 'other' }], line: 2, children: rows.map((i) => row(i, i === 4 ? 'new' : i)) }));
// Another object with the same content: no row changed.
for (let i = 0; i < (process.env.UPDATES ?? 1); i++) {
  commit(node({ type: List, state: [{ picked: 1 }, { picked: 1 }], line: 2, children: rows.map((i) => row(i)) }));
}
// A small one that has to change.
commit(node({ type: Clock, state: [1, 2], line: 4, children: [text('10:00', '10:01')] }));
