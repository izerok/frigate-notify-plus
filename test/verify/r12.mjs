// R12 phase: visit-merge levels, why-not aggregation, sentinel bar and
// first-screen three questions. Real clicks, zh/en, desktop + mobile.
// Run by .github/workflows/webui-verify.yml after i18n.mjs.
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
    await page.goto(base + '#/dashboard', { waitUntil: 'load' });
    await page.waitForTimeout(2200);
    await probe(`three questions ${lang}`, async () => {
      const st = await page.evaluate(() => ({
        cells: document.querySelectorAll('.dash-threeq .q-cell').length,
        vals: [...document.querySelectorAll('.dash-threeq .q-val')].map(e => e.textContent.trim()),
        dots: [...document.querySelectorAll('.sentinel-dot')].map(e => e.className),
        overflow: document.documentElement.scrollWidth > document.documentElement.clientWidth + 1,
      }));
      check(`threeq 3 cells ${lang}`, st.cells === 3 && st.vals.every(v => v.length > 0), st.vals.join(' / '));
      check(`sentinel dots ${lang}`, st.dots.length >= 3, st.dots.join(','));
      check(`no h-overflow ${lang}`, !st.overflow);
    });
    await page.goto(base + '#/history', { waitUntil: 'load' });
    await page.waitForTimeout(2200);
    await probe(`why-not ${lang}`, async () => {
      const st = await page.evaluate(() => {
        const bar = document.getElementById('whyNotBar');
        return { hidden: !bar || bar.hidden, text: bar ? bar.textContent.trim().slice(0, 160) : '' };
      });
      check(`why-not bar ${lang}`, !st.hidden && st.text.length > 4, st.text);
    });
    await page.goto(base + '#/config/general', { waitUntil: 'load' });
    await page.waitForTimeout(2200);
    await probe(`visit merge ${lang}`, async () => {
      const st = await page.evaluate(() => ({
        chips: [...document.querySelectorAll('[data-visit-merge]')].map(b => b.dataset.visitMerge),
      }));
      check(`visit chips ${lang}`, st.chips.join(',') === 'quiet,balanced,sensitive,off', st.chips.join(','));
      await page.click('[data-visit-merge="quiet"]');
      const v = await page.evaluate(() =>
        document.querySelector('[data-path="alerts.general.visit_merge"]').value);
      check(`visit click writes key ${lang}`, v === 'quiet', v);
    });
    check(`no page errors ${lang}`, errors.length === 0, errors.join('; '));
    await ctx.close();
  }
  // Mobile 390: three questions stay three-across without overflow.
  const ctx = await browser.newContext({ viewport: { width: 390, height: 844 },
    colorScheme: 'dark', locale: 'zh-CN', isMobile: true, hasTouch: true });
  const page = await ctx.newPage();
  await page.addInitScript(() => { localStorage.setItem('frigate-notify-lang', 'zh');
    localStorage.setItem('frigate-notify-theme', 'carbon'); localStorage.setItem('frigate-notify-mode', 'dark'); });
  await page.goto(base + '#/dashboard', { waitUntil: 'load' });
  await page.waitForTimeout(2200);
  await probe('mobile threeq', async () => {
    const st = await page.evaluate(() => ({
      cells: document.querySelectorAll('.dash-threeq .q-cell').length,
      overflow: document.documentElement.scrollWidth > document.documentElement.clientWidth + 1,
    }));
    check('mobile390 threeq dark', st.cells === 3 && !st.overflow, JSON.stringify(st));
  });
  await ctx.close();
} finally {
  await browser.close();
}
console.log(failures ? `FAILURES ${failures}` : 'ALL PASS');
process.exit(failures ? 1 : 0);
