// R14 W1 phase: silence-end recap toggle (default off, one checkbox
// on the policy page) and standby reroute picker (one select on each
// channel card; disabled profiles listed as standby-only). Real
// clicks, zh/en desktop + mobile 390. Nothing is saved: the form
// state lives only in this browser context.
// Run by .github/workflows/webui-verify.yml after r13.mjs.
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
    await page.goto(base + '#/policy/general', { waitUntil: 'load' });
    await page.waitForTimeout(2400);
    await probe(`recap toggle ${lang}`, async () => {
      const st = await page.evaluate(() => {
        const cb = document.querySelector('[data-path="alerts.general.silence_recap.enabled"]');
        if (!cb) return null;
        cb.scrollIntoView({ block: 'center' });
        return { checked: cb.checked, label: cb.closest('.field')?.textContent.trim().slice(0, 120) || '' };
      });
      check(`recap default off + labelled ${lang}`,
        !!st && st.checked === false &&
          (lang === 'zh' ? /静默结束补报/.test(st.label) : /recap when silence ends/.test(st.label)),
        JSON.stringify(st));
      await page.click('[data-path="alerts.general.silence_recap.enabled"]');
      await page.waitForTimeout(700);
      const dirty = await page.evaluate(() => {
        const b = document.getElementById('saveBtn');
        return b ? { disabled: b.disabled, text: b.textContent.trim() } : null;
      });
      check(`recap toggle dirties save ${lang}`, !!dirty && !dirty.disabled, JSON.stringify(dirty));
      await page.click('[data-path="alerts.general.silence_recap.enabled"]');
      await page.waitForTimeout(700);
    });
    await page.goto(base + '#/channels', { waitUntil: 'load' });
    await page.waitForTimeout(2400);
    await probe(`fallback picker ${lang}`, async () => {
      // Expand the webhook card: with one channel total, the picker
      // explains there is no standby yet instead of offering itself.
      await page.evaluate(() => {
        const head = document.querySelector('.profile-card[data-profkey="webhook#0"] .profile-head');
        if (head) head.click();
      });
      await page.waitForTimeout(700);
      const before = await page.evaluate(() => {
        const card = document.querySelector('.profile-card[data-profkey="webhook#0"]');
        return card ? card.innerText : '';
      });
      check(`fallback no-standby hint ${lang}`,
        lang === 'zh' ? /还没有其他渠道可作备用/.test(before) : /No other channel to stand by/.test(before),
        before.slice(0, 160).replace(/\n/g, ' '));
      // Add a Bark profile (form only, never saved), then the
      // webhook card must offer it as standby.
      await page.evaluate(() => {
        const chip = document.querySelector('[data-add-provider="bark"]');
        if (chip) chip.click();
      });
      await page.waitForTimeout(900);
      await page.evaluate(() => {
        const head = document.querySelector('.profile-card[data-profkey="webhook#0"] .profile-head');
        if (head && !document.querySelector('.profile-card[data-profkey="webhook#0"].expanded')) head.click();
      });
      await page.waitForTimeout(700);
      const sel = await page.evaluate(() => {
        const s = document.querySelector('[data-fallback-select="webhook#0"]');
        if (!s) return null;
        s.scrollIntoView({ block: 'center' });
        return { value: s.value, options: [...s.options].map(o => o.value + ':' + o.textContent.trim()) };
      });
      check(`fallback select offers bark standby ${lang}`,
        !!sel && sel.value === '' && sel.options.some(o => o.startsWith('bark#0:')),
        JSON.stringify(sel));
      await page.selectOption('[data-fallback-select="webhook#0"]', 'bark#0');
      await page.waitForTimeout(700);
      const after = await page.evaluate(() => {
        const s = document.querySelector('[data-fallback-select="webhook#0"]');
        const b = document.getElementById('saveBtn');
        return { value: s ? s.value : null, saveDisabled: b ? b.disabled : null };
      });
      check(`fallback pick dirties save ${lang}`,
        after.value === 'bark#0' && after.saveDisabled === false, JSON.stringify(after));
    });
    check(`no page errors ${lang}`, errors.length === 0, errors.join('; '));
    await ctx.close();
  }

  // Mobile 390 dark: recap field + fallback select reachable, no overflow.
  {
    const ctx = await browser.newContext({ viewport: { width: 390, height: 844 },
      colorScheme: 'dark', locale: 'zh-CN', isMobile: true, hasTouch: true });
    const page = await ctx.newPage();
    await page.addInitScript(() => { localStorage.setItem('frigate-notify-lang', 'zh');
      localStorage.setItem('frigate-notify-theme', 'carbon'); localStorage.setItem('frigate-notify-mode', 'dark'); });
    await page.goto(base + '#/policy/general', { waitUntil: 'load' });
    await page.waitForTimeout(2400);
    await probe('mobile recap field', async () => {
      const st = await page.evaluate(() => {
        const cb = document.querySelector('[data-path="alerts.general.silence_recap.enabled"]');
        if (!cb) return null;
        cb.scrollIntoView({ block: 'center' });
        const r = cb.closest('.field').getBoundingClientRect();
        return { w: Math.round(r.width), overflow: document.documentElement.scrollWidth > 391 };
      });
      check('mobile recap field fits 390', !!st && !st.overflow && st.w <= 390, JSON.stringify(st));
    });
    await page.goto(base + '#/channels', { waitUntil: 'load' });
    await page.waitForTimeout(2400);
    await probe('mobile fallback hint', async () => {
      const st = await page.evaluate(() => {
        const head = document.querySelector('.profile-card[data-profkey="webhook#0"] .profile-head');
        if (head) head.click();
        return { overflow: document.documentElement.scrollWidth > 391 };
      });
      await page.waitForTimeout(700);
      const txt = await page.evaluate(() =>
        document.querySelector('.profile-card[data-profkey="webhook#0"]')?.innerText || '');
      check('mobile fallback hint visible, no overflow',
        /还没有其他渠道可作备用|改道到/.test(txt) && !st.overflow, txt.slice(0, 120).replace(/\n/g, ' '));
    });
    await ctx.close();
  }
} finally {
  await browser.close();
}
console.log(failures ? `FAILURES ${failures}` : 'ALL PASS');
process.exit(failures ? 1 : 0);
