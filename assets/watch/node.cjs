// `waterline watch` loads this into every Node process of the command, before the app's code. It writes one line for each
// event beside itself, and never changes what the app does: each part gives up quietly when something is not as expected.
'use strict';
const fs = require('node:fs');
const path = require('node:path');
const { createHash } = require('node:crypto');
const { threadId } = require('node:worker_threads');

const now = () => performance.timeOrigin + performance.now();
let file;

/** Written at once: a test runner stops its processes without telling them. */
function say(event) {
  try {
    file ??= fs.openSync(path.join(__dirname, `${process.pid}-${threadId}.jsonl`), 'a');
    fs.writeSync(file, JSON.stringify(event) + '\n');
  } catch {}
}

const hash = (text) => createHash('sha1').update(text).digest('base64').slice(0, 12);

/** The test that runs now, in Vitest and Jest. */
function test() {
  try {
    const vitest = globalThis.__vitest_worker__;
    if (vitest) return `${vitest.filepath ?? ''}|${vitest.current?.id ?? ''}`;
    const jest = globalThis[Symbol.for('$$jest-matchers-object')]?.state;
    if (jest) return `${jest.testPath}|${jest.currentTestName}`;
  } catch {}
}

for (const part of ['requests.cjs']) {
  try {
    require(path.join(__dirname, part))({ say, now, hash, test });
  } catch {}
}
