// R16 phase: manual resend exits. The verify stack has no queued
// entries (delivery_retry stays off), so this checks the honest
// empty state, the search aliases landing on the delivery card,
// the retry/cancel API refusing unknown ids (404) and retry while
// off (409), and consecutive_failures present in channel status.
// Real clicks, zh/en. Nothing is saved.
// Run by .github/workflows/webui-verify.yml after r15.mjs.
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
    await page.goto(base + '#/policy/general/delivery', { waitUntil: 'load' });
    await page.waitForTimeout(2800);
    await probe(`manual exits empty state ${lang}`, async () => {
      const st = await page.evaluate(() => ({
        rows: document.querySelectorAll('#drEntries [data-dr-retry]').length,
        status: (document.getElementById('drStatus') || {}).textContent || '',
      }));
      check(`no phantom rows when queue empty ${lang}`, st.rows === 0 && st.status.length > 0,
        JSON.stringify(st));
    });
    await probe(`search aliases ${lang}`, async () => {
      for (const q of (lang === 'zh' ? ['立即重试', '取消补推', '连续失败']
                                     : ['retry now', 'cancel resend', 'consecutive failures'])) {
        await page.click('#globalSearch');
        await page.keyboard.press('Control+a');
        await page.keyboard.type(q, { delay: 40 });
        await page.waitForTimeout(750);
        const first = await page.evaluate(() => {
          const els = [...document.querySelectorAll('[class*="search"] [role="option"],[class*="search"] li')]
            .map(e => e.innerText.trim().split('\n')[0]).filter(Boolean);
          return els[0] || '';
        });
        check(`search ${q} first hit delivery ${lang}`,
          lang === 'zh' ? /补推/.test(first) : /Resend failed/.test(first), first);
        await page.keyboard.press('Escape');
        await page.waitForTimeout(250);
      }
    });
    await probe(`queue action API ${lang}`, async () => {
      const res = await page.evaluate(async () => {
        const post = async (path, id) => {
          const r = await fetch(path, { method: 'POST',
            headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ id }) });
          return r.status;
        };
        const status = await (await fetch('/api/v1/status')).json();
        const notifs = (status.status || status).notifications || {};
        const first = Object.values(notifs).filter(Array.isArray).flat()
          .find(x => x && typeof x === 'object') || {};
        return {
          retryUnknown: await post('/api/v1/delivery_queue/retry', 'no-such-entry'),
          cancelUnknown: await post('/api/v1/delivery_queue/cancel', 'no-such-entry'),
          retryNoId: await post('/api/v1/delivery_queue/retry', ''),
          hasStreak: 'consecutive_failures' in first,
        };
      });
      check(`retry unknown id refused ${lang}`, res.retryUnknown === 404 || res.retryUnknown === 409,
        JSON.stringify(res));
      check(`cancel unknown id 404 ${lang}`, res.cancelUnknown === 404, JSON.stringify(res));
      check(`retry without id 400 ${lang}`, res.retryNoId === 400, JSON.stringify(res));
      check(`channel status carries consecutive_failures ${lang}`, res.hasStreak, JSON.stringify(res));
    });
    check(`no page errors ${lang}`, errors.length === 0, errors.join('; '));
    await ctx.close();
  }
} finally {
  await browser.close();
}
console.log(failures ? `r16: ${failures} failure(s)` : 'r16: all checks passed');
process.exit(failures ? 1 : 0);
