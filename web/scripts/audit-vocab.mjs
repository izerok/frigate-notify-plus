// Simple-mode vocabulary audit (SPEC §1.4), run in CI.
// Scans the simple zh/en dictionaries in src/lib/i18n.ts for advanced
// concept words. Sole exception: the fixed banner sentence.
import { readFileSync } from 'node:fs';
const src = readFileSync(new URL('../src/lib/i18n.ts', import.meta.url), 'utf8');
function section(name) {
  const start = src.indexOf(`const ${name}`);
  if (start < 0) throw new Error(`section ${name} not found`);
  const end = src.indexOf('\n};', start);
  return src.slice(start, end);
}
const bannedZh = ['静默', '合并', '路由', '拓扑', '预演', '改道', '补推', '心跳', '威胁', '账本', 'MQTT'];
const bannedEn = [/\bmute\b/i, /\bquiet hours\b/i, /\brouting\b/i, /\btopology\b/i, /\breplay\b/i,
  /\bfallback\b/i, /\bheartbeat\b/i, /\bthreat\b/i, /\bledger\b/i, /\bMQTT\b/, /\bmerge[ds]?\b/i];
const exceptions = ['高级规则仍在生效', 'Advanced rules are still in effect'];
let text = section('simpleZh') + '\n' + section('simpleEn');
for (const e of exceptions) text = text.split(e).join('');
const hits = [];
for (const w of bannedZh) if (text.includes(w)) hits.push(w);
for (const re of bannedEn) if (re.test(text)) hits.push(String(re));
if (hits.length) {
  console.error('simple vocabulary audit FAILED, advanced words found:', hits.join(', '));
  process.exit(1);
}
console.log('simple vocabulary audit ok (zero advanced words, banner exception only)');
