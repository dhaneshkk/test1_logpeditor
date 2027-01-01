#!/usr/bin/env python3
"""Compare `iogp timing` with NASA FRET's realizability check on the templates and random rule sets.

  python3 tools/fret_agreement.py --fret ~/fret/fret-electron --sets 24

Prints one line per rule set, then the confusion matrix and MCC (FRET's verdict is the reference).
"""
import argparse, json, math, random, re, subprocess, tempfile, time
from concurrent.futures import ThreadPoolExecutor

ap = argparse.ArgumentParser()
ap.add_argument('--fret', required=True); ap.add_argument('--sets', type=int, default=24); ap.add_argument('--seed', type=int, default=7)
ap.add_argument('--iogp', default='./target/release/iogp'); ap.add_argument('--names', action='store_true', help='also compare which rules each side names (slow)'); ap.add_argument('--jobs', type=int, default=2)
A = ap.parse_args()
random.seed(A.seed)
cat = json.load(open('data/vg360_catalog.json'))
tmp = tempfile.mkdtemp(prefix='fret-agree-')
def sh(a): return subprocess.run(a, capture_output=True, text=True)

def check(name, rules, grace):
    json.dump({**cat, 'defaults': {**cat['defaults'], 'grace_seconds': grace}}, open(f'{tmp}/{name}.cat.json', 'w'))
    open(f'{tmp}/{name}.ace', 'w').write('\n'.join(rules))
    base = [A.iogp, '--catalog', f'{tmp}/{name}.cat.json']
    t = sh(base + ['timing', '--file', f'{tmp}/{name}.ace'])
    if t.returncode not in (0, 4): raise SystemExit(t.stderr)
    ours = set()
    for l in t.stdout.splitlines():
        if m := re.match(r'(\S+) cannot always', l): ours.add(frozenset([m[1]]))
        if m := re.match(r'(\S+) \(\w+\) and (\S+) \(', l): ours.add(frozenset([m[1], m[2]]))
    open(f'{tmp}/{name}.json', 'w').write(sh(base + ['fret', '--file', f'{tmp}/{name}.ace']).stdout)
    t0 = time.time()
    f = sh(['node', 'tools/fret-check.js', '--fret', A.fret, f'{tmp}/{name}.json', '--timeout', '200'] + ([] if A.names else ['--quick']))
    theirs = {frozenset(re.match(r'(R\d|T\d|site)', x.strip())[1] for x in l[10:].split(',')) for l in f.stdout.splitlines() if l.startswith('conflict:')}
    return name, ours, theirs, f.returncode, round(time.time() - t0), f.stderr.strip().splitlines()[-1:] if f.returncode not in (0, 4) else ''

CONDS = ['is in a height-zone', 'is in Rig-Floor-East', 'is on a ladder', 'wears a harness', 'wears a helmet']
NEGS = ['does not wear a harness for at least 3 seconds', 'does not wear a helmet for at least 10 seconds', 'is not in a height-zone for at least 5 seconds', 'does not wear a harness for at least 30 seconds']
def rule(i):
    parts = random.sample(CONDS, random.choice([1, 1, 2])) + random.sample(NEGS, random.choice([0, 1, 1]))
    deadline, exc = random.choice(['', ' within 1 second', ' within 2 seconds']), random.choice(['', '', ' unless the worker has a permit'])
    return f"R{i}: If a worker {' and '.join(parts)} then VisionGuard raises a {random.choice(['critical', 'high'])} working-at-height-alert for the worker{deadline}{exc}."

jobs = [('templates', [f"T{t['lsr']}: {t['text']}" for t in cat['templates']], .7)]
for s in range(A.sets): jobs.append((f's{s}', [rule(i) for i in range(1, random.choice([2, 2, 3]) + 1)], random.choice([.7, .7, 1.5])))
tp = tn = fp = fn = undecided = 0; differ = []
show = lambda s: sorted(sorted(x) for x in s)
with ThreadPoolExecutor(A.jobs) as ex:
    for name, o, t, rc, sec, e in ex.map(lambda j: check(*j), jobs):
        print(f"{name}: iogp {show(o) or 'ok'}  FRET {show(t) or {0: 'ok', 4: 'conflict'}.get(rc, e)}  {sec} s", flush=True)
        if rc not in (0, 4): undecided += 1; continue
        a, b = bool(o), rc == 4
        tp += a and b; tn += not a and not b; fp += a and not b; fn += not a and b
        if o != t: differ.append(name)
d = math.sqrt((tp + fp) * (tp + fn) * (tn + fp) * (tn + fn))
print(f'TP {tp}  TN {tn}  FP {fp}  FN {fn}  undecided {undecided}  MCC {(tp * tn - fp * fn) / d if d else None}')
if A.names: print('named conflicts differ in:', ', '.join(differ) or 'none')
