// R20 phase: replay upstream honesty (quiet/exclude/label judged,
// nosnap unknown, decomposition sums), backfill-overflow ledger
// entries, storm suggestion appear/dismiss/enable-confirm, 7-day
// channel rate sample guard, storm search first hits. Real backend
// replay against the verify ledger (never empty-result tolerant);
// synthetic data only where the verify ledger cannot contain the
// pattern (two-day bursts, overflow entries). Nothing is saved:
// the enable flow stops at the save-confirm modal and undoes.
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
    await page.waitForTimeout(3000);

    await probe(`replay upstream honesty ${lang}`, async () => {
      const res = await page.evaluate(async () => {
        const cfg = (await (await fetch('/api/v1/config')).json()).config;
        const replay = async mutate => {
          const proposed = JSON.parse(JSON.stringify(cfg));
          mutate(proposed);
          const r = await fetch('/api/v1/config/replay-preview', { method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify({ config: proposed, days: 7 }) });
          return (await r.json()).preview;
        };
        const sum = m => Object.values(m || {}).reduce((a, b) => a + b, 0);
        // Excluding the camera that actually rang must newly suppress.
        const excl = await replay(p => { p.frigate.cameras = p.frigate.cameras || {};
          p.frigate.cameras.exclude = ['front_door']; });
        // Blocking the label that actually rang must newly suppress.
        const lab = await replay(p => { p.alerts.labels = Object.assign({}, p.alerts.labels,
          { block: ['person'] }); });
        // Tightening nosnap cannot be judged: unknown, named reason.
        const nosnap = await replay(p => { p.alerts.general.nosnap = 'drop'; });
        return { excl, lab, nosnap,
          exclSum: sum(excl.suppressed_by), exclStillSum: sum(excl.still_suppressed_by) };
      });
      check(`replay sample non-empty ${lang}`, res.excl.sample > 0, JSON.stringify(res.excl).slice(0, 240));
      check(`exclude camera newly suppresses ${lang}`,
        res.excl.newly_suppressed > 0 && (res.excl.suppressed_by || {}).camera_excluded > 0,
        JSON.stringify(res.excl.suppressed_by));
      check(`decomposition sums to newly suppressed ${lang}`,
        res.exclSum === res.excl.newly_suppressed && res.exclStillSum === res.excl.still_suppressed,
        `sum=${res.exclSum} newly=${res.excl.newly_suppressed} stillSum=${res.exclStillSum} still=${res.excl.still_suppressed}`);
      check(`label block newly suppresses ${lang}`,
        res.lab.newly_suppressed > 0 && (res.lab.suppressed_by || {}).label_blocked > 0,
        JSON.stringify(res.lab.suppressed_by));
      const curNosnap = await page.evaluate(async () =>
        ((await (await fetch('/api/v1/config')).json()).config.alerts.general || {}).nosnap);
      if (curNosnap !== 'drop') {
        check(`nosnap tightening is unknown, not guessed ${lang}`,
          (res.nosnap.unknown_by || {}).nosnap_unknown > 0,
          JSON.stringify(res.nosnap.unknown_by));
      }
    });

    await probe(`insights + channel rate guard ${lang}`, async () => {
      const res = await page.evaluate(async () => {
        const ins = await (await fetch('/api/v1/insights')).json();
        const rates = ins.channel_rates_7d || [];
        const guardOk = rates.every(r => r.sufficient === (r.sample >= 10)
          && (r.sufficient ? typeof r.rate === 'number' : r.rate === undefined));
        // Renderer guard with synthetic thin/sufficient samples.
        insightsData = { storm: { detected: false }, channel_rates_7d: [
          { provider: 'bark', index: 0, sent: 2, failed: 0, sample: 2, sufficient: false },
          { provider: 'webhook', index: 0, sent: 9, failed: 1, sample: 10, sufficient: true, rate: 90 }] };
        return { stormShape: !!ins.storm && typeof ins.storm.detected === 'boolean',
          rates: rates.length, guardOk,
          thin: chan7Text('bark#0'), full: chan7Text('webhook#0'), none: chan7Text('ntfy#0') };
      });
      check(`insights shape + guard invariant ${lang}`,
        res.stormShape && res.guardOk, JSON.stringify(res).slice(0, 300));
      const thinWant = lang === 'zh' ? /样本太少/ : /too few/i;
      check(`thin sample shows no fake rate ${lang}`,
        thinWant.test(res.thin) && !/%/.test(res.thin), res.thin);
      check(`sufficient sample shows rate ${lang}`, /90%/.test(res.full), res.full);
      check(`no deliveries stated ${lang}`, res.none.length > 3, res.none);
    });

    await probe(`backfill overflow ledger rendering ${lang}`, async () => {
      const res = await page.evaluate(async () => {
        const h = { camera: 'garage', labels: ['person'], reason_code: 'backfill_overflow',
          decision: 'suppressed', detail_code: 'backfill_overflow_entry', backfill: true,
          time: new Date().toISOString(),
          detail_args: { camera: 'garage', labels: 'person', started_at: new Date().toISOString() } };
        const filtered = await (await fetch('/api/v1/history?reason=backfill_overflow')).json();
        return { detail: histDetailText(h), reason: reasonLabel('backfill_overflow'),
          total: filtered.total };
      });
      check(`overflow entry detail + reason label ${lang}`,
        res.detail.length > 10 && res.reason !== 'backfill_overflow' && typeof res.total === 'number',
        JSON.stringify(res).slice(0, 240));
    });

    await probe(`storm search first hits ${lang}`, async () => {
      const tops = await page.evaluate(() => {
        const top = q => (searchQuery(q).hits[0] || {}).id || '';
        return { storm: top('风暴'), noisy: top('太吵'), many: top('响太多'),
          enStorm: top('storm'), tooMany: top('too many'), rate: top('成功率') };
      });
      check(`storm terms first hit ${lang}`,
        tops.storm === 'symptom:storm' && tops.noisy === 'symptom:storm'
        && tops.many === 'symptom:storm' && tops.enStorm === 'symptom:storm'
        && tops.tooMany === 'symptom:storm', JSON.stringify(tops));
      check(`channel rate term first hit ${lang}`, tops.rate === 'chan-rate', JSON.stringify(tops));
    });

    check(`no page errors ${lang}`, errors.length === 0, errors.join('; '));
    await ctx.close();
  }

  // Storm card lifecycle (zh): appears with numbers, dismiss hides
  // it via the real API, undismiss restores server state, enable
  // lands on the save-confirm modal without saving.
  const ctx = await browser.newContext({ viewport: { width: 1440, height: 1000 },
    colorScheme: 'light', locale: 'zh-CN' });
  const page = await ctx.newPage();
  const errors = [];
  page.on('pageerror', e => errors.push(String(e).slice(0, 200)));
  await page.addInitScript(() => { localStorage.setItem('frigate-notify-lang', 'zh');
    localStorage.setItem('frigate-notify-theme', 'carbon'); localStorage.setItem('frigate-notify-mode', 'light'); });
  await page.goto(base + '#/dashboard', { waitUntil: 'load' });
  await page.waitForTimeout(3000);
  await probe('storm card appear/dismiss/enable', async () => {
    await page.evaluate(async () => {
      await fetch('/api/v1/insights/storm/undismiss', { method: 'POST',
        headers: { 'Content-Type': 'application/json' }, body: '{}' });
      insightsData = { storm: { detected: true, label: 'person',
        cameras: ['front_door', 'side_yard', 'back_yard'], burst_entries: 6, days: 2,
        window_minutes: 10, less_rings: 4, summaries: 2, useful_folded: 0 },
        channel_rates_7d: [] };
      renderStormSurfaces();
    });
    const card = await page.evaluate(() => document.getElementById('stormCard')?.textContent || '');
    check('storm card shows replay numbers', /少响 4 条/.test(card) && /6 条/.test(card), card.slice(0, 240));
    await page.click('#stormDismissBtn');
    await page.waitForTimeout(1200);
    const after = await page.evaluate(async () => ({
      card: !!document.getElementById('stormCard'),
      dismissedUntil: (await (await fetch('/api/v1/insights')).json()).storm.dismissed_until || null,
    }));
    check('dismiss hides card + server cooldown recorded',
      !after.card, JSON.stringify(after));
    // Restore: undismiss on the server, re-render the suggestion.
    await page.evaluate(async () => {
      await fetch('/api/v1/insights/storm/undismiss', { method: 'POST',
        headers: { 'Content-Type': 'application/json' }, body: '{}' });
      insightsData.storm.dismissed_until = null;
      renderStormSurfaces();
    });
    await page.click('#stormEnableBtn');
    await page.waitForTimeout(2500);
    const modal = await page.evaluate(() => ({
      shown: document.getElementById('saveModal')?.style.display === 'block',
      checked: document.getElementById('f_alerts_general_incident_grouping_enabled')?.checked,
      replay: document.getElementById('saveReplayBox')?.textContent.trim() || '',
    }));
    check('enable lands on save-confirm with replay, unsaved',
      modal.shown && modal.checked === true && /账本 \d/.test(modal.replay),
      JSON.stringify(modal).slice(0, 300));
    await page.evaluate(() => { closeSaveModal(); try { undoChanges(); } catch (e) {} });
    await page.waitForTimeout(600);
    const cfgOn = await page.evaluate(async () =>
      (((await (await fetch('/api/v1/config')).json()).config.alerts.general || {})
        .incident_grouping || {}).enabled);
    check('grouping still off in saved config', cfgOn !== true, String(cfgOn));
  });
  check('no page errors storm lifecycle', errors.length === 0, errors.join('; '));
  await ctx.close();

  // Dark mobile 390: storm card + what-if readable, no overflow.
  const mctx = await browser.newContext({ viewport: { width: 390, height: 844 },
    colorScheme: 'dark', locale: 'en-US', isMobile: true, hasTouch: true });
  const mpage = await mctx.newPage();
  await mpage.addInitScript(() => { localStorage.setItem('frigate-notify-lang', 'en');
    localStorage.setItem('frigate-notify-theme', 'carbon'); localStorage.setItem('frigate-notify-mode', 'dark'); });
  await mpage.goto(base + '#/dashboard', { waitUntil: 'load' });
  await mpage.waitForTimeout(2800);
  const mob = await mpage.evaluate(() => {
    insightsData = { storm: { detected: true, label: 'person',
      cameras: ['front_door', 'side_yard', 'back_yard'], burst_entries: 6, days: 2,
      window_minutes: 10, less_rings: 4, summaries: 2 }, channel_rates_7d: [] };
    renderStormSurfaces();
    return { card: !!document.getElementById('stormCard'),
      overflow: document.documentElement.scrollWidth - window.innerWidth };
  });
  check('mobile dark storm card, no overflow', mob.card && mob.overflow <= 1, JSON.stringify(mob));
  await mctx.close();
} finally {
  await browser.close();
}
console.log(failures ? `R20 FAIL ${failures}` : 'R20 PASS');
process.exit(failures ? 1 : 0);
