// Interaction phase (v0.8.0 round 3): CLS budget under delayed API,
// pull-to-refresh label/threshold/cancel, keyboard focus management,
// double-submit guards, channel test guard, search ranking, human
// save diff, mobile silence in first screen.
// Run by .github/workflows/webui-verify.yml after visual.mjs.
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
async function newPage(o = {}) {
  const ctx = await browser.newContext({
    viewport: o.mobile ? { width: 390, height: 844 } : { width: 1440, height: 1000 },
    colorScheme: 'light', locale: o.lang === 'en' ? 'en-US' : 'zh-CN',
    timezoneId: 'Asia/Shanghai', isMobile: !!o.mobile, hasTouch: !!o.mobile });
  const page = await ctx.newPage();
  page.on('pageerror', e => check('pageerror', false, String(e).slice(0, 160)));
  await page.addInitScript(l => { localStorage.setItem('frigate-notify-lang', l);
    localStorage.setItem('frigate-notify-theme', 'carbon'); localStorage.setItem('frigate-notify-mode', 'light');
    localStorage.setItem('frigate-notify-presets', 'closed'); }, o.lang || 'zh');
  return { ctx, page };
}
try {
  // CLS budget: 1200ms API delay, skeleton must hold layout.
  for (const mobile of [false, true]) {
    for (const [name, hash] of [['dashboard', '#/dashboard'], ['history', '#/history'],
        ['controls', '#/controls'], ['system', '#/system']]) {
      const { ctx, page } = await newPage({ mobile });
      await page.route('**/api/v1/**', async route => {
        await new Promise(r => setTimeout(r, 1200));
        await route.continue();
      });
      await page.addInitScript(() => { window.__cls = 0;
        new PerformanceObserver(l => { for (const e of l.getEntries()) if (!e.hadRecentInput) window.__cls += e.value; })
          .observe({ type: 'layout-shift', buffered: true }); });
      await page.goto(base + hash, { waitUntil: 'load' });
      await page.waitForTimeout(3600);
      const cls = await page.evaluate(() => window.__cls);
      check(`CLS ${mobile ? 'mobile' : 'desktop'} ${name} < 0.1`, cls < 0.1, cls.toFixed(3));
      await ctx.close();
    }
  }

  // PTR label states + touchcancel (mobile).
  {
    const { ctx, page } = await newPage({ mobile: true });
    await page.goto(base + '#/dashboard', { waitUntil: 'load' });
    await page.waitForTimeout(1600);
    await probe('ptr', async () => {
      const st = await page.evaluate(() => {
        const ind = document.querySelector('.ptr-indicator');
        const fire = (type, y) => { const t = new Touch({ identifier: 1, target: document.body, clientX: 195, clientY: y });
          document.dispatchEvent(new TouchEvent(type, { touches: (type === 'touchend' || type === 'touchcancel') ? [] : [t],
            changedTouches: [t], bubbles: true })); };
        fire('touchstart', 100); fire('touchmove', 160);
        const label60 = ind.textContent;
        fire('touchend', 160);
        fire('touchstart', 100); fire('touchmove', 240);
        const label140 = ind.textContent;
        fire('touchcancel', 240);
        return { label60, label140, hiddenAfterCancel: ind.hidden, transform: ind.style.transform };
      });
      check('PTR short pull says pull-down', st.label60 === '下拉刷新', JSON.stringify(st));
      check('PTR armed pull says release', st.label140 === '松开刷新', JSON.stringify(st));
      check('PTR touchcancel resets', st.hiddenAfterCancel && st.transform === '', JSON.stringify(st));
    });
    await probe('mobile silence first screen', async () => {
      const st = await page.evaluate(() => {
        const b = document.querySelector('.quick-mute');
        const h = id => { const el = document.getElementById(id); return el ? Math.round(el.getBoundingClientRect().height) : -1; };
        const banner = document.querySelector('.update-banner,.banner');
        return { bottom: b ? Math.round(b.getBoundingClientRect().bottom + scrollY) : -1,
          needs: h('dashNeeds'), stats: h('dashStats'), quick: h('dashQuickBody'),
          banner: banner ? Math.round(banner.getBoundingClientRect().height) : 0,
          needsRows: document.querySelectorAll('#dashNeedsBody > *').length };
      });
      check('mobile silence within first screen', st.bottom === -1 || st.bottom <= 844, JSON.stringify(st));
    });
    await ctx.close();
  }

  // Focus management + search ranking + confirm queue + toast pause.
  {
    const { ctx, page } = await newPage();
    await page.goto(base + '#/dashboard', { waitUntil: 'load' });
    await page.waitForTimeout(1600);
    await probe('search ranking', async () => {
      const st = await page.evaluate(() => {
        const input = document.getElementById('globalSearch');
        const run = q => { input.value = q; globalSearchInput(input);
          return [...document.querySelectorAll('#globalSearchResults .sb-search-item')].map(b => b.textContent.trim()); };
        return { cool: run('冷却'), theme: run('主题'), pw: run('密码') };
      });
      check('search 冷却 first 发送规则, no proxy noise',
        (st.cool[0] || '').includes('发送规则') && !st.cool.some(x => x.includes('出站代理')), JSON.stringify(st.cool));
      check('search 主题 first 应用与外观', (st.theme[0] || '').includes('应用与外观'), JSON.stringify(st.theme));
      check('search 密码 first 控制台密码', (st.pw[0] || '').includes('控制台密码'), JSON.stringify(st.pw));
    });
    await probe('search jump focus', async () => {
      await page.fill('#globalSearch', '');
      await page.click('#globalSearch');
      await page.keyboard.type('账本');
      await page.waitForTimeout(400);
      await page.keyboard.press('Enter');
      await page.waitForTimeout(700);
      const ae = await page.evaluate(() => document.activeElement?.id || document.activeElement?.tagName);
      check('search jump focuses page', ae === 'mainContent', ae);
    });
    await probe('confirm queue', async () => {
      const st = await page.evaluate(async () => {
        const order = [];
        const p1 = confirmDialog({ message: 'first' }).then(v => order.push('p1:' + v));
        const p2 = confirmDialog({ message: 'second' }).then(v => order.push('p2:' + v));
        await new Promise(r => setTimeout(r, 250));
        const shown1 = document.getElementById('confirmBody').textContent;
        confirmDialogDone(true);
        await new Promise(r => setTimeout(r, 250));
        const shown2 = document.getElementById('confirmBody').textContent;
        confirmDialogDone(false);
        await Promise.all([p1, p2]);
        return { shown1, shown2, order };
      });
      check('confirm queue serializes', st.shown1 === 'first' && st.shown2 === 'second' &&
        st.order.join() === 'p1:true,p2:false', JSON.stringify(st));
    });
    await probe('toast focus pause', async () => {
      await page.evaluate(() => toast('pause-check', { kind: 'ok', actionLabel: '撤销', duration: 1500, onAction: () => {} }));
      await page.waitForTimeout(300);
      await page.evaluate(() => document.querySelector('#toast .toast-action').focus());
      await page.waitForTimeout(2200);
      const alive = await page.evaluate(() => !!document.querySelector('#toast .toast-item'));
      check('toast pauses while action focused', alive);
    });
    await ctx.close();
  }

  // Channel test guard + human diff + add focus.
  {
    const { ctx, page } = await newPage();
    let testPosts = 0;
    page.on('request', r => { if (r.url().includes('/api/v1/notif_test') && r.method() === 'POST') testPosts++; });
    await page.goto(base + '#/channels', { waitUntil: 'load' });
    await page.waitForTimeout(1600);
    await probe('f2 guard + diff', async () => {
      await page.evaluate(() => addProfile('bark'));
      await page.waitForTimeout(600);
      const focusPath = await page.evaluate(() => document.activeElement?.dataset?.path || '');
      check('add channel focuses new card field', /alerts\.bark\.\d+\./.test(focusPath), focusPath);
      const idx = await page.evaluate(() => {
        const cards = document.querySelectorAll('.profile-card[data-provider="bark"]');
        return cards.length - 1;
      });
      await page.evaluate(i => document.querySelector(
        '.profile-card[data-provider="bark"][data-index="' + i + '"] .prof-test-btn').click(), idx);
      await page.waitForTimeout(900);
      check('unsaved/disabled channel test sends nothing', testPosts === 0, 'posts=' + testPosts);
      await page.evaluate(() => saveConfig());
      await page.waitForTimeout(600);
      const diff = await page.evaluate(() => document.getElementById('saveDiffBox').textContent);
      check('save diff human, no raw JSON', !diff.includes('{"') && diff.includes('Bark'), diff.trim().slice(0, 160));
      await page.evaluate(() => { closeSaveModal(); undoChanges(); });
    });
    await ctx.close();
  }

  // markFeedback triple-click guard (data-dependent: skip if no rows).
  {
    const { ctx, page } = await newPage();
    let fbPosts = 0;
    page.on('request', r => { if (r.url().includes('/api/v1/feedback') && r.method() === 'POST') fbPosts++; });
    await page.goto(base + '#/history', { waitUntil: 'load' });
    await page.waitForTimeout(1800);
    await probe('markFeedback guard', async () => {
      const has = await page.evaluate(() => histEntries.some(h => h.review_id));
      if (!has) { check('markFeedback guard (no ledger rows, skipped)', true); return; }
      const i = await page.evaluate(() => histEntries.findIndex(h => h.review_id));
      await page.evaluate(idx => { markFeedback('page', idx, 'useful');
        markFeedback('page', idx, 'useful'); markFeedback('page', idx, 'useful'); }, i);
      await page.waitForTimeout(1500);
      check('markFeedback triple-click = 1 POST', fbPosts === 1, 'posts=' + fbPosts);
    });
    await ctx.close();
  }
} finally {
  await browser.close();
}
console.log(failures ? `interaction phase: ${failures} FAILURES` : 'interaction phase: all pass');
process.exit(failures ? 1 : 0);
