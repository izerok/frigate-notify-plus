// R22 phase: topology page (D refined horizontal chain). Real status
// surfaces drive the normal render; the anomaly state is injected
// into the same topoData shape the loader produces (as r20/r21 do
// for sentence renderers) because the verify stack cannot drop MQTT
// mid-run. Asserts per-node links, click-through to the owning
// settings surface, keyboard reachability, i18n parity + switch
// residue, reduced-motion, and mobile 390 no-overflow.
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
    await page.goto(base + '#/topology', { waitUntil: 'load' });
    await page.waitForTimeout(3200);

    await probe(`topology normal render ${lang}`, async () => {
      const p = await page.evaluate(() => ({
        active: document.querySelector('section.page.active')?.id,
        nodes: document.querySelectorAll('.topo-node').length,
        chips: document.querySelectorAll('.topo-chip').length,
        links: document.querySelectorAll('#topoLinks path').length,
        pill: (document.getElementById('topoPill') || {}).textContent || '',
        overflow: document.documentElement.scrollWidth - document.documentElement.clientWidth,
        nav: !!document.querySelector('#sbNav [data-sbpage="topology"]'),
      }));
      check(`topology page active ${lang}`, p.active === 'page-topology', JSON.stringify(p));
      check(`topology nodes+chips ${lang}`, p.nodes >= 5 && p.chips === 6, JSON.stringify(p));
      check(`topology per-node links ${lang}`, p.links >= 5, String(p.links));
      check(`topology pill stated ${lang}`, p.pill.length > 3, p.pill);
      check(`topology nav item ${lang}`, p.nav === true);
      check(`topology no h-overflow ${lang}`, p.overflow <= 1, String(p.overflow));
    });

    await probe(`topology i18n parity ${lang}`, async () => {
      const p = await page.evaluate(() => {
        const zk = Object.keys(I18N.zh).filter(k => k.startsWith('topo.') || k === 'page.topology').sort();
        const ek = Object.keys(I18N.en).filter(k => k.startsWith('topo.') || k === 'page.topology').sort();
        return { zk: zk.length, same: JSON.stringify(zk) === JSON.stringify(ek) };
      });
      check(`topo i18n parity ${lang}`, p.same && p.zk >= 60, JSON.stringify(p));
    });

    await probe(`topology anomaly injection ${lang}`, async () => {
      const p = await page.evaluate(() => {
        if (!topoData.status || typeof topoData.status !== 'object') topoData.status = {};
        const st = topoData.status;
        st.frigate = st.frigate || {}; st.frigate.mqtt = 'unreachable';
        st.sentinel = (st.sentinel || []).filter(s => s.key !== 'mqtt')
          .concat([{ key: 'mqtt', state: 'down', down_since: new Date(Date.now() - 21 * 60000).toISOString() }]);
        st.delivery_queue = { enabled: true, pending: 3 };
        renderTopology();
        return {
          banner: (document.querySelector('.topo-banner') || {}).textContent || '',
          pill: (document.getElementById('topoPill') || {}).textContent || '',
          badLinks: document.querySelectorAll('#topoLinks path.l-bad').length,
          queueChip: (document.querySelector('[data-topo-chip="queue"]') || {}).textContent || '',
        };
      });
      await page.waitForTimeout(400);
      const p2 = await page.evaluate(() => ({
        badLinks: document.querySelectorAll('#topoLinks path.l-bad').length }));
      const mqttWant = lang === 'zh' ? /MQTT 已断联/ : /MQTT disconnected/;
      const queueWant = lang === 'zh' ? /3 条待补推/ : /3 queued/;
      check(`anomaly banner names mqtt+queue ${lang}`,
        mqttWant.test(p.banner) && queueWant.test(p.banner), p.banner.slice(0, 220));
      check(`anomaly pill fault ${lang}`,
        (lang === 'zh' ? /链路异常/ : /Pipeline fault/).test(p.pill), p.pill);
      check(`anomaly red dashed links ${lang}`, p2.badLinks >= 1, String(p2.badLinks));
      check(`queue chip counts pending ${lang}`, /3/.test(p.queueChip), p.queueChip);
    });

    await probe(`topology click-through ${lang}`, async () => {
      await page.evaluate(() => { location.hash = '#/topology'; });
      await page.waitForTimeout(1800);
      await page.click('[data-topo-chip="queue"]');
      await page.waitForTimeout(1400);
      const landed = await page.evaluate(() => ({
        hash: location.hash, active: document.querySelector('section.page.active')?.id }));
      check(`queue chip lands on policy delivery ${lang}`,
        landed.active === 'page-config' && /policy/.test(landed.hash), JSON.stringify(landed));
      await page.evaluate(() => { location.hash = '#/topology'; });
      await page.waitForTimeout(1800);
      const nodeId = await page.evaluate(() => {
        const el = document.querySelector('[data-topo-id^="chan-"]')
          || document.querySelector('[data-topo-id="frigate"]');
        return el ? el.dataset.topoId : '';
      });
      await page.waitForTimeout(600);
      await page.focus(`[data-topo-id="${nodeId}"]`);
      await page.waitForTimeout(250);
      let focused = await page.evaluate(() => document.activeElement?.dataset?.topoId);
      if (focused !== nodeId) { // async companion render may swap the node once
        await page.focus(`[data-topo-id="${nodeId}"]`);
        await page.waitForTimeout(250);
        focused = await page.evaluate(() => document.activeElement?.dataset?.topoId);
      }
      check(`node keyboard focusable ${lang}`, focused === nodeId, String(focused));
      await page.keyboard.press('Enter');
      await page.waitForTimeout(1400);
      const landed2 = await page.evaluate(() => ({
        hash: location.hash, active: document.querySelector('section.page.active')?.id }));
      check(`Enter on node lands on config ${lang}`,
        landed2.active === 'page-config', JSON.stringify(landed2));
    });

    await probe(`topology search entry ${lang}`, async () => {
      const top = await page.evaluate(() => {
        const q = LANG === 'zh' ? '拓扑' : 'topology';
        return (searchQuery(q).hits[0] || {}).id || '';
      });
      check(`search topology first hit ${lang}`, top === 'topology' || top === 'nav:topology', top);
    });

    check(`no page errors ${lang}`, errors.length === 0, errors.join('; '));
    await ctx.close();
  }

  // Language switch residue + reduced motion + mobile 390.
  const mctx = await browser.newContext({ viewport: { width: 390, height: 844 },
    colorScheme: 'dark', locale: 'zh-CN', isMobile: true, hasTouch: true,
    reducedMotion: 'reduce' });
  const mpage = await mctx.newPage();
  await mpage.addInitScript(() => { localStorage.setItem('frigate-notify-lang', 'zh');
    localStorage.setItem('frigate-notify-theme', 'carbon'); localStorage.setItem('frigate-notify-mode', 'dark'); });
  await mpage.goto(base + '#/topology', { waitUntil: 'load' });
  await mpage.waitForTimeout(3200);
  const mob = await mpage.evaluate(() => {
    const path = document.querySelector('#topoLinks path');
    return {
      nodes: document.querySelectorAll('.topo-node').length,
      links: document.querySelectorAll('#topoLinks path').length,
      overflow: document.documentElement.scrollWidth - window.innerWidth,
      anim: path ? getComputedStyle(path).animationName : 'none-path',
    };
  });
  check('mobile topology stacks, no overflow', mob.nodes >= 5 && mob.overflow <= 1, JSON.stringify(mob));
  check('mobile topology links drawn', mob.links >= 5, String(mob.links));
  check('reduced motion stops link flow', mob.anim === 'none', mob.anim);
  await mpage.evaluate(() => setLang('en'));
  await mpage.waitForTimeout(1800);
  const residue = await mpage.evaluate(() =>
    (document.getElementById('topoBody') || {}).innerText || '');
  check('switch to en leaves no zh residue in topology',
    !/[一-鿿]/.test(residue), residue.slice(0, 200));
  await mctx.close();
} finally {
  await browser.close();
}
console.log(failures ? `R22 FAIL ${failures}` : 'R22 PASS');
process.exit(failures ? 1 : 0);
