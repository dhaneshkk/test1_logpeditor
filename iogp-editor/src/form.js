// Five-field rule form (For each / Scope / Condition / Component / Timing / Response).
// The server turns fields into a sentence (/form) and a sentence into fields (/form/parse), so the
// wording lives in one place. The sentence box stays the thing that is checked and saved.
(function () {
  const body = document.getElementById('rf-body');
  if (!body) return;
  const W = JSON.parse(document.getElementById('rf-words').textContent), msg = document.getElementById('rf-msg');
  const blank = () => ({ for_each: { object: 'worker', zone: null, camera: null, seconds: null }, scope: [], conditions: [], component: W.agent, within: null, severity: '', alert: '' });
  let f = blank(), written = null, seq = 0;
  if (!W.objects.includes(f.for_each.object)) f.for_each.object = W.objects[0];

  const el = (tag, props, ...kids) => { const e = Object.assign(document.createElement(tag), props || {}); e.append(...kids); return e; };
  // a select bound to one field; items are strings, {v,t} or [group, items]
  function pick(label, value, items, set, none) {
    const s = el('select', { ariaLabel: label });
    const opt = i => { const v = i.v === undefined ? i : i.v; return el('option', { value: v, textContent: i.t || v, selected: v === value }); };
    if (none !== undefined) s.append(el('option', { value: '', textContent: none, selected: !value }));
    for (const i of items) if (Array.isArray(i)) { if (i[1].length) s.append(el('optgroup', { label: i[0] }, ...i[1].map(opt))); } else s.append(opt(i));
    s.onchange = () => { set(s.value || null); changed(); };
    return s;
  }
  function secs(label, value, set, empty) {
    const i = el('input', { type: 'number', min: 1, step: 1, value: value ?? '', placeholder: empty || '–', ariaLabel: label });
    i.onchange = () => { set(i.value === '' ? null : Number(i.value)); changed(); };
    return i;
  }
  const btn = (text, cls, fn, label) => el('button', { type: 'button', className: cls, textContent: text, onclick: () => { fn(); changed(); }, ariaLabel: label || text });
  const row = (name, ...lines) => el('div', { className: 'f' }, el('b', { textContent: name }), el('div', {}, ...lines));
  const line = (...k) => el('div', { className: 'line' }, ...k);

  function condition(c, i) {
    const spatial = W.positions.includes(c.relation), signal = W.signal_relations.some(r => r.v === c.relation);
    const key = (c.negated ? '!' : '') + c.relation;
    const rel = c.about === 'zone' ? [] : [['Seen on camera', W.relations.flatMap(r => [{ v: r.v, t: r.third }, { v: '!' + r.v, t: 'does not ' + r.v }])],
      ['Position', W.positions.flatMap(p => [{ v: p, t: 'is ' + p }, { v: '!' + p, t: 'is not ' + p }])]];
    rel.push(['From site records', W.signal_relations.flatMap(r => [{ v: r.v, t: r.third }, { v: '!' + r.v, t: 'does not ' + r.v }])]);
    return line(
      pick('About', c.about, [{ v: 'object', t: 'the ' + f.for_each.object }, { v: 'zone', t: 'the zone' }], v => { c.about = v; if (v === 'zone' && !signal) { c.relation = W.signal_relations[0].v; c.negated = true; c.object = W.records[0]; } }),
      pick('Relation', key, rel, v => {
        c.negated = v[0] === '!'; const was = signal; c.relation = v.replace(/^!/, '');
        const now = W.signal_relations.some(r => r.v === c.relation);
        if (was !== now) c.object = now ? W.records[0] : W.objects.find(o => o !== f.for_each.object);
        if (c.negated && !now && !c.seconds) c.seconds = 3; // an absence on camera must be timed
      }),
      pick('What', c.object, signal ? W.records : W.objects, v => { c.object = v; }),
      'for at least', secs('Seconds', c.seconds, v => { c.seconds = v; }), 'seconds',
      btn('Remove', 'x', () => f.conditions.splice(i, 1), 'Remove condition ' + (i + 1)));
  }

  function render() {
    const e = f.for_each, named = W.named.includes(e.zone);
    const who = [{ v: 'zone', t: 'the zone' }, { v: 'object', t: 'the ' + e.object }];
    body.replaceChildren(
      row('For each', line(pick('Object', e.object, W.objects, v => { e.object = v; }), 'in', pick('Zone', e.zone, [['Zone type', W.zones], ['Named zone', W.named]], v => { e.zone = v; if (!v) { e.camera = null; e.seconds = null; } if (W.named.includes(v)) e.camera = null; }, 'any place'),
        ...(e.zone && !named && W.cameras.length ? ['on', pick('Camera', e.camera, W.cameras, v => { e.camera = v; }, 'any camera')] : []),
        ...(e.zone ? ['for at least', secs('Seconds in the zone', e.seconds, v => { e.seconds = v; }), 'seconds'] : []))),
      row('Scope', ...f.scope.map((s, i) => line(pick('Applies', s.except ? 'x' : 'w', [{ v: 'w', t: 'only while' }, { v: 'x', t: 'except while' }], v => { s.except = v === 'x'; }),
        pick('Whose record', s.about, who, v => { s.about = v; }), 'has a', pick('Record', s.record, W.records, v => { s.record = v; }), btn('Remove', 'x', () => f.scope.splice(i, 1), 'Remove scope ' + (i + 1)))),
        line(...(f.scope.length ? [] : [el('span', { className: 'muted small', textContent: 'Always applies.' })]), btn('Add a record', 'add', () => f.scope.push({ except: true, about: e.zone ? 'zone' : 'object', record: W.records[0] })))),
      row('Condition', ...f.conditions.map(condition), line(btn('Add a condition', 'add', () => f.conditions.push({ about: 'object', relation: W.relations[0].v, object: W.objects.includes('harness') ? 'harness' : W.objects.find(o => o !== e.object), negated: true, seconds: 3 })))),
      row('Component', line(el('span', { textContent: W.agent, style: 'padding-top:6px' }))),
      row('Timing', line('respond within', secs('Response time in seconds', f.within, v => { f.within = v; }, 'any'), 'seconds')),
      row('Response', line('raise a', pick('Severity', f.severity, W.severities, v => { f.severity = v || ''; }, 'severity…'), pick('Alert', f.alert, W.alerts, v => { f.alert = v || ''; }, 'alert…'))));
  }

  const say = (t, bad) => { msg.className = t ? 'msg small ' + (bad ? 'err' : 'muted') : ''; msg.textContent = t; };
  const post = (url, o) => fetch(url, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(o) }).then(r => { if (!r.ok) throw new Error(r.status); return r.json(); });

  async function changed() {
    const keep = document.activeElement && document.activeElement.ariaLabel;
    render();
    if (keep) { const n = [...body.querySelectorAll('select,input')].find(x => x.ariaLabel === keep); if (n) n.focus(); }
    const my = ++seq;
    try {
      const r = await post('/form', f);
      if (my !== seq) return;
      if (r.sentence) { say(''); written = r.sentence; window.iogpSetRule(r.sentence); }
      else say('Still needed: ' + r.errors.map(e => e.message).join('; ') + '.');
    } catch (e) { say('The editor is not reachable. Your fields are kept.', true); }
  }

  // a sentence was typed, pasted or taken from a template: show it in the form when it fits
  document.addEventListener('rule-text', async ev => {
    if (ev.detail === written) return;
    const my = ++seq;
    try {
      const r = await post('/form/parse', { text: ev.detail });
      if (my !== seq) return;
      if (r.form) { f = r.form; written = ev.detail; render(); say(''); }
      else say('This rule stays in the sentence box: ' + r.reason + '.');
    } catch (e) { /* the sentence box works without the form */ }
  });
  render();
})();
