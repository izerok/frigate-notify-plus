// R13 phase: honest quiet state (mute reflects immediately on the
// three questions / topbar pill / sidebar), sentinel now-vs-today
// wording, ledger menu flip-up on mobile, tap-target census, save
// button dirty grading, threat interrupt preview, what-if replay and
// mute reason visibility. Real clicks, zh/en, desktop + mobile.
// Run by .github/workflows/webui-verify.yml after r12.mjs.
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
    await page.waitForTimeout(2400);
    const mutedRe = lang === 'zh' ? /全部静默到/ : /All muted until/;
    const onRe = lang === 'zh' ? /正常提醒中/ : /Alerting normally/;
    await probe(`mute immediate ${lang}`, async () => {
      const sentinel = await page.evaluate(() =>
        document.querySelector('.sentinel-bar')?.textContent || '');
      check(`sentinel now wording ${lang}`,
        (lang === 'zh' ? /现在正常/ : /OK now/).test(sentinel), sentinel.slice(0, 160));
      await page.click('[data-fkey="quick-mute"]');
      await page.waitForTimeout(1000);
      const st = await page.evaluate(() => ({
        q: [...document.querySelectorAll('.dash-threeq .q-val')].map(e => e.textContent.trim()),
        pill: document.querySelector('.notif-pill .notif-text')?.textContent.trim() || '',
      }));
      check(`mute reflects immediately ${lang}`, mutedRe.test(st.q[1] || '') && mutedRe.test(st.pill),
        st.q.join(' / ') + ' | ' + st.pill);
      await page.click('[data-fkey="quick-mute"]');
      await page.waitForTimeout(1000);
      const back = await page.evaluate(() =>
        [...document.querySelectorAll('.dash-threeq .q-val')].map(e => e.textContent.trim()));
      check(`unmute reflects immediately ${lang}`, onRe.test(back[1] || ''), back.join(' / '));
    });
    await page.goto(base + '#/channels', { waitUntil: 'load' });
    await page.waitForTimeout(2200);
    await probe(`save grading ${lang}`, async () => {
      const clean = await page.evaluate(() => {
        const b = document.getElementById('saveBtn');
        return b ? { text: b.textContent.trim(), disabled: b.disabled } : null;
      });
      check(`save clean labelled ${lang}`,
        !!clean && clean.disabled && (lang === 'zh' ? /已保存/ : /Saved/).test(clean.text),
        JSON.stringify(clean));
      await page.evaluate(() => {
        const cb = document.querySelector('#page-config input[data-path$=".enabled"][type=checkbox]');
        if (cb) cb.click();
      });
      await page.waitForTimeout(800);
      const dirty = await page.evaluate(() => {
        const b = document.getElementById('saveBtn');
        return b ? { text: b.textContent.trim(), disabled: b.disabled, cls: b.className } : null;
      });
      check(`save dirty labelled ${lang}`,
        !!dirty && !dirty.disabled && /has-changes/.test(dirty.cls)
          && (lang === 'zh' ? /处修改/ : /change/).test(dirty.text),
        JSON.stringify(dirty));
      await page.evaluate(() => {
        const cb = document.querySelector('#page-config input[data-path$=".enabled"][type=checkbox]');
        if (cb) cb.click();
      });
      await page.waitForTimeout(800);
    });
    await page.goto(base + '#/policy/threat', { waitUntil: 'load' });
    await page.waitForTimeout(2200);
    await probe(`threat preview ${lang}`, async () => {
      const tp = await page.evaluate(() =>
        document.getElementById('threatPreview')?.innerText || '');
      check(`threat preview ${lang}`, tp.length > 40, tp.slice(0, 140).replace(/\n/g, ' '));
    });
    await page.goto(base + '#/policy/general', { waitUntil: 'load' });
    await page.waitForTimeout(2200);
    await probe(`what-if ${lang}`, async () => {
      await page.click('#whatIfBtn');
      await page.waitForTimeout(1200);
      const wi = await page.evaluate(() =>
        document.getElementById('whatIfResult')?.textContent.trim() || '');
      check(`what-if replay ${lang}`, wi.length > 10 && !/…$|\.\.\.$/.test(wi), wi.slice(0, 160));
    });
    check(`no page errors ${lang}`, errors.length === 0, errors.join('; '));
    await ctx.close();
  }

  // Mute reason: API round-trip + list visibility + cleanup.
  {
    const ctx = await browser.newContext({ viewport: { width: 1440, height: 1000 },
      colorScheme: 'light', locale: 'zh-CN' });
    const page = await ctx.newPage();
    await page.addInitScript(() => { localStorage.setItem('frigate-notify-lang', 'zh');
      localStorage.setItem('frigate-notify-theme', 'carbon'); localStorage.setItem('frigate-notify-mode', 'light'); });
    await page.goto(base + '#/controls', { waitUntil: 'load' });
    await page.waitForTimeout(2200);
    await probe('mute reason', async () => {
      const api = await page.evaluate(async () => {
        const post = await fetch('/api/v1/mute', { method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ camera: 'garage', minutes: 30, reason: 'guests' }) });
        const bad = await fetch('/api/v1/mute', { method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ camera: 'garage', minutes: 30, reason: 'bogus' }) });
        return { post: post.status, bad: bad.status };
      });
      check('mute reason accepted, bogus rejected', api.post < 300 && api.bad === 422, JSON.stringify(api));
      await page.reload({ waitUntil: 'load' });
      await page.waitForTimeout(2200);
      const list = await page.evaluate(() =>
        document.getElementById('ctrlMuteList')?.innerText || '');
      check('mute reason visible with auto-resume',
        /家里有客人/.test(list) && /到期自动恢复/.test(list), list.slice(0, 160).replace(/\n/g, ' '));
      await page.evaluate(async () => {
        await fetch('/api/v1/mute?camera=garage', { method: 'DELETE' });
      });
    });
    await ctx.close();
  }

  // Mobile 390: ledger menu flip-up + tap-target census.
  {
    const ctx = await browser.newContext({ viewport: { width: 390, height: 844 },
      colorScheme: 'dark', locale: 'zh-CN', isMobile: true, hasTouch: true });
    const page = await ctx.newPage();
    await page.addInitScript(() => { localStorage.setItem('frigate-notify-lang', 'zh');
      localStorage.setItem('frigate-notify-theme', 'carbon'); localStorage.setItem('frigate-notify-mode', 'dark'); });
    await page.goto(base + '#/history', { waitUntil: 'load' });
    await page.waitForTimeout(2400);
    await probe('mobile ledger menu flip', async () => {
      const st = await page.evaluate(async () => {
        const menus = [...document.querySelectorAll('details.hist-menu')];
        if (!menus.length) return { n: 0 };
        const last = menus[menus.length - 1];
        last.scrollIntoView({ block: 'end' });
        await new Promise(r => setTimeout(r, 350));
        last.querySelector('summary').click();
        await new Promise(r => setTimeout(r, 350));
        const r = last.querySelector('.prof-menu-items').getBoundingClientRect();
        return { n: menus.length, bot: Math.round(r.bottom), top: Math.round(r.top),
          ih: innerHeight, up: last.classList.contains('menu-up'), h: Math.round(r.height) };
      });
      check('ledger menu inside viewport (390)',
        st.n > 0 && st.h > 0 && st.bot <= st.ih && st.top >= 0, JSON.stringify(st));
    });
    for (const [hash, name] of [['#/policy/rules', 'policy'], ['#/channels', 'channels'], ['#/controls', 'controls']]) {
      await page.goto(base + hash, { waitUntil: 'load' });
      await page.waitForTimeout(2000);
      await probe('tap census ' + name, async () => {
        const st = await page.evaluate(() => {
          const els = [...document.querySelectorAll('button,a,input,select,[role=button],summary')]
            .filter(e => e.offsetParent && e.getBoundingClientRect().height > 0);
          const tiny = els.filter(e => e.getBoundingClientRect().height < 32);
          return { tap: els.length, lt32: tiny.length,
            tiny: tiny.slice(0, 5).map(e => (e.id || e.className || e.tagName) + ':' + Math.round(e.getBoundingClientRect().height)),
            overflow: document.documentElement.scrollWidth > 391 };
        });
        check('tap targets >=32 ' + name, st.lt32 === 0 && !st.overflow, JSON.stringify(st));
      });
    }
    await ctx.close();
  }
} finally {
  await browser.close();
}
console.log(failures ? `FAILURES ${failures}` : 'ALL PASS');
process.exit(failures ? 1 : 0);
