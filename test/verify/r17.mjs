// R17 phase: silence-layer explanation + MQTT outage backfill.
// The verify stack keeps backfill off, so this checks the honest
// off state on the backfill card, the four-layer mute table, the
// search aliases (漏报/回补/没更新/backfill) landing right, and the
// mqtt_backfill snapshot present in /status and /delivery_queue.
// Real clicks, zh/en. Nothing is saved.
// Run by .github/workflows/webui-verify.yml after r16.mjs.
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
let failures = 0;
function check(name, ok, detail) {
  console.log((ok ? 'PASS' : 'FAIL') + ' | ' + name + (detail ? ' | ' + detail : ''));
  if (!ok) failures++;
}
async function probe(name, fn) { try { await fn(); } catch (e) { check(name, false, 'EXC ' + String(e).slice(0, 240)); } }
const browser = await chromium.launch({ executablePath: exe, args: ['--no-sandbox'] });
const base = URL_.replace(/\/?$/, '/');
try {
  for (const lang of ['zh', 'en']) {
    const ctx = await browser.newContext({ viewport: { width: 1440, height: 1000 },
      colorScheme: 'light', locale: lang === 'zh' ? 'zh-CN' : 'en-US' });
    const page = await ctx.newPage();
    const errors = [];
    page.on('pageerror', e => errors.push(String(e).slice(0, 200)));
    await page.addInitScript(l => { localStorage.setItem('frigate-notify-lang', l);
      localStorage.setItem('frigate-notify-theme', 'carbon'); localStorage.setItem('frigate-notify-mode', 'light'); }, lang);
    await page.goto(base + '#/policy/general/backfill', { waitUntil: 'load' });
    await page.waitForTimeout(2800);
    await probe(`backfill card off state ${lang}`, async () => {
      const st = await page.evaluate(() => ({
        card: !!document.getElementById('backfillCard'),
        status: (document.getElementById('bfStatus') || {}).textContent || '',
        toggle: !!document.querySelector('[data-path="alerts.general.mqtt_backfill.enabled"]'),
      }));
      check(`backfill card + toggle + off sentence ${lang}`,
        st.card && st.toggle && st.status.length > 0, JSON.stringify(st));
    });
    await probe(`mute layers table ${lang}`, async () => {
      await page.goto(base + '#/controls/mute', { waitUntil: 'load' });
      await page.waitForTimeout(1800);
      const st = await page.evaluate(() => {
        const fold = document.getElementById('muteLayersFold');
        if (fold) fold.open = true;
        const rows = fold ? fold.querySelectorAll('tbody tr').length : 0;
        const text = fold ? fold.innerText : '';
        return { rows, text: text.slice(0, 1600) };
      });
      check(`four silence layers ${lang}`, st.rows === 4, JSON.stringify(st));
      check(`quiet-hours honesty ${lang}`,
        lang === 'zh' ? /拦新事件和汇总类通知/.test(st.text) : /summary-class notifications/.test(st.text), st.text.slice(0, 200));
    });
    await probe(`search aliases ${lang}`, async () => {
      const cases = lang === 'zh'
        ? [['回补', /回补/], ['漏报', /回补/], ['没更新', /静默/], ['静默了还响', /静默/]]
        : [['backfill', /backfill/i], ['update not sent', /mute/i]];
      for (const [q, want] of cases) {
        await page.click('#globalSearch');
        await page.keyboard.press('Control+a');
        await page.keyboard.type(q, { delay: 40 });
        await page.waitForTimeout(750);
        const first = await page.evaluate(() => {
          const els = [...document.querySelectorAll('[class*="search"] [role="option"],[class*="search"] li')]
            .map(e => e.innerText.trim().split('\n')[0]).filter(Boolean);
          return els[0] || '';
        });
        check(`search ${q} first hit ${lang}`, want.test(first), first);
        await page.keyboard.press('Escape');
        await page.waitForTimeout(250);
      }
    });
    await probe(`backfill API snapshot ${lang}`, async () => {
      const res = await page.evaluate(async () => {
        const status = await (await fetch('/api/v1/status')).json();
        const queue = await (await fetch('/api/v1/delivery_queue')).json();
        return {
          inStatus: !!(status.status || status).mqtt_backfill,
          inQueue: !!queue.mqtt_backfill,
          enabled: ((status.status || status).mqtt_backfill || {}).enabled,
        };
      });
      check(`mqtt_backfill in status+queue, off by default ${lang}`,
        res.inStatus && res.inQueue && res.enabled === false, JSON.stringify(res));
    });
    check(`no page errors ${lang}`, errors.length === 0, errors.join('; '));
    await ctx.close();
  }
} finally {
  await browser.close();
}
console.log(failures ? `R17 FAIL ${failures}` : 'R17 PASS');
process.exit(failures ? 1 : 0);
