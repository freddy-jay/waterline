// What `waterline watch --json` must say of `watch.spec.ts`: the loop, the second read, the redraw that changes nothing, and the rows that
// draw along when the count changes. Reads the report from stdin.
import assert from 'node:assert/strict';
import { text } from 'node:stream/consumers';

const { exit, requests, redraws, notes } = JSON.parse(await text(process.stdin));
const at = ({ file, name }) => `${file}:${name}`;
assert.equal(exit, 0);
assert.deepEqual(notes, []);
// `prepare` asks twice, for the test and not for the page.
assert.equal(requests.by_tests, 2);
assert.deepEqual(requests.loops.map((l) => [l.path, l.most, l.one_by_one, at(l.code[0])]), [['/api/orders/:id', 30, true, 'watch/orders.tsx:load']]);
assert.deepEqual(requests.again.map((a) => [a.path, a.times, a.together, a.code.some((c) => at(c) === 'watch/orders.tsx:loadShop')]), [['/api/shop', 1, 1, true]]);
assert.deepEqual(redraws.nothing_changed.map((r) => [r.name, r.times, r.drew, r.why.equal, r.code.file]), [['Orders', 1, 31, true, 'watch/orders.tsx']]);
assert.deepEqual(redraws.much_for_little.map((r) => [r.name, r.idle, r.along.name, r.along.new_props]), [['Orders', 30, 'OrderRow', []]]);
// `Heading` is written as React Compiler does, the others are not.
assert.deepEqual([redraws.compiler.state, redraws.compiler.compiled], ['compiled', 1]);
assert.ok(redraws.much_for_little.every((r) => r.compiled === false));
console.log('waterline watch saw the loop and the needless redraws in the page');
