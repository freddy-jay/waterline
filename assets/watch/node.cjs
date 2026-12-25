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
    if (file === undefined) {
      file = fs.openSync(path.join(__dirname, `${process.pid}-${threadId}.jsonl`), 'a');
      say({ kind: 'start', cwd: process.cwd() });
    }
    fs.writeSync(file, JSON.stringify(event) + '\n');
  } catch {}
}

const hash = (text) => createHash('sha1').update(text).digest('base64').slice(0, 12);

/** Where the app's globals are: Jest runs each test file in a context of its own. */
let scope = globalThis;

/** The test that runs now, in Vitest and Jest. */
function test() {
  try {
    const vitest = globalThis.__vitest_worker__;
    if (vitest) return `${vitest.filepath ?? ''}|${vitest.current?.id ?? ''}`;
    const jest = scope[Symbol.for('$$jest-matchers-object')]?.state;
    if (jest) return `${jest.testPath}|${jest.currentTestName}`;
  } catch {}
}

const tools = { say, now, hash, test };

/** Nothing that goes wrong here may reach the app. */
function load(part, ...args) {
  try {
    return require(path.join(__dirname, part))(...args);
  } catch {}
}

const { fetch } = globalThis;
const requests = load('requests.cjs', tools);
if (requests) load('http.cjs', requests);
load('redraws.cjs', tools);
load('pages.cjs', { say, fetch });

const vm = require('node:vm');
const { createContext } = vm;
vm.createContext = function (...args) {
  const context = Reflect.apply(createContext, this, args);
  scope = context;
  load('redraws.cjs', tools, context);
  return context;
};
