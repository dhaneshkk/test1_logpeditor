#!/usr/bin/env node
// Check exported rules for conflicts with NASA FRET, without opening FRET's window.
//
//   iogp fret --file rules.ace > fret.json
//   node tools/fret-check.js --fret ~/fret/fret-electron fret.json [--out formalized.json] [--timeout 900] [--quick]
//
// 1. every requirement goes through FRET's own parser and formalizer (any it rejects is an error);
// 2. FRET's realizability check runs on them, then names the
//    conflicting requirements (--quick skips the names, which take the longest).
// It works on a temporary database, so your own FRET projects are not touched.
// Needs: FRET with its CLI built (`npm run build-cli`), and JKind or Kind 2 plus Z3 on the PATH.
// Exit code: 0 no conflict, 4 conflict, 5 the solver could not decide, 1 anything else.
const fs = require('fs'), os = require('os'), path = require('path'), { spawnSync } = require('child_process');

const args = process.argv.slice(2), opt = {}, files = [];
while (args.length) { const a = args.shift(); if (a === '--quick') opt.quick = true; else if (a.startsWith('--')) opt[a.slice(2)] = args.shift(); else files.push(a); }
const die = m => { console.error(m); process.exit(1); };
const root = opt.fret || process.env.FRET_ELECTRON;
if (!root || files.length !== 1) die('usage: node tools/fret-check.js --fret <path to fret/fret-electron> fret.json [--out formalized.json] [--timeout seconds]');
const fret = path.resolve(root), cli = path.join(fret, 'app/cli/fretCLI.main.js');
if (!fs.existsSync(cli)) die(`FRET's command line tool is not built: run "npm run build-cli" in ${fret}`);
const input = JSON.parse(fs.readFileSync(files[0], 'utf8'));
const out = opt.out && path.resolve(opt.out);
if (!input.requirements.length) { console.log('no rules to check'); process.exit(0); }
const project = input.requirements[0].project, component = input.variables[0].component_name;

process.chdir(fret); // FRET loads its templates relative to this folder
const need = m => require(require.resolve(m, { paths: [fret, path.join(fret, 'app')] }));
need('@babel/register')({ cwd: fret, ignore: [/node_modules/] });
const { compile } = require(path.join(fret, 'app/parser/FretSemantics.js'));

let bad = 0;
for (const r of input.requirements) {
  const c = compile(r.fulltext);
  if (!c.collectedSemantics) { bad++; console.error(`${r.reqid}: FRET cannot read "${r.fulltext}"\n  ${JSON.stringify(c.parseErrors)}`); continue; }
  r.semantics = c.collectedSemantics;
}
if (bad) die(`${bad} requirement(s) rejected by FRET`);
console.log(`FRET formalized ${input.requirements.length} requirements`);
if (out) { fs.writeFileSync(out, JSON.stringify(input, null, 2)); console.log(`formalized project written to ${out} (import it in FRET)`); }

(async () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'iogp-fret-'));
  let code = 1;
  try {
    const home = path.join(tmp, 'home'), reqDb = path.join(tmp, 'reqs'), varDb = path.join(tmp, 'vars');
    for (const d of [path.join(home, 'Documents'), reqDb, varDb]) fs.mkdirSync(d, { recursive: true });
    const Pouch = need('pouchdb');
    const a = new Pouch(reqDb), b = new Pouch(varDb);
    const wrote = [...await a.bulkDocs([{ _id: 'FRET_PROJECTS', names: [project] }, ...input.requirements]), ...await b.bulkDocs(input.variables)];
    await a.close(); await b.close();
    if (wrote.some(x => x.error)) throw new Error('could not fill the temporary FRET database');
    const report = path.join(tmp, 'report.json');
    const ask = extra => {
      const run = spawnSync(process.execPath, [cli, 'realizability', ...extra, '--timeout', opt.timeout || '900', '--json', report, project, component],
        { cwd: fret, encoding: 'utf8', env: { ...process.env, HOME: home, FRET_LEVEL_DB: reqDb, FRET_MODEL_DB: varDb, NODE_ENV: 'production' } });
      if (/requiredDependenciesMessage|Cannot detect solver/.test(run.stdout + run.stderr)) throw new Error('FRET found no solver: put JKind (jkind, jrealizability) or Kind 2, and z3, on the PATH');
      return run;
    };
    let run = ask(opt.quick ? [] : ['--diagnose']);
    if (!fs.existsSync(report) && !opt.quick) { console.log('FRET could not name the conflicting requirements; asking for the verdict only'); run = ask([]); }
    if (!fs.existsSync(report)) throw new Error(`FRET gave no result:\n${run.stdout}\n${run.stderr}`);
    const sc = JSON.parse(fs.readFileSync(report, 'utf8')).systemComponents[0];
    const done = x => x && x.result && x.result !== 'UNCHECKED';
    const res = [sc.compositional, sc.monolithic].find(done) || sc.monolithic || sc.compositional || {};
    const parts = res.connectedComponents || [res];
    const conflicts = parts.flatMap(p => ((p.diagnosisReport && p.diagnosisReport.Conflicts) || []).map(c => c.Conflict));
    console.log(`result: ${res.result} (${parts.length} independent group${parts.length === 1 ? '' : 's'}, ${res.solver || 'solver'})`);
    for (const c of conflicts) console.log(`conflict: ${[...c].sort().join(', ')}`);
    for (const p of parts) if (p.error && Object.keys(p.error).length) console.log(`error: ${p.error}`);
    code = { REALIZABLE: 0, UNREALIZABLE: 4, INCONSISTENT: 4, UNKNOWN: 5 }[res.result] ?? 1;
  } catch (e) { console.error(e.message); }
  fs.rmSync(tmp, { recursive: true, force: true });
  process.exit(code);
})();
