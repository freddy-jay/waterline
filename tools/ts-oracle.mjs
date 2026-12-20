// Independent check: screens reached from a declaration, computed with the TypeScript language service
// (findReferences, which follows imports, re-exports, aliases and scopes) instead of waterline's or the prototype's graph.
// A reference inside a top-level declaration adds that declaration; inside other top-level code, every declaration of
// the file (the same "importing runs top-level code" rule); inside a route file, the screen.
// mode=value skips references in type positions and walks no further through hub files (waterline's "draws" tier).
import { createRequire } from 'node:module';
import fs from 'node:fs';
import path from 'node:path';
//
// Usage: node tools/ts-oracle.mjs <repo> <file>[:symbol] <app dir> <routes dir> [hub prefix] [value|all]
// Needs `typescript` resolvable from the repo (its node_modules), and the app's tsconfig to load.
const [repo, target, app, routesArg, hubArg = '', mode = 'value'] = process.argv.slice(2);
const require = createRequire(path.join(repo, 'package.json'));
const ts = require('typescript');
const appDir = path.join(repo, app);
const cfg = ts.getParsedCommandLineOfConfigFile(path.join(appDir, 'tsconfig.json'), {}, { ...ts.sys, onUnRecoverableConfigFileDiagnostic: () => {} });
const files = cfg.fileNames.filter((f) => !/__tests__|\.test\.|\.spec\.|\.stories\.|\/test\/|\/tests\/|\.d\.ts$/.test(f));
const host = {
  getScriptFileNames: () => files, getScriptVersion: () => '1',
  getScriptSnapshot: (f) => (fs.existsSync(f) ? ts.ScriptSnapshot.fromString(fs.readFileSync(f, 'utf8')) : undefined),
  getCurrentDirectory: () => appDir, getCompilationSettings: () => cfg.options, getDefaultLibFileName: ts.getDefaultLibFilePath,
  fileExists: ts.sys.fileExists, readFile: ts.sys.readFile, readDirectory: ts.sys.readDirectory, directoryExists: ts.sys.directoryExists, getDirectories: ts.sys.getDirectories,
  realpath: ts.sys.realpath,
};
const ls = ts.createLanguageService(host);
const program = ls.getProgram();
const rel = (f) => path.relative(repo, f);
const routes = routesArg.replace(/\/$/, '') + '/';
const hub = (f) => hubArg !== '' && rel(f).startsWith(hubArg);

// Top-level declarations of a file: [{ names, node, statement }]
function tops(sf) {
  const out = [];
  for (const st of sf.statements) {
    if (ts.isImportDeclaration(st) || ts.isExportDeclaration(st) || ts.isImportEqualsDeclaration(st)) continue;
    if (ts.isVariableStatement(st)) for (const d of st.declarationList.declarations) out.push({ names: names(d.name), node: d, st });
    else if (st.name && ts.isIdentifier(st.name)) out.push({ names: [st.name.text], node: st, st });
    else if (ts.isExportAssignment(st) || ts.isFunctionDeclaration(st) || ts.isClassDeclaration(st)) out.push({ names: ['default'], node: st, st });
    else out.push({ names: ['(module)'], node: st, st });
  }
  return out;
}
function names(n) { return ts.isIdentifier(n) ? [n.text] : n.elements.flatMap((e) => (ts.isOmittedExpression(e) ? [] : names(e.name))); }
function isTypePos(node) {
  for (let n = node; n; n = n.parent) {
    if (ts.isTypeNode(n) && !ts.isExpressionWithTypeArguments(n)) return true;
    if (ts.isInterfaceDeclaration(n) || ts.isTypeAliasDeclaration(n)) return true;
    if (ts.isExpressionWithTypeArguments(n) && n.parent && ts.isHeritageClause(n.parent) && n.parent.token === ts.SyntaxKind.ImplementsKeyword) return true;
  }
  return false;
}
function inImportExport(node) {
  for (let n = node; n; n = n.parent) if (ts.isImportDeclaration(n) || ts.isExportDeclaration(n) || ts.isImportSpecifier(n) || ts.isExportSpecifier(n) || ts.isImportClause(n)) return true;
  return false;
}
const nodeAt = (sf, pos) => { let found; const visit = (n) => { if (pos >= n.getStart(sf) && pos < n.getEnd()) { found = n; ts.forEachChild(n, visit); } }; visit(sf); return found; };

const [tfile, tsym] = target.split(':');
const seen = new Set();
const queue = [];
const screens = new Set();
const layouts = new Set();
const push = (file, decl, start) => {
  const key = rel(file) + ':' + decl.names.join(',');
  if (seen.has(key)) return;
  seen.add(key);
  if (rel(file).startsWith(routes)) { (rel(file).includes('_layout') ? layouts : screens).add(rel(file)); }
  if (mode === 'value' && !start && hub(file)) return;
  queue.push({ file, decl });
};
const sf0 = program.getSourceFile(path.join(repo, tfile));
for (const d of tops(sf0)) if (!tsym || d.names.includes(tsym)) push(sf0.fileName, d, true);
let i = 0;
while (i < queue.length) {
  const { file, decl } = queue[i++];
  const sf = program.getSourceFile(file);
  // Top-level code: every declaration in the file is reached, and so is everything importing the file.
  if (decl.names[0] === '(module)') { for (const d of tops(sf)) push(file, d); }
  const idents = decl.names[0] === '(module)' || decl.names[0] === 'default' && !decl.node.name ? [] : [decl.node.name ?? decl.node];
  const targets = [];
  if (ts.isVariableDeclaration(decl.node)) { const c = []; const v = (n) => { if (ts.isIdentifier(n)) c.push(n); else ts.forEachChild(n, v); }; v(decl.node.name); targets.push(...c); }
  else if (decl.node.name) targets.push(decl.node.name);
  else if (decl.names[0] === 'default') targets.push(decl.st.getFirstToken(sf)); // export default <expr>: find refs to the default export
  for (const t of targets) {
    const refs = ls.findReferences(file, t.getStart(sf)) ?? [];
    for (const r of refs) for (const e of r.references) {
      if (e.isDefinition) continue;
      const rsf = program.getSourceFile(e.fileName);
      if (!rsf || !files.includes(e.fileName)) continue;
      const n = nodeAt(rsf, e.textSpan.start);
      if (inImportExport(n)) {
        // A route file that re-exports (`export { default } from`) is the screen itself.
        if (rel(e.fileName).startsWith(routes) && ts.findAncestor(n, ts.isExportDeclaration)) (rel(e.fileName).includes('_layout') ? layouts : screens).add(rel(e.fileName));
        continue;
      }
      if (mode === 'value' && isTypePos(n)) continue;
      const owner = tops(rsf).find((d) => e.textSpan.start >= d.st.getStart(rsf) && e.textSpan.start < d.st.getEnd());
      if (!owner) continue;
      if (rel(e.fileName).startsWith(routes)) (rel(e.fileName).includes('_layout') ? layouts : screens).add(rel(e.fileName));
      push(e.fileName, owner);
    }
  }
}
if (process.env.DBG) console.error([...seen].join("\n"));
console.log(JSON.stringify({ target, mode, screenFiles: [...screens].sort(), layouts: [...layouts].sort(), visited: seen.size }));
