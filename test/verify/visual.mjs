// Visual gate phase (2026-12-14): regressions for the four visual
// failures found by screenshot item-checking v0.6.0 — mobile scene
// row text squeeze, mobile backup table crop, stray empty input in
// plain confirm dialog, plus no-horizontal-overflow on key pages.
// Run by .github/workflows/webui-verify.yml after rhythm.mjs.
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
  // Mobile 390: scene rows + backup table must not squeeze/crop.
  for (const lang of ['zh', 'en']) {
    const ctx = await browser.newContext({ viewport: { width: 390, height: 844 },
      colorScheme: 'light', locale: lang === 'zh' ? 'zh-CN' : 'en-US', isMobile: true, hasTouch: true });
    const page = await ctx.newPage();
    const errors = [];
    page.on('pageerror', e => errors.push(String(e).slice(0, 200)));
    await page.addInitScript(l => { localStorage.setItem('frigate-notify-lang', l);
      localStorage.setItem('frigate-notify-theme', 'carbon'); localStorage.setItem('frigate-notify-mode', 'light'); }, lang);
    await page.goto(base + '#/controls', { waitUntil: 'load' });
    await page.waitForTimeout(1600);
    await probe(`mobile scene row ${lang}`, async () => {
      const st = await page.evaluate(() => {
        const rows = [...document.querySelectorAll('.scene-row')];
        if (!rows.length) return { rows: 0 };
        return { rows: rows.length, ratios: rows.map(r => {
          const m = r.querySelector('.ctrl-main');
          return m ? Math.round(100 * m.getBoundingClientRect().width / r.getBoundingClientRect().width) : 0;
        }) };
      });
      check(`mobile scene text full width ${lang}`, st.rows === 0 || st.ratios.every(r => r >= 80), JSON.stringify(st));
    });
    await page.goto(base + '#/system', { waitUntil: 'load' });
    await page.waitForTimeout(1600);
    await probe(`mobile backup table ${lang}`, async () => {
      const st = await page.evaluate(() => {
        const list = document.getElementById('sysBackupList');
        const btns = list ? [...list.querySelectorAll('td:last-child .btn')] : [];
        const trig = list ? list.querySelector('tbody td:nth-child(2)') : null;
        return { btns: btns.length,
          maxRight: btns.length ? Math.max(...btns.map(b => Math.round(b.getBoundingClientRect().right))) : 0,
          vw: document.documentElement.clientWidth,
          trigW: trig ? Math.round(trig.getBoundingClientRect().width) : 0 };
      });
      check(`mobile backup actions in viewport ${lang}`, st.btns === 0 || st.maxRight <= st.vw + 1, JSON.stringify(st));
      check(`mobile backup trigger not vertical ${lang}`, st.btns === 0 || st.trigW >= 40, JSON.stringify(st));
    });
    check(`mobile zero page errors ${lang}`, errors.length === 0, errors.slice(0, 2).join(' | '));
    await ctx.close();
  }
  // Desktop: plain confirm dialog must not show the prompt input.
  {
    const ctx = await browser.newContext({ viewport: { width: 1440, height: 1000 },
      colorScheme: 'light', locale: 'zh-CN' });
    const page = await ctx.newPage();
    await page.addInitScript(() => { localStorage.setItem('frigate-notify-lang', 'zh');
      localStorage.setItem('frigate-notify-theme', 'carbon'); localStorage.setItem('frigate-notify-mode', 'light'); });
    await page.goto(base + '#/dashboard', { waitUntil: 'load' });
    await page.waitForTimeout(1400);
    await probe('confirm dialog input hidden', async () => {
      await page.evaluate(() => { window.__confirmP = confirmDialog({ message: 'visual gate probe' }); });
      await page.waitForTimeout(500);
      const st = await page.evaluate(() => {
        const w = document.getElementById('confirmInputWrap');
        return { display: w ? getComputedStyle(w).display : 'missing',
          visible: !!(w && w.offsetParent) };
      });
      check('plain confirm shows no empty input', st.display === 'none' && !st.visible, JSON.stringify(st));
      await page.evaluate(() => confirmDialogDone(false));
    });
    await ctx.close();
  }

  // v0.7.0 W1: design-token convergence (static, source-level)
  await probe('token convergence', async () => {
    const src = fs.readFileSync('webui/index.html', 'utf8');
    const css = src.slice(src.indexOf('<style>'), src.indexOf('</style>'));
    const fsizes = new Set([...css.matchAll(/font-size:\s*([^;}]+)/g)].map(m => m[1].trim()));
    const radii = new Set([...css.matchAll(/border-radius:\s*([^;}]+)/g)].map(m => m[1].trim()));
    const weights = new Set([...css.matchAll(/font-weight:\s*(\d+)/g)].map(m => m[1]));
    check('type scale <=9 values', fsizes.size <= 9, [...fsizes].join(','));
    check('radius <=8 values', radii.size <= 8, [...radii].join(','));
    check('weights 400/500/600 only', [...weights].every(w => ['400','500','600'].includes(w)), [...weights].join(','));
    check('no sub-12px font-size', !/font-size:\s*(9|10|11)(\.\d+)?px/.test(css), '');
  });

  // v0.7.0 W2: help folded, ask folded, ledger first screen
  {
    const ctx = await browser.newContext({ viewport: { width: 1440, height: 1000 }, colorScheme: 'light', locale: 'zh-CN' });
    const page = await ctx.newPage();
    await page.addInitScript(() => { localStorage.setItem('frigate-notify-lang', 'zh');
      localStorage.setItem('frigate-notify-theme', 'carbon'); localStorage.setItem('frigate-notify-mode', 'light'); });
    await page.goto(base + '#/policy/rules', { waitUntil: 'load' });
    await page.waitForTimeout(1600);
    await probe('policy density', async () => {
      const st = await page.evaluate(() => ({
        h: document.documentElement.scrollHeight,
        helpVisible: [...document.querySelectorAll('#page-config .field-help[hidden]')].filter(e => e.offsetParent).map(e => e.textContent.slice(0, 30) + ' @' + (e.closest('.cfg-section')?.id || e.parentElement.className)),
        helpBtns: document.querySelectorAll('.help-btn').length,
        toc: [...document.querySelectorAll('#cfgToc .toc-chip')].filter(c => !c.hidden).length,
      }));
      check('policy rules <=2.2 screens desktop', st.h <= 2200, JSON.stringify(st));
      check('field help folded by default', st.helpBtns > 0 && st.helpVisible.length === 0, JSON.stringify(st));
      check('policy anchor TOC present', st.toc >= 3, JSON.stringify(st));
      const dirty = await page.evaluate(() => { const d = document.getElementById('dirtyBar');
        return d ? getComputedStyle(d).display : 'missing'; });
      check('no phantom dirty on load', dirty === 'none', 'dirtyBar=' + dirty);
    });
    await page.goto(base + '#/history', { waitUntil: 'load' });
    await page.waitForTimeout(1600);
    await probe('ledger first screen', async () => {
      const st = await page.evaluate(() => {
        const rows = [...document.querySelectorAll('.hist-row')];
        const ask = document.getElementById('askPanel');
        const dens = [...document.querySelectorAll('.density-switch button')].map(b => getComputedStyle(b).backgroundColor);
        return { rows: rows.length, firstTop: rows.length ? Math.round(rows[0].getBoundingClientRect().top) : -1,
          inView: rows.filter(r => r.getBoundingClientRect().top < 1000).length,
          askDisplay: ask ? getComputedStyle(ask).display : 'missing', dens };
      });
      check('ask panel folded by default', st.askDisplay === 'none', JSON.stringify(st));
      check('ledger page size 20', st.rows <= 20, JSON.stringify(st));
      check('ledger first row in first screen', st.firstTop >= 0 && st.firstTop < 620, JSON.stringify(st));
      check('density single selection', st.dens.length < 2 || st.dens[0] !== st.dens[1], JSON.stringify(st.dens));
    });
    await ctx.close();
  }

  // v0.7.0 W3: search aliases/dedupe, channel test surfaced, scene state
  {
    const ctx = await browser.newContext({ viewport: { width: 1440, height: 1000 }, colorScheme: 'light', locale: 'zh-CN' });
    const page = await ctx.newPage();
    await page.addInitScript(() => { localStorage.setItem('frigate-notify-lang', 'zh');
      localStorage.setItem('frigate-notify-theme', 'carbon'); localStorage.setItem('frigate-notify-mode', 'light'); });
    await page.goto(base + '#/dashboard', { waitUntil: 'load' });
    await page.waitForTimeout(1600);
    await probe('search aliases', async () => {
      const st = await page.evaluate(() => {
        const input = document.getElementById('globalSearch');
        const run = q => { input.value = q; globalSearchInput(input);
          return [...document.querySelectorAll('#globalSearchResults .sb-search-item')].map(b => b.textContent.trim()); };
        return { cam: run('摄像头'), fa: run('误报'), pw: run('密码'), cool: run('冷却') };
      });
      check('search 摄像头 hits', st.cam.length > 0, JSON.stringify(st.cam));
      check('search 误报 hits', st.fa.length > 0, JSON.stringify(st.fa));
      check('search 密码 deduped', new Set(st.pw).size === st.pw.length, JSON.stringify(st.pw));
      check('search 冷却 first 发送规则, no proxy noise', (st.cool[0] || '').includes('发送规则') && !st.cool.some(x => x.includes('出站代理')), JSON.stringify(st.cool));
    });
    await page.goto(base + '#/channels', { waitUntil: 'load' });
    await page.waitForTimeout(1600);
    await probe('channel card', async () => {
      const st = await page.evaluate(() => ({
        heads: document.querySelectorAll('.profile-card .profile-head').length,
        testBtns: document.querySelectorAll('.prof-test-head').length,
      }));
      check('channel test-send surfaced in head', st.heads === 0 || st.testBtns >= st.heads, JSON.stringify(st));
      if (st.heads > 0) {
        const box = await page.locator('.profile-card .profile-head b').first().boundingBox();
        if (box) await page.mouse.click(box.x + 4, box.y + box.height / 2);
        await page.waitForTimeout(500);
        const exp = await page.evaluate(() => document.querySelectorAll('.profile-card.expanded .prof-body').length);
        check('channel card head click expands', exp > 0, 'expanded=' + exp);
      }
    });
    await page.goto(base + '#/controls', { waitUntil: 'load' });
    await page.waitForTimeout(1600);
    await probe('controls hierarchy', async () => {
      const st = await page.evaluate(() => ({
        switches: document.querySelectorAll('.ctrl-row .qswitch').length,
        menus: document.querySelectorAll('.ctrl-row .row-menu').length,
        activePrimary: [...document.querySelectorAll('.scene-activate')].filter(b => b.disabled && b.classList.contains('primary')).length,
      }));
      check('switches unified qswitch', st.switches > 0, JSON.stringify(st));
      check('row secondary actions in menu', st.menus > 0, JSON.stringify(st));
      check('active scene not primary', st.activePrimary === 0, JSON.stringify(st));
    });

    // R5 regression: switch geometry. The switch button once also carried
    // the legacy .ctrl-toggle text-pill class (76px track, knob centre at
    // 41% when ON / 47% mobile) so on/off was unreadable, row actions sat
    // at the label block's vertical centre, and the overflow summary's
    // native title tooltip floated detached. Pin the geometry.
    await probe('switch geometry desktop', async () => {
      const st = await page.evaluate(() => [...document.querySelectorAll('#ctrlSwitchList .ctrl-row')].map(row => {
        const sw = row.querySelector('.qswitch'), name = row.querySelector('.ctrl-name');
        const menu = row.querySelector('.row-menu > summary');
        if (!sw) return null;
        const r = sw.getBoundingClientRect(), nr = name.getBoundingClientRect();
        const knob = getComputedStyle(sw, '::after');
        const kl = parseFloat(knob.left), kw = parseFloat(knob.width);
        return { on: sw.classList.contains('on'), w: r.width, h: r.height,
          knobPct: 100 * (kl + kw / 2) / r.width, emptyRight: r.width - kl - kw,
          alignDelta: (r.y + r.height / 2) - (nr.y + nr.height / 2),
          menuTitle: menu ? menu.getAttribute('title') : 'missing',
          menuAria: menu ? !!menu.getAttribute('aria-label') : false };
      }).filter(Boolean));
      check('switch geometry rows present', st.length > 0, JSON.stringify(st));
      check('switch track desktop <=48x28', st.every(x => x.w <= 48 && x.h <= 28), JSON.stringify(st));
      check('switch knob state readable desktop', st.every(x => x.on ? (x.knobPct >= 65 && x.emptyRight <= 6) : x.knobPct <= 35), JSON.stringify(st));
      check('switch aligned to name line desktop', st.every(x => Math.abs(x.alignDelta) <= 8), JSON.stringify(st));
      check('overflow summary no native title tooltip', st.every(x => x.menuTitle === null && x.menuAria), JSON.stringify(st));
    });
    // R6 regression: rows use content-visibility:auto (paint containment),
    // which clipped the absolutely-positioned "..." dropdown at the row's
    // bottom edge on the user's real device (menu cut mid-item, next row's
    // toggle painting through). Opening a menu must drop containment.
    // elementFromPoint alone does NOT catch this (hit-testing ignores the
    // paint clip), so pin the computed style + stacking.
    await probe('row menu not clipped by containment', async () => {
      const st = await page.evaluate(() => {
        const rows = [...document.querySelectorAll('#ctrlSwitchList .ctrl-row')];
        let target = rows[0], max = 0;
        rows.forEach(r => { const n = r.querySelectorAll('.row-menu-items .btn').length;
          if (n > max) { max = n; target = r; } });
        if (!target) return null;
        target.scrollIntoView({ block: 'center' });
        target.querySelector('.row-menu > summary').click();
        const items = target.querySelector('.row-menu-items');
        const ir = items.getBoundingClientRect(), rr = target.getBoundingClientRect();
        const cs = getComputedStyle(target);
        return { items: max, cv: cs.contentVisibility, z: cs.zIndex,
          overflowBelowRow: Math.round(ir.bottom - rr.bottom) };
      });
      check('row menu opens with items', !!st && st.items >= 2, JSON.stringify(st));
      check('open-menu row leaves paint containment', !!st && st.cv === 'visible', JSON.stringify(st));
      check('open-menu row stacks above following rows', !!st && parseInt(st.z, 10) >= 1, JSON.stringify(st));
    });
    await ctx.close();
  }

  // v0.7.0 W4: mobile squeeze fixes, tablet rail, bottom sheet
  for (const lang of ['zh', 'en']) {
    const ctx = await browser.newContext({ viewport: { width: 390, height: 844 },
      colorScheme: 'light', locale: lang === 'zh' ? 'zh-CN' : 'en-US', isMobile: true, hasTouch: true });
    const page = await ctx.newPage();
    await page.addInitScript(l => { localStorage.setItem('frigate-notify-lang', l);
      localStorage.setItem('frigate-notify-theme', 'carbon'); localStorage.setItem('frigate-notify-mode', 'light'); }, lang);
    await page.goto(base + '#/controls', { waitUntil: 'load' });
    await page.waitForTimeout(1600);
    await probe(`mobile ctrl text ${lang}`, async () => {
      const st = await page.evaluate(() => {
        const subs = [...document.querySelectorAll('.ctrl-row .ctrl-sub')].filter(e => e.offsetParent);
        return { minW: subs.length ? Math.min(...subs.map(e => Math.round(e.getBoundingClientRect().width))) : -1,
          h: document.documentElement.scrollHeight,
          overflowX: document.documentElement.scrollWidth - document.documentElement.clientWidth };
      });
      check(`mobile ctrl-sub not vertical ${lang}`, st.minW === -1 || st.minW >= 120, JSON.stringify(st));
      check(`mobile controls no h-overflow ${lang}`, st.overflowX <= 0, JSON.stringify(st));
    });

    await probe(`mobile switch geometry ${lang}`, async () => {
      const st = await page.evaluate(() => [...document.querySelectorAll('#ctrlSwitchList .qswitch')].map(sw => {
        const r = sw.getBoundingClientRect();
        const knob = getComputedStyle(sw, '::after');
        const kl = parseFloat(knob.left), kw = parseFloat(knob.width);
        const menu = sw.closest('.ctrl-row')?.querySelector('.row-menu > summary');
        return { on: sw.classList.contains('on'), w: r.width, h: r.height,
          knobPct: 100 * (kl + kw / 2) / r.width, emptyRight: r.width - kl - kw,
          menuTitle: menu ? menu.getAttribute('title') : 'missing' };
      }));
      check(`mobile switch track <=60x44 ${lang}`, st.length > 0 && st.every(x => x.w <= 60 && x.h <= 44), JSON.stringify(st));
      check(`mobile switch knob state readable ${lang}`, st.every(x => x.on ? (x.knobPct >= 65 && x.emptyRight <= 6) : x.knobPct <= 35), JSON.stringify(st));
      check(`mobile overflow summary no title tooltip ${lang}`, st.every(x => x.menuTitle === null), JSON.stringify(st));
    });
    await page.goto(base + '#/policy/genai', { waitUntil: 'load' });
    await page.waitForTimeout(1600);
    await probe(`mobile switch label ${lang}`, async () => {
      const st = await page.evaluate(() => {
        let bad = 0, n = 0;
        document.querySelectorAll('label').forEach(l => {
          const inp = l.querySelector(':scope > input[type=checkbox]');
          if (!inp || !l.offsetParent) return;
          n++;
          const r = inp.getBoundingClientRect();
          const text = [...l.childNodes].find(x => x.nodeType === 3 && x.textContent.trim());
          if (text) { const range = document.createRange(); range.selectNodeContents(text);
            const tr = range.getBoundingClientRect();
            if (tr.left < r.right - 1) bad++; }
        });
        return { n, bad };
      });
      check(`switch label not crushed ${lang}`, st.bad === 0, JSON.stringify(st));
    });
    await ctx.close();
  }
  {
    const ctx = await browser.newContext({ viewport: { width: 768, height: 1024 },
      colorScheme: 'light', locale: 'zh-CN', hasTouch: true });
    const page = await ctx.newPage();
    await page.addInitScript(() => { localStorage.setItem('frigate-notify-lang', 'zh');
      localStorage.setItem('frigate-notify-theme', 'carbon'); localStorage.setItem('frigate-notify-mode', 'light'); });
    await page.goto(base + '#/controls', { waitUntil: 'load' });
    await page.waitForTimeout(1600);
    await probe('tablet rail', async () => {
      const st = await page.evaluate(() => ({
        sbW: Math.round(document.querySelector('.sidebar').getBoundingClientRect().width),
        h: document.documentElement.scrollHeight,
        overflowX: document.documentElement.scrollWidth - document.documentElement.clientWidth,
      }));
      check('tablet icon rail <=80px', st.sbW <= 80, JSON.stringify(st));
      check('tablet controls height sane', st.h < 4500, JSON.stringify(st));
      check('tablet no h-overflow', st.overflowX <= 0, JSON.stringify(st));
    });
    await ctx.close();
  }
  // Round 8 W1: menu clamp/exclusion, toast queue + Alt+Z newest,
  // modal scroll lock / backdrop dismiss / mobile bottom sheet.
  {
    const ctx = await browser.newContext({ viewport: { width: 390, height: 844 },
      colorScheme: 'light', locale: 'zh-CN', isMobile: true, hasTouch: true });
    const page = await ctx.newPage();
    await page.addInitScript(() => { localStorage.setItem('frigate-notify-lang', 'zh');
      localStorage.setItem('frigate-notify-theme', 'carbon'); localStorage.setItem('frigate-notify-mode', 'light'); });
    await page.goto(base + '#/app', { waitUntil: 'load' });
    await page.waitForTimeout(1800);
    await probe('mobile more-menu stays on screen', async () => {
      await page.evaluate(() => {
        const d = document.getElementById('moreMenu');
        if (d) d.querySelector('summary').click();
      });
      await page.waitForTimeout(350); // toggle event (clamp) is async
      const st = await page.evaluate(() => {
        const d = document.getElementById('moreMenu');
        if (!d) return { missing: true };
        const items = d.querySelector('.menu-items');
        const r = items.getBoundingClientRect();
        return { open: d.open, left: Math.round(r.left), right: Math.round(r.right),
          vw: document.documentElement.clientWidth };
      });
      check('mobile more-menu fully in viewport', st.open && st.left >= 0 && st.right <= st.vw, JSON.stringify(st));
      await page.keyboard.press('Escape');
      const esc = await page.evaluate(() => ({ open: document.getElementById('moreMenu').open,
        focus: document.activeElement && document.activeElement.tagName }));
      check('menu Esc closes and refocuses summary', !esc.open && esc.focus === 'SUMMARY', JSON.stringify(esc));
    });
    await page.goto(base + '#/controls', { waitUntil: 'load' });
    await page.waitForTimeout(1800);
    await probe('row menus are mutually exclusive', async () => {
      const st = await page.evaluate(() => {
        const menus = [...document.querySelectorAll('.row-menu')].filter(m => m.offsetParent);
        if (menus.length < 2) return { n: menus.length };
        menus[0].querySelector('summary').click();
        const afterFirst = menus.filter(m => m.open).length;
        menus[1].querySelector('summary').click();
        const afterSecond = menus.filter(m => m.open).length;
        document.body.click();
        const afterOutside = menus.filter(m => m.open).length;
        return { n: menus.length, afterFirst, afterSecond, afterOutside };
      });
      check('row-menu open closes siblings, outside click closes',
        st.n < 2 || (st.afterFirst === 1 && st.afterSecond === 1 && st.afterOutside === 0), JSON.stringify(st));
    });
    await probe('toast queue visible, Alt+Z undoes newest', async () => {
      await page.evaluate(() => {
        window.__undone = [];
        for (let i = 1; i <= 4; i++) toast('probe filler ' + i, { kind: 'err', duration: 30000 });
        toast('probe mute', { actionLabel: '撤销', duration: 30000, onAction: () => window.__undone.push('mute') });
        toast('probe scene', { actionLabel: '撤销', duration: 30000, onAction: () => window.__undone.push('scene') });
      });
      await page.waitForTimeout(400);
      const q = await page.evaluate(() => ({
        visible: document.querySelectorAll('.toast-item').length,
        pill: (document.querySelector('.toast-queue') || {}).textContent || '',
      }));
      check('toast queue pill shows waiting count', q.visible === 3 && /3/.test(q.pill), JSON.stringify(q));
      await page.keyboard.press('Alt+z');
      await page.waitForTimeout(300);
      const u1 = await page.evaluate(() => window.__undone);
      check('Alt+Z undoes newest (queued) action first', u1.length === 1 && u1[0] === 'scene', JSON.stringify(u1));
      await page.keyboard.press('Alt+z');
      await page.waitForTimeout(300);
      const u2 = await page.evaluate(() => window.__undone);
      check('Alt+Z then undoes the older action', u2.length === 2 && u2[1] === 'mute', JSON.stringify(u2));
      await page.evaluate(() => document.querySelectorAll('.toast-close').forEach(b => b.click()));
      await page.waitForTimeout(600);
    });
    await probe('mobile confirm bottom sheet + scroll lock + backdrop', async () => {
      await page.evaluate(() => { window.__confirmP = confirmDialog({ message: 'probe delete', danger: true }); });
      await page.waitForTimeout(400);
      const st = await page.evaluate(() => {
        const card = document.querySelector('#confirmModal .modal-card');
        const r = card.getBoundingClientRect();
        const cancel = document.getElementById('confirmCancelBtn').getBoundingClientRect();
        const ok = document.getElementById('confirmOkBtn').getBoundingClientRect();
        return { bottom: Math.round(r.bottom), vh: innerHeight,
          lock: document.body.classList.contains('modal-open'),
          cancelAboveOk: cancel.top < ok.top,
          focusCancel: document.activeElement && document.activeElement.id === 'confirmCancelBtn' };
      });
      check('mobile confirm docks to bottom', Math.abs(st.bottom - st.vh) <= 2, JSON.stringify(st));
      check('modal locks background scroll', st.lock, JSON.stringify(st));
      check('mobile confirm cancel above danger + focused (r11)', st.cancelAboveOk && st.focusCancel, JSON.stringify(st));
      await page.mouse.click(195, 120); // backdrop above the sheet
      await page.waitForTimeout(400);
      const after = await page.evaluate(async () => ({
        open: document.getElementById('confirmModal').style.display,
        lock: document.body.classList.contains('modal-open'),
        result: await window.__confirmP,
      }));
      check('backdrop click cancels confirm + unlocks scroll',
        after.open === 'none' && !after.lock && after.result === false, JSON.stringify(after));
    });
    // Round 8 W2: diagnostics card, backup contents, cooldown presets.
    await page.goto(base + '#/system', { waitUntil: 'load' });
    await page.waitForTimeout(2000);
    await probe('diagnostics card + backup contents', async () => {
      const st = await page.evaluate(() => ({
        diag: !!document.getElementById('sysDiagCard'),
        diagText: (document.getElementById('sysDiagBox') || {}).innerText?.slice(0, 120) || '',
        download: !!document.querySelector('a[href="/api/v1/diagnostics/download"]'),
        contents: [...document.querySelectorAll('#sysBackupList tbody td:nth-child(4)')]
          .map(e => e.textContent.trim()),
        versionText: (document.getElementById('sysVersionBox') || {}).innerText || '',
      }));
      check('diagnostics card renders with bundle download', st.diag && st.download && st.diagText.length > 10, JSON.stringify(st).slice(0, 300));
      check('backup contents are plain words, not N items',
        st.contents.every(c => !/^\d+ (项|items)/.test(c)), JSON.stringify(st.contents));
      check('version card shows check state + check-now',
        /立即检查|Check now/.test(st.versionText), st.versionText.slice(0, 200));
    });
    await probe('ops search aliases land', async () => {
      const st = await page.evaluate(() => ({
        log: searchQuery('日志').hits[0]?.id,
        migrate: searchQuery('迁移').hits[0]?.id,
        mqtt: searchQuery('MQTT 设置').hits[0]?.id,
        exp: searchQuery('导出').hits.slice(0, 2).map(h => h.id),
      }));
      check('search 日志→diagnostics, 迁移→backup, MQTT 设置→frigate conn',
        st.log === 'leaf:system:diagnostics' && st.migrate === 'leaf:system:backup'
        && st.mqtt === 'leaf:frigate:conn', JSON.stringify(st));
      check('search 导出 gives backup + ledger', st.exp.includes('export-ledger'), JSON.stringify(st));
    });
    await page.goto(base + '#/policy/rules', { waitUntil: 'load' });
    await page.waitForTimeout(2000);
    await probe('cooldown minute presets', async () => {
      const st = await page.evaluate(() => {
        const chip = document.querySelector('[data-cooldown-preset="600"]');
        if (!chip) return { missing: true };
        chip.click();
        return { value: document.querySelector('[data-path="alerts.general.cooldown"]').value,
          pressed: chip.getAttribute('aria-pressed') };
      });
      check('cooldown 10-min preset sets 600s', st.value === '600' && st.pressed === 'true', JSON.stringify(st));
    });
    await ctx.close();
  }
} finally {
  await browser.close();
}
console.log(failures ? `visual phase: ${failures} FAILURES` : 'visual phase: all pass');
process.exit(failures ? 1 : 0);
