// Simple-mode vocabulary audit (SPEC §1.4), run in CI.
//
// Scope (R3 fix, was dictionaries-only and therefore false-green):
//   1. simple zh/en dictionaries in src/lib/i18n.ts
//   2. backend plain-language reason text (fnp-core judge.rs
//      reason_text_for string literals) — simple records surface
//   3. hardcoded copy guard: no CJK string literals in App.svelte /
//      api.ts outside the allowlist (copy belongs in the dictionary
//      where this audit can see it), and no banned words in their
//      string literals
//   4. error localisation guard: App.svelte must not render raw
//      backend messages (e.message / outcome detail) on the simple
//      surface; errors go through the code->dictionary map
// Sole exception: the fixed banner sentence family (SPEC §1.4).
import { readFileSync } from 'node:fs';

const bannedZh = ['静默', '合并', '路由', '拓扑', '预演', '改道', '补推', '心跳', '威胁', '账本', 'MQTT'];
const bannedEn = [/\bmute\b/i, /\bquiet hours\b/i, /\brouting\b/i, /\btopology\b/i, /\breplay\b/i,
  /\bfallback\b/i, /\bheartbeat\b/i, /\bthreat\b/i, /\bledger\b/i, /\bMQTT\b/, /\bmerge[ds]?\b/i];
const exceptions = ['高级规则仍在生效', 'Advanced rules are still in effect',
  '高级模式已改动此项，切到高级查看'];
const hits = [];
function scan(label, text) {
  let t = text;
  for (const e of exceptions) t = t.split(e).join('');
  for (const w of bannedZh) if (t.includes(w)) hits.push(`${label}: ${w}`);
  for (const re of bannedEn) if (re.test(t)) hits.push(`${label}: ${re}`);
}

// 1. dictionaries
const i18n = readFileSync(new URL('../src/lib/i18n.ts', import.meta.url), 'utf8');
function section(name) {
  const start = i18n.indexOf(`const ${name}`);
  if (start < 0) throw new Error(`section ${name} not found`);
  const end = i18n.indexOf('\n};', start);
  return i18n.slice(start, end);
}
scan('i18n simpleZh', section('simpleZh'));
scan('i18n simpleEn', section('simpleEn'));

// 2. backend reason text literals
const judge = readFileSync(
  new URL('../../crates/fnp-core/src/judge.rs', import.meta.url), 'utf8');
const fnStart = judge.indexOf('pub fn reason_text_for');
if (fnStart < 0) throw new Error('reason_text_for not found in judge.rs');
const fnEnd = judge.indexOf('\n}\n', judge.indexOf('_ => (', fnStart));
const reasonBody = judge.slice(fnStart, fnEnd);
const literals = [...reasonBody.matchAll(/"([^"\\]*)"/g)].map((m) => m[1]);
// Reason codes themselves are identifiers, not copy; drop snake_case.
const copy = literals.filter((x) => !/^[a-z0-9_]+$/.test(x)).join('\n');
scan('judge reason_text', copy);
if (!copy.includes('安静时段')) {
  hits.push('judge reason_text: expected plain-language strings, extraction may be broken');
}

// 3+4. frontend hardcoded copy + raw error rendering
const cjkAllow = ['中文']; // language name in the language picker
for (const rel of ['../src/App.svelte', '../src/lib/api.ts']) {
  const src = readFileSync(new URL(rel, import.meta.url), 'utf8');
  const strs = [...src.matchAll(/'([^'\\\n]*)'|"([^"\\\n]*)"|`([^`\\]*)`/g)]
    .map((m) => m[1] ?? m[2] ?? m[3] ?? '');
  for (const str of strs) {
    if (/[\u4e00-\u9fff]/.test(str) && !cjkAllow.includes(str.trim())) {
      hits.push(`${rel}: hardcoded CJK copy "${str}" (move it to i18n.ts)`);
    }
  }
  // API paths are identifiers, not user-facing copy (same class as
  // reason codes in guard 2): /api/v1/ledger/summary must not trip
  // the banned-word scan, but any other literal still does.
  scan(rel, strs.filter((x) => !x.startsWith('/api/')).join('\n'));
  // Template text nodes with CJK (outside script) are copy too.
  const template = src.replace(/<script[\s\S]*?<\/script>/, '');
  for (const m of template.matchAll(/>([^<{]+)</g)) {
    const text = m[1].trim();
    if (/[\u4e00-\u9fff]/.test(text) && !cjkAllow.some((a) => text.endsWith(a))) {
      hits.push(`${rel}: hardcoded template copy "${text}" (move it to i18n.ts)`);
    }
  }
}
const app = readFileSync(new URL('../src/App.svelte', import.meta.url), 'utf8');
if (/\.message\b/.test(app.replace(/\/\/[^\n]*/g, ''))) {
  hits.push('App.svelte: renders raw backend .message (localise by code instead)');
}
if (/outcome\?\.detail|outcome\.detail/.test(app)
  && !app.includes("detail.startsWith('channel_switch_off')")) {
  hits.push('App.svelte: renders raw channel outcome detail');
}

if (hits.length) {
  console.error('simple vocabulary audit FAILED:\n' + hits.join('\n'));
  process.exit(1);
}
console.log('simple vocabulary audit ok (dictionaries + judge reason text + hardcoded-copy + raw-error guards, banner exception only)');
