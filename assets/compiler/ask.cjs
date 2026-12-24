// Asks the project's own React Compiler what it makes of each file. Gets `{ from, files: [{ file, text? }] }` on stdin and
// writes a line of JSON for each file that has a component or a hook. No file changes: the compiled code is thrown away.
'use strict';
const fs = require('node:fs');
const path = require('node:path');
const { createRequire } = require('node:module');

/** Packages that bring the compiler or Babel with them, for installs that keep a package's own dependencies out of reach. */
const HOSTS = ['babel-preset-expo', '@vitejs/plugin-react', '@expo/metro-config', 'expo', '@babel/preset-react', 'next'];
const say = (line) => fs.writeSync(1, `${JSON.stringify(line)}\n`);

const { from, files } = JSON.parse(fs.readFileSync(0, 'utf8'));

const find = (names) => {
  const here = createRequire(path.join(from, 'x.js'));
  const from_ = [here, ...HOSTS.flatMap((h) => {
    try {
      return [createRequire(here.resolve(h))];
    } catch {
      return [];
    }
  })];
  for (const require of from_) {
    for (const name of names) {
      try {
        return { module: require(name), at: require.resolve(name) };
      } catch {}
    }
  }
};
const plugin = find(['babel-plugin-react-compiler', 'next/dist/compiled/babel-plugin-react-compiler']);
const babel = find(['@babel/core', 'next/dist/compiled/babel/core']);
if (!plugin || !babel) {
  say({ missing: plugin ? '@babel/core' : 'babel-plugin-react-compiler' });
  process.exit(0);
}

/** What the project sets for the compiler in its Babel config. A bundler's config is not read. */
const own = (() => {
  try {
    const config = babel.module.loadPartialConfigSync({ filename: files[0].file, cwd: from, root: from });
    const named = config.options.plugins.find((p) => /react-compiler/.test(p.file?.request ?? ''));
    const expo = config.options.presets.map((p) => p.options?.['react-compiler'] ?? p.options?.web?.['react-compiler']).find((o) => o && typeof o === 'object');
    return named?.options ?? expo ?? {};
  } catch {
    return {};
  }
})();

let dir = path.dirname(plugin.at);
while (!fs.existsSync(path.join(dir, 'package.json')) && dir !== path.dirname(dir)) dir = path.dirname(dir);
let version = null;
try {
  version = JSON.parse(fs.readFileSync(path.join(dir, 'package.json'), 'utf8')).version ?? null;
} catch {}
say({ version });

/** The first line of a message: the rest are links and advice. */
const short = (text) => String(text ?? '').split('\n')[0].trim();

const ask = ({ file, text }) => {
  const code = text ?? fs.readFileSync(file, 'utf8');
  // Nothing in it that the compiler looks at: neither a hook nor an element.
  if (!/\buse[A-Z(]|<[A-Za-z_>]|\bcreateElement\b/.test(code)) return;
  const compiled = new Set();
  const skipped = new Map();
  const logger = {
    logEvent(_, e) {
      const at = e.fnLoc?.start.line ?? 0;
      if (e.kind === 'CompileSuccess') compiled.add(at);
      if (!['CompileError', 'CompileSkip', 'PipelineError'].includes(e.kind)) return;
      const detail = e.detail?.options ?? e.detail ?? {};
      const place = e.loc ?? e.detail?.primaryLocation?.() ?? e.detail?.loc ?? detail.loc;
      if (!skipped.has(at)) skipped.set(at, { line: at, told: e.kind === 'CompileSkip', why: [] });
      const told = e.kind === 'CompileSkip';
      const why = { line: place?.start?.line ?? null, reason: told ? 'a directive turns it off' : short(detail.reason ?? e.data), rule: detail.category ?? null };
      const all = skipped.get(at).why;
      if (!all.some((w) => w.line === why.line && w.reason === why.reason)) all.push(why);
    },
  };
  const types = /\.[cm]?tsx?$/.test(file) ? ['typescript'] : ['flow'];
  const options = {
    filename: file, cwd: from, babelrc: false, configFile: false, ast: false, code: false,
    parserOpts: { plugins: [...types, ...(/\.[cm]?ts$/.test(file) ? [] : ['jsx']), 'decorators-legacy'] },
    plugins: [[plugin.module, { ...own, panicThreshold: 'none', noEmit: true, logger }]],
  };
  let error;
  try {
    babel.module.transformSync(code, options);
  } catch (e) {
    error = short(e.message);
  }
  // The compiler can try a function again after an error, and then make it.
  return { file, compiled: compiled.size, skipped: [...skipped.values()].filter((s) => !compiled.has(s.line)), error };
};
for (const f of files) {
  const answer = ask(f);
  if (answer) say(answer);
}
