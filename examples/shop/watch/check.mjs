// What `waterline watch --json` must say of `watch.spec.ts`: the loop, the second read, the redraw that changes nothing, and the rows that
// draw along when the count changes. Reads the report from stdin.
import assert from 'node:assert/strict';
import { text } from 'node:stream/consumers';

const { exit, requests, redraws, taps, notes } = JSON.parse(await text(process.stdin));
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
// `Clear` changes nothing, so it has no result. `Save` answers at once and waits for two requests of 200 ms.
// `Open` and `Paid` are one component at two places.
const ofTimer = (t) => ['start', 'add', 'lap', 'mark', 'reset', 'race', 'look'].includes(t.test_id);
const [save, ...quick] = taps.filter((t) => !ofTimer(t));
const shown = (t) => [t.element, t.test_id, t.code.map((c) => c.name).join(' in '), t.times, t.requests, t.unfinished];
assert.deepEqual(shown(save), ['button', 'save', 'Save in Actions', 1, 2, 0]);
assert.deepEqual(quick.map(shown).sort(), [
  ['button', null, 'Button in Filters', 1, 0, 0],
  ['button', null, 'Button in Filters', 1, 0, 0],
  ['button', null, 'Orders', 1, 0, 0],
]);
assert.equal(new Set([save, ...quick].map((t) => t.code[0].line)).size, 4);
assert.ok(save.ms >= 400 && save.waited >= 380 && save.waited <= save.ms && save.ms < save.waited + 200 && save.first < 200, JSON.stringify(save));
assert.ok(quick.every((t) => t.ms < 200 && t.ms === t.first), JSON.stringify(quick));
// The result of `Race` is its third clock, first drawn after 500 ms.
// The clock of the others ticks every 300 ms until the page closes: only its first tick is a result, that of `Start`.
const timer = Object.fromEntries(taps.filter(ofTimer).map((t) => [t.test_id, t]));
assert.ok(timer.start.most < 600 && timer.add.times === 2 && timer.lap.times === 4, JSON.stringify(timer));
assert.ok([timer.add, timer.lap, timer.mark, timer.reset, timer.look].every((t) => t?.most < 280), JSON.stringify(timer));
assert.ok(timer.race.most >= 480 && timer.race.most < 700, JSON.stringify(timer.race));
console.log('waterline watch saw the loop and the needless redraws in the page');
