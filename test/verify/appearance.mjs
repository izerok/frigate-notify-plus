// Appearance phase (v0.6.0 WS1): real clicks through all three
// appearance entry points (sidebar segment, topbar toggle, theme
// popover), 7 themes x light/dark surface assertions, yexun sidebar
// contrast pairs >= 4.5, auto following the system scheme, persistence
// across reload, and a mobile viewport pass.
//
// Run by .github/workflows/webui-verify.yml against the verify
// container. Locally: FN_UI_URL=http://127.0.0.1:PORT/ node appearance.mjs
// Requires playwright-core (NODE_PATH or a local install) and a Chrome
// binary (CHROME_PATH, else the usual system locations).
import fs from 'node:fs';
import { createRequire } from 'node:module';

const require = createRequire(import.meta.url);
let chromium;
try { ({ chromium } = require('playwright-core')); }
catch (e) { console.error('FAIL: playwright-core not resolvable:', e.message); process.exit(1); }

const URL_ = process.env.FN_UI_URL || 'http://127.0.0.1:8000/';
const CHROME_CANDIDATES = [process.env.CHROME_PATH, '/usr/bin/google-chrome',
  '/usr/bin/google-chrome-stable', '/usr/bin/chromium', '/usr/bin/chromium-browser']
  .filter(Boolean);
const exe = CHROME_CANDIDATES.find(p => fs.existsSync(p));
if (!exe) { console.error('FAIL: no Chrome binary found in', CHROME_CANDIDATES); process.exit(1); }

const THEMES = ['yexun', 'carbon', 'zhiting', 'wugang', 'classic', 'green', 'argon'];
let failures = 0;
function check(name, ok, detail) {
  console.log((ok ? 'PASS' : 'FAIL') + ' | ' + name + (detail ? ' | ' + detail : ''));
  if (!ok) failures++;
}
function lum([r, g, b]) {
  const f = c => { c /= 255; return c <= 0.03928 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4); };
  return 0.2126 * f(r) + 0.7152 * f(g) + 0.0722 * f(b);
}
function parseRgb(s, over) {
  const m = String(s).match(/rgba?\(([^)]+)\)/);
  if (!m) return null;
  const parts = m[1].split(',').map(x => parseFloat(x));
  const rgb = parts.slice(0, 3);
  const alpha = parts.length > 3 ? parts[3] : 1;
  if (alpha < 1 && over) return rgb.map((c, i) => Math.round(c * alpha + over[i] * (1 - alpha)));
  return rgb;
}
function contrast(a, b) {
  const x = lum(a), y = lum(b);
  return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
}

async function state(page) {
  return page.evaluate(() => {
    const cs = el => el ? getComputedStyle(el) : null;
    const sidebar = document.querySelector('.sidebar');
    const item = document.querySelector('.sb-item:not(.active)');
    const active = document.querySelector('.sb-item.active');
    const brand = document.querySelector('.brand-text b');
    const group = document.querySelector('.sb-group-label');
    return {
      theme: document.documentElement.getAttribute('data-theme'),
      mode: document.documentElement.getAttribute('data-mode'),
      storedTheme: localStorage.getItem('frigate-notify-theme'),
      storedMode: localStorage.getItem('frigate-notify-mode'),
      bodyBg: cs(document.body).backgroundColor,
      sidebarBg: sidebar ? cs(sidebar).backgroundColor : '',
      itemColor: item ? cs(item).color : '',
      activeColor: active ? cs(active).color : '',
      activeBg: active ? cs(active).backgroundColor : '',
      brandColor: brand ? cs(brand).color : '',
      groupColor: group ? cs(group).color : '',
      overflowX: document.documentElement.scrollWidth - document.documentElement.clientWidth,
    };
  });
}

const browser = await chromium.launch({ executablePath: exe, args: ['--no-sandbox'] });
try {
  const ctx = await browser.newContext({ viewport: { width: 1440, height: 1000 }, colorScheme: 'dark' });
  const page = await ctx.newPage();
  const errors = [];
  page.on('pageerror', e => errors.push(String(e).slice(0, 200)));
  await page.goto(URL_ + '#/dashboard', { waitUntil: 'load' });
  await page.waitForTimeout(1500);

  // Entry point 1: sidebar segment.
  await page.click(".sb-mode-seg button[data-mode-set='light']");
  await page.waitForTimeout(250);
  let s = await state(page);
  check('sidebar seg -> light', s.mode === 'light' && s.storedMode === 'light', JSON.stringify(s));
  await page.click(".sb-mode-seg button[data-mode-set='dark']");
  await page.waitForTimeout(250);
  s = await state(page);
  check('sidebar seg -> dark', s.mode === 'dark' && s.storedMode === 'dark');

  // Entry point 2: topbar one-click toggle.
  await page.click('#modeToggleBtn');
  await page.waitForTimeout(250);
  s = await state(page);
  check('topbar toggle -> light', s.mode === 'light' && s.storedMode === 'light');
  await page.click('#modeToggleBtn');
  await page.waitForTimeout(250);
  s = await state(page);
  check('topbar toggle -> dark', s.mode === 'dark' && s.storedMode === 'dark');

  // Entry point 3: theme popover (theme + mode inside it).
  await page.click('.theme-menu > summary');
  await page.waitForTimeout(250);
  await page.click(".mode-switch button[data-mode-set='light']");
  await page.waitForTimeout(250);
  s = await state(page);
  check('popover mode -> light', s.mode === 'light' && s.storedMode === 'light');

  // 7 themes x 2 modes: surfaces must actually flip with the mode.
  for (const theme of THEMES) {
    const popOpen = await page.evaluate(() => document.querySelector('.theme-menu').open);
    if (!popOpen) { await page.click('.theme-menu > summary'); await page.waitForTimeout(200); }
    await page.click(`.theme-switch button[data-theme-set='${theme}']`);
    await page.waitForTimeout(420);
    for (const mode of ['light', 'dark']) {
      await page.click(`.sb-mode-seg button[data-mode-set='${mode}']`);
      await page.waitForTimeout(420);
      s = await state(page);
      const sbLum = lum(parseRgb(s.sidebarBg));
      const bodyLum = lum(parseRgb(s.bodyBg));
      const okMode = s.theme === theme && s.mode === mode;
      const okSurface = mode === 'light' ? (sbLum > 0.3 && bodyLum > 0.3) : (sbLum < 0.08 && bodyLum < 0.08);
      check(`${theme} ${mode} surfaces`, okMode && okSurface,
        `sidebar=${s.sidebarBg} lum=${sbLum.toFixed(3)} body=${s.bodyBg} lum=${bodyLum.toFixed(3)}`);
      if (theme === 'yexun') {
        const sb = parseRgb(s.sidebarBg);
        const pairs = [
          ['item', parseRgb(s.itemColor), sb],
          ['brand', parseRgb(s.brandColor), sb],
          ['group', parseRgb(s.groupColor), sb],
          ['active', parseRgb(s.activeColor), parseRgb(s.activeBg, sb)],
        ];
        for (const [name, fg, bg] of pairs) {
          if (!fg || !bg) { check(`yexun ${mode} contrast ${name}`, false, 'missing element'); continue; }
          const c = contrast(fg, bg);
          check(`yexun ${mode} contrast ${name} >= 4.5`, c >= 4.5, c.toFixed(2));
        }
      }
    }
  }

  // Auto follows the system scheme flip.
  await page.emulateMedia({ colorScheme: 'dark' });
  await page.click(".sb-mode-seg button[data-mode-set='auto']");
  await page.waitForTimeout(250);
  s = await state(page);
  check('auto + system dark', s.mode === 'dark' && s.storedMode === 'auto');
  await page.emulateMedia({ colorScheme: 'light' });
  await page.waitForTimeout(350);
  s = await state(page);
  check('auto flips with system to light', s.mode === 'light', JSON.stringify(s.mode));
  await page.emulateMedia({ colorScheme: 'dark' });
  await page.waitForTimeout(350);
  s = await state(page);
  check('auto flips back to dark', s.mode === 'dark');

  // Persistence across reload.
  await page.click('.theme-menu > summary').catch(() => {});
  await page.waitForTimeout(200);
  const popOpen2 = await page.evaluate(() => document.querySelector('.theme-menu').open);
  if (!popOpen2) { await page.click('.theme-menu > summary'); await page.waitForTimeout(200); }
  await page.click(".theme-switch button[data-theme-set='carbon']");
  await page.click(".sb-mode-seg button[data-mode-set='dark']");
  await page.waitForTimeout(250);
  await page.reload({ waitUntil: 'load' });
  await page.waitForTimeout(1200);
  s = await state(page);
  check('persistence carbon+dark after reload',
    s.theme === 'carbon' && s.mode === 'dark' && s.storedTheme === 'carbon' && s.storedMode === 'dark',
    JSON.stringify(s));
  check('no page errors (desktop)', errors.length === 0, errors.join('; '));
  await ctx.close();

  // Mobile: topbar toggle reachable, no horizontal overflow.
  const mctx = await browser.newContext({ viewport: { width: 390, height: 844 }, colorScheme: 'light', isMobile: true, hasTouch: true });
  const mpage = await mctx.newPage();
  const merrors = [];
  mpage.on('pageerror', e => merrors.push(String(e).slice(0, 200)));
  await mpage.goto(URL_ + '#/dashboard', { waitUntil: 'load' });
  await mpage.waitForTimeout(1200);
  s = await state(mpage);
  check('mobile boots light (auto+system light)', s.mode === 'light', JSON.stringify(s.mode));
  await mpage.click('#modeToggleBtn');
  await mpage.waitForTimeout(250);
  s = await state(mpage);
  check('mobile topbar toggle -> dark', s.mode === 'dark' && s.storedMode === 'dark');
  check('mobile no horizontal overflow', s.overflowX <= 0, 'overflowX=' + s.overflowX);
  check('no page errors (mobile)', merrors.length === 0, merrors.join('; '));
  await mctx.close();
} finally {
  await browser.close();
}
if (failures) { console.error(`appearance phase: ${failures} failure(s)`); process.exit(1); }
console.log('appearance phase ok: 3 entry points, 7x2 surfaces, yexun contrast, auto flip, persistence, mobile');
