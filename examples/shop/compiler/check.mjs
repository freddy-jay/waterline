// What `waterline compiler --json` must say of the files here. Reads the report from stdin.
import assert from 'node:assert/strict';
import { text } from 'node:stream/consumers';

const { compiler, used_in, compiled, skipped, unread } = JSON.parse(await text(process.stdin));
assert.ok(compiler && used_in);
assert.deepEqual([compiled, unread], [3, []]);
assert.deepEqual(skipped.map((s) => [s.name, s.line, s.screens, s.turned_off, s.why[0].line]), [
  ['Draws', 4, 2, false, 6],
  ['Loads', 10, 1, false, 13],
  ['ByHand', 22, 1, true, 23],
]);
assert.ok(skipped.every((s) => s.why.every((w) => w.reason)));
console.log('waterline compiler named the components that React Compiler skips');
