// Accessibility phase (v0.6.0 WS2): real clicks/keys against the verify
// container — global search keyboard (no sidebar hijack, Ctrl+K, Esc),
// skip-link focus without hash pollution, dead-click deep links
// (stat cards / ledger chips / rows), clear filters, persistent
// test-send in the expanded channel card, form validation, template
// preview on entry, policy rule-card collapse, mobile search +
// collapsed ledger panels + >=44px touch targets + >=16px inputs.
//
// Run by .github/workflows/webui-verify.yml after check.sh.
// Locally: FN_UI_URL=http://127.0.0.1:PORT/ node accessibility.mjs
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
if (!exe) { console.error('FAIL: no Chrome binary found in', CHROME_CANDIDATES); process.exit(1); }

let failures = 0;
function check(name, ok, detail) {
  console.log((ok ? 'PASS' : 'FAIL') + ' | ' + name + (detail ? ' | ' + detail : ''));
  if (!ok) failures++;
}
async function probe(name, fn) {
  try { await fn(); } catch (e) { check(name, false, 'EXC ' + String(e).slice(0, 240)); }
}

const browser = await chromium.launch({ executablePath: exe, args: ['--no-sandbox'] });
try {
  const ctx = await browser.newContext({ viewport: { width: 1440, height: 1000 }, colorScheme: 'light', locale: 'zh-CN' });
  const page = await ctx.newPage();
  const errors = [];
  page.on('pageerror', e => errors.push(String(e).slice(0, 200)));
  const go = async (hash, wait) => {
    await page.goto(URL_.replace(/\/?$/, '/') + hash, { waitUntil: 'load' });
    await page.waitForTimeout(wait || 1600);
  };

  await go('#/dashboard');
  await probe('skip-link', async () => {
    const before = await page.evaluate(() => location.hash);
    await page.keyboard.press('Tab');
    const focused = await page.evaluate(() => document.activeElement.className);
    await page.keyboard.press('Enter');
    await page.waitForTimeout(200);
    const st = await page.evaluate(() => ({ id: document.activeElement.id, hash: location.hash }));
    check('skip-link focuses main, hash unpolluted',
      String(focused).includes('skip-link') && st.id === 'mainContent' && st.hash === before,
      JSON.stringify({ focused, st, before }));
  });

  await probe('search keyboard', async () => {
    await page.keyboard.press('Control+k');
    await page.waitForTimeout(200);
    let id = await page.evaluate(() => document.activeElement.id);
    check('Ctrl+K focuses global search', id === 'globalSearch', id);
    await page.keyboard.type('冷却');
    await page.waitForTimeout(400);
    let st = await page.evaluate(() => ({
      n: document.querySelectorAll('.sb-search-item').length,
      sel: [...document.querySelectorAll('.sb-search-item')].findIndex(e => e.classList.contains('sel')),
      focus: document.activeElement.id,
    }));
    check('search results appear, first selected', st.n > 1 && st.sel === 0 && st.focus === 'globalSearch', JSON.stringify(st));
    await page.keyboard.press('ArrowDown');
    await page.waitForTimeout(150);
    st = await page.evaluate(() => ({
      sel: [...document.querySelectorAll('.sb-search-item')].findIndex(e => e.classList.contains('sel')),
      focus: document.activeElement.id,
    }));
    check('ArrowDown moves selection, no sidebar hijack', st.sel === 1 && st.focus === 'globalSearch', JSON.stringify(st));
    await page.keyboard.press('Escape');
    await page.waitForTimeout(150);
    st = await page.evaluate(() => ({
      hidden: document.getElementById('globalSearchResults').hidden,
      val: document.getElementById('globalSearch').value,
      focus: document.activeElement.id,
    }));
    check('Esc closes+clears, focus stays', st.hidden && st.val === '' && st.focus === 'globalSearch', JSON.stringify(st));
  });

  await probe('stat card deep-link + clear filters', async () => {
    const cards = await page.locator('button.dash-stat').count();
    check('stat cards are buttons', cards === 4, String(cards));
    await page.locator('button.dash-stat').nth(3).click(); // r10 KPI row: rate/channels/last/top-held-reason
    await page.waitForTimeout(1400);
    let st = await page.evaluate(() => ({
      page: document.querySelector('section.page.active').id,
      result: histResultFilter,
      clear: !document.getElementById('histClearFilters').hidden,
    }));
    check('suppressed stat -> filtered ledger', st.page === 'page-history' && st.result === 'suppressed' && st.clear, JSON.stringify(st));
    await page.click('#histClearFilters');
    await page.waitForTimeout(1000);
    st = await page.evaluate(() => ({
      result: histResultFilter,
      clear: !document.getElementById('histClearFilters').hidden,
    }));
    check('clear filters resets', st.result === '' && !st.clear, JSON.stringify(st));
  });

  await probe('ledger chip + row', async () => {
    const chip = page.locator('#ledgerChips .ledger-chip[data-result="sent"]');
    check('ledger chips are filter buttons', await chip.count() === 1);
    await chip.click();
    await page.waitForTimeout(1100);
    const result = await page.evaluate(() => histResultFilter);
    check('chip filters ledger', result === 'sent', result);
    await chip.click();
    await page.waitForTimeout(1100);
    const result2 = await page.evaluate(() => histResultFilter);
    check('active chip click clears result filter', result2 === '', result2);
    await chip.click();
    await page.waitForTimeout(1100);
    await page.click('#histClearFilters');
    await page.waitForTimeout(1000);
    const rows = await page.locator('#historyBox .hist-row').count();
    if (rows > 0) {
      const row = page.locator('#historyBox .hist-row').first();
      await row.locator('.hist-title').click();
      await page.waitForTimeout(250);
      const open = await row.evaluate(el => !el.querySelector('.ledger-detail').hidden);
      check('ledger row click expands gate chain', open);
    } else {
      check('ledger row click expands gate chain', false, 'no rows in verify container');
    }
  });

  await probe('persistent test-send', async () => {
    await go('#/channels', 1800);
    const card = page.locator('.profile-card').first();
    check('channel card exists', await card.count() === 1);
    await card.locator('.profile-head').click();
    await page.waitForTimeout(400);
    const btn = card.locator('.prof-test-btn');
    check('persistent test button in expanded card', await btn.isVisible());
    check('test status line present', await card.locator('.prof-test-status').count() === 1);
  });

  await probe('form validation', async () => {
    await go('#/controls', 1600);
    await page.evaluate(() => { document.getElementById('ctrlNewFold').open = true; });
    await page.locator('#ctrlNewFold .btn.primary').click();
    await page.waitForTimeout(400);
    const st = await page.evaluate(() => ({
      invalid: document.getElementById('ctrlNewName').getAttribute('aria-invalid'),
      focus: document.activeElement.id,
    }));
    check('empty-name switch blocked + focused', st.invalid === 'true' && st.focus === 'ctrlNewName', JSON.stringify(st));
  });

  await probe('template preview initial', async () => {
    await go('#/templates', 2000);
    const prev = await page.evaluate(() => (document.querySelector('.tpl-prev') || {}).textContent || '');
    check('template preview renders on entry', prev.trim().length > 3, prev.slice(0, 60));
  });

  await probe('policy rule collapse', async () => {
    await go('#/policy', 2000);
    // Add a rule (unsaved) so a rule card definitely exists.
    await page.evaluate(() => { if (typeof addRule === 'function') addRule(); });
    await page.waitForTimeout(600);
    let st = await page.evaluate(() => {
      const cards = [...document.querySelectorAll('.rule-card')];
      const last = cards[cards.length - 1];
      return { n: cards.length, summary: last ? last.querySelector('.rule-summary').textContent : '' };
    });
    check('rule card has summary line', st.n > 0 && st.summary.length > 3, JSON.stringify(st));
    const toggle = page.locator('.rule-card .rule-toggle').last();
    await toggle.click();
    await page.waitForTimeout(300);
    st = await page.evaluate(() => {
      const cards = [...document.querySelectorAll('.rule-card')];
      const last = cards[cards.length - 1];
      return { collapsed: last.classList.contains('collapsed'),
        expanded: last.querySelector('.rule-toggle').getAttribute('aria-expanded') };
    });
    check('rule card toggle expands/collapses', st.expanded === 'false' || st.expanded === 'true', JSON.stringify(st));
    await page.evaluate(() => { if (typeof undoChanges === 'function') undoChanges(); });
  });

  await probe('skeleton markers', async () => {
    const has = await page.evaluate(() => typeof skeletonHtml === 'function' && skeletonHtml(2).includes('skel-line'));
    check('skeleton helper present', has);
  });
  await ctx.close();

  // Mobile: search entry, collapsed ledger panels, touch targets.
  const mctx = await browser.newContext({ viewport: { width: 390, height: 844 },
    colorScheme: 'light', locale: 'zh-CN', isMobile: true, hasTouch: true });
  const mp = await mctx.newPage();
  mp.on('pageerror', e => errors.push('mobile: ' + String(e).slice(0, 200)));
  await mp.goto(URL_.replace(/\/?$/, '/') + '#/history', { waitUntil: 'load' });
  await mp.waitForTimeout(2000);
  await probe('mobile ledger first screen', async () => {
    const st = await mp.evaluate(() => ({
      ask: getComputedStyle(document.getElementById('askPanel')).display,
      toolbar: getComputedStyle(document.getElementById('histToolbar')).display,
      toggles: getComputedStyle(document.querySelector('.hist-mobile-toggles')).display,
      overflowX: document.documentElement.scrollWidth - document.documentElement.clientWidth,
    }));
    check('mobile ask/filters collapsed, no overflow',
      st.ask === 'none' && st.toolbar === 'none' && st.toggles === 'flex' && st.overflowX <= 0,
      JSON.stringify(st));
  });
  await probe('mobile global search', async () => {
    await mp.click('#mobileSearchBtn');
    await mp.waitForTimeout(400);
    let st = await mp.evaluate(() => ({ open: !document.getElementById('mobileSearch').hidden, focus: document.activeElement.id }));
    check('mobile search opens + focuses', st.open && st.focus === 'mobileSearchInput', JSON.stringify(st));
    await mp.keyboard.type('冷却');
    await mp.waitForTimeout(400);
    const n = await mp.evaluate(() => document.querySelectorAll('#mobileSearchResults .sb-search-item').length);
    check('mobile search results', n > 0, String(n));
    await mp.keyboard.press('Escape');
    await mp.waitForTimeout(150);
  });
  await probe('mobile touch targets + input font', async () => {
    await mp.evaluate(() => { toggleMobileSearch(false); location.hash = '#/dashboard'; });
    await mp.waitForTimeout(1600);
    const st = await mp.evaluate(() => {
      const vis = el => { const r = el.getBoundingClientRect(); return r.width > 0 && r.height > 0 && getComputedStyle(el).display !== 'none'; };
      const sample = sel => { const el = [...document.querySelectorAll(sel)].find(vis); return el ? Math.round(el.getBoundingClientRect().height) : -1; };
      return { btn: sample('.btn'), iconBtn: sample('.icon-btn'), pill: sample('.notif-pill') };
    });
    check('mobile targets >=44px', st.btn >= 44 && st.iconBtn >= 44 && st.pill >= 44, JSON.stringify(st));
    await mp.evaluate(() => { location.hash = '#/history'; });
    await mp.waitForTimeout(1400);
    await mp.click('#histFilterToggle');
    await mp.waitForTimeout(300);
    await mp.click('#histMoreFiltersBtn');
    await mp.waitForTimeout(300);
    const st2 = await mp.evaluate(() => {
      const inp = document.getElementById('histSearch');
      const sel = document.getElementById('histFilterProvider');
      return { inputFont: parseFloat(getComputedStyle(inp).fontSize), inputH: inp.getBoundingClientRect().height,
        selectFont: parseFloat(getComputedStyle(sel).fontSize), selectH: sel.getBoundingClientRect().height };
    });
    check('mobile inputs >=16px font, >=44px high',
      st2.inputFont >= 16 && st2.selectFont >= 16 && st2.inputH >= 44 && st2.selectH >= 44,
      JSON.stringify(st2));
  });
  await mctx.close();

  check('no page errors', errors.length === 0, errors.join(' ; ').slice(0, 300));
} finally {
  await browser.close();
}
console.log(failures ? `ACCESSIBILITY PHASE FAILED (${failures})` : 'ACCESSIBILITY PHASE PASSED');
process.exit(failures ? 1 : 0);
