// i18n language-separation phase (round 6 W2): rendered-text scan +
// in-place language-switch residue scan, zh and en, per route.
//
// The dictionary can be perfectly in parity while the page still mixes
// languages (setLang not re-rendering a region, backend text shown
// raw). This phase renders every route in each language, scans the
// visible text + title/aria-label/placeholder, then switches language
// in place (no navigation) and scans again: residue must be zero.
//
// Whitelist: proper nouns (Frigate/GenAI/MQTT/HomeKit/channel names…),
// the 中文 language button (its own name), and user data — GenAI
// titles/bodies, template preview content, mono paths/URLs, and the
// verify seed's own scene name. Backend default names （全局通知 /
// 控制台 / 全部相机…) are NOT whitelisted: they must render localized.
import fs from 'node:fs';
import { createRequire } from 'node:module';
const require = createRequire(import.meta.url);
let chromium;
try { ({ chromium } = require('playwright-core')); }
catch (e) { console.error('FAIL: playwright-core not resolvable:', e.message); process.exit(1); }
const URL_ = process.env.FN_UI_URL || 'http://127.0.0.1:8000/';
const CHROME_CANDIDATES = [process.env.CHROME_PATH, '/usr/bin/google-chrome',
  '/usr/bin/google-chrome-stable', '/usr/bin/chromium', '/usr/bin/chromium-browser',
  '/home/hatch/.cache/spart-bin/chromium'].filter(Boolean);
const exe = CHROME_CANDIDATES.find(p => fs.existsSync(p));
if (!exe) { console.error('FAIL: no Chrome binary found'); process.exit(1); }

const ROUTES = [
  ['dashboard', '#/dashboard'], ['history', '#/history'],
  ['feedback', '#/feedback'], ['controls', '#/controls'],
  ['confighome', '#/config'], ['channels', '#/channels'],
  ['policy', '#/policy/rules'], ['frigate', '#/frigate'],
  ['app', '#/app'], ['templates', '#/templates'],
  ['system', '#/system'], ['setup', '#/setup'],
];

const EXTRACT = `(() => {
  const active = document.querySelector('section.page.active');
  const roots = [active, document.querySelector('header'),
    document.getElementById('sbNav'), document.getElementById('bottomBar'),
    document.querySelector('.sidebar')].filter(Boolean);
  const seen = new Set(), items = [];
  const vis = el => { let e = el; while (e && e !== document.body) {
      const st = getComputedStyle(e);
      if (st.display === 'none' || st.visibility === 'hidden') return false;
      e = e.parentElement; }
    const r = el.getBoundingClientRect(); return r.width > 0 && r.height > 0; };
  const userData = el => el.closest('.hist-title,.hist-body,.recent-title,.recent-body,.tpl-prev,pre,code,.mono,textarea,[data-user-data]');
  for (const root of roots) {
    const w = document.createTreeWalker(root, NodeFilter.SHOW_TEXT); let n;
    while (n = w.nextNode()) {
      const txt = n.textContent.replace(/\\s+/g, ' ').trim(); if (!txt) continue;
      const el = n.parentElement;
      if (!el || ['SCRIPT','STYLE','TEXTAREA'].includes(el.tagName) || el.closest('svg')) continue;
      if (!vis(el) || userData(el)) continue;
      if (seen.has(txt)) continue; seen.add(txt);
      items.push({ kind: 'text', text: txt.slice(0, 220) });
    }
    root.querySelectorAll('[title],[aria-label],[placeholder]').forEach(el => {
      if (!vis(el) || userData(el)) return;
      for (const a of ['title','aria-label','placeholder']) {
        const v = el.getAttribute(a);
        if (v && v.trim() && !seen.has(a + v)) { seen.add(a + v);
          items.push({ kind: a, text: v.trim().slice(0, 220) }); }
      }
    });
  }
  return { title: document.title, items };
})()`;

const CJK = /[\u3400-\u9fff]/;
const PROPER = /\b(Frigate|GenAI|MQTT|HomeKit|Webhook|Telegram|Bark|ntfy|Discord|Gotify|Matrix|Mattermost|Pushover|Signal|SMTP|Apprise|Carbon|Argon|Ctrl|API|URL|ID|QR|PIN|YAML|JSON|HTTP|HTTPS|TLS|VPN|LAN|Wi-?Fi|Bot|Token|Chat|front_door|garage|backyard|person|car|Verify|Demo|Renamed|Instant|Scheduled|Hide|Alert|night|away|home|daily|weekly|today|reviews|events|config\.yml|history\.jsonl|switches\.json|EN)\b/g;
const USER_STRINGS = ['夜间信号', '有人在门口'];
function flagsFor(items, lang) {
  return items.filter(i => {
    let txt = i.text;
    for (const u of USER_STRINGS) txt = txt.split(u).join(' ');
    if (lang === 'en') return CJK.test(txt) && txt.trim() !== '中文';
    const stripped = txt.replace(/https?:\/\/\S+/g, ' ').replace(PROPER, ' ');
    return /(?:[A-Za-z][A-Za-z']+\s+){2,}[A-Za-z]/.test(stripped) && !CJK.test(txt);
  });
}

let failures = 0;
const browser = await chromium.launch({ executablePath: exe,
  args: ['--no-sandbox', '--disable-gpu', '--disable-dev-shm-usage',
         '--renderer-process-limit=1', '--js-flags=--max-old-space-size=256'] });
const base = URL_.replace(/\/?$/, '/');
try {
  for (const from of ['zh', 'en']) {
    const to = from === 'zh' ? 'en' : 'zh';
    const ctx = await browser.newContext({ viewport: { width: 1440, height: 1000 },
      colorScheme: 'light', locale: from === 'zh' ? 'zh-CN' : 'en-US' });
    const page = await ctx.newPage();
    const errors = [];
    page.on('pageerror', e => errors.push(String(e).slice(0, 200)));
    await page.addInitScript(l => { localStorage.setItem('frigate-notify-lang', l);
      localStorage.setItem('frigate-notify-theme', 'carbon');
      localStorage.setItem('frigate-notify-mode', 'light'); }, from);
    await page.goto(base, { waitUntil: 'load' });
    await page.waitForTimeout(1500);
    for (const [name, hash] of ROUTES) {
      await page.evaluate(([h, l]) => {
        try { guardBypass = true; } catch (_) {}
        if (typeof LANG !== 'undefined' && LANG !== l) setLang(l);
        location.hash = h;
      }, [hash, from]);
      await page.waitForTimeout(900);
      let data = await page.evaluate(EXTRACT);
      let flags = flagsFor(data.items, from);
      console.log(`${from} ${name}: ${data.items.length} strings, flags ${flags.length}, title=${data.title}`);
      for (const f of flags.slice(0, 10)) console.log('   ', f.kind, '|', f.text.slice(0, 160));
      if (flags.length) failures++;
      // In-place switch: no navigation, residue must be zero.
      await page.evaluate(l => setLang(l), to);
      await page.waitForTimeout(1100);
      data = await page.evaluate(EXTRACT);
      flags = flagsFor(data.items, to);
      console.log(`${from}->${to} ${name}: residue ${flags.length}, title=${data.title}`);
      for (const f of flags.slice(0, 10)) console.log('   ', f.kind, '|', f.text.slice(0, 160));
      if (flags.length) failures++;
      await page.evaluate(l => setLang(l), from);
      await page.waitForTimeout(500);
    }
    if (errors.length) { console.log('FAIL page errors', from, errors.slice(0, 3)); failures++; }
    await ctx.close();
  }
} finally {
  await browser.close();
}
if (failures) { console.error(`FAIL: i18n phase ${failures} route(s) with language residue`); process.exit(1); }
console.log('i18n phase ok: zh/en rendered + switch residue zero on all routes');
