// R21 phase: summary silence gate ledger rendering (incident/visit
// held by mute/quiet named in human words), backfill honesty
// (truncated / failed / not-effective status sentences), and
// coverage honesty (storm card + 7-day rate name the ledger's real
// span instead of claiming 7 days). Real backend shapes are checked
// where the verify ledger can produce them; synthetic status objects
// only drive the sentence renderers, as in r20.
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

    await probe(`summary gate ledger rendering ${lang}`, async () => {
      const res = await page.evaluate(() => {
        const mk = (labelCode, args, reason) => histDetailText({
          camera: 'front_door', decision: 'suppressed', reason_code: reason,
          detail_code: 'system', time: new Date().toISOString(),
          detail_args: Object.assign({ label_code: labelCode, drop_reason: reason }, args) });
        return {
          visit: mk('visit_summary', { camera: 'front_door', label: 'person', minutes: '6', total: '3' }, 'muted_camera'),
          incident: mk('incident_summary', { label: 'person', chain: 'front_door → side_yard', total: '2' }, 'quiet_global'),
          recap: histDetailText({ camera: '全部相机', decision: 'suppressed', reason_code: 'quiet_global',
            detail_code: 'silence_recap', time: new Date().toISOString(),
            detail_args: { count: '4', threat_seen: 'false', drop_reason: 'quiet_global' } }),
          overflow: histDetailText({ camera: '全部相机', decision: 'suppressed', reason_code: 'muted_global',
            detail_code: 'mqtt_backfill_overflow', backfill: true, time: new Date().toISOString(),
            detail_args: { count: '7', drop_reason: 'muted_global' } }),
          backfill: histDetailText({ camera: '全部相机', decision: 'sent',
            detail_code: 'mqtt_backfill', backfill: true, time: new Date().toISOString(),
            detail_args: { down_minutes: '90', recovered: '5', skipped: '1', expired: '40',
              overflow: '3', fetch_truncated: 'true', fetch_limit: '200' } }),
        };
      });
      const muteWant = lang === 'zh' ? /相机静默中/ : /Camera muted/;
      const quietWant = lang === 'zh' ? /静默时段/ : /Quiet hours/;
      const truncWant = lang === 'zh' ? /只拉回最近 200 条/ : /newest 200 reviews/;
      check(`visit summary held named ${lang}`, muteWant.test(res.visit) && /3/.test(res.visit), res.visit);
      check(`incident summary held named ${lang}`, quietWant.test(res.incident) && /side_yard/.test(res.incident), res.incident);
      check(`recap held named ${lang}`, quietWant.test(res.recap) && /4/.test(res.recap), res.recap);
      check(`backfill overflow held named ${lang}`, res.overflow.length > 10, res.overflow);
      check(`backfill result truncation named ${lang}`, truncWant.test(res.backfill), res.backfill);
    });

    await probe(`backfill honesty sentences ${lang}`, async () => {
      const res = await page.evaluate(async () => {
        const st = await (await fetch('/api/v1/status')).json();
        const delivery = await (await fetch('/api/v1/delivery_queue')).json().catch(() => ({}));
        const bf = (delivery && delivery.mqtt_backfill) || (st.status && st.status.mqtt_backfill) || null;
        const nowIso = new Date().toISOString();
        const prevIso = new Date(Date.now() - 3600e3).toISOString();
        return {
          shape: !!bf && typeof bf.enabled === 'boolean' && typeof bf.effective === 'boolean',
          truncated: backfillSentence({ down_minutes: 90, recovered: 5, skipped: 1, expired: 40,
            overflow: 3, fetch_truncated: true, fetch_limit: 200 }),
          plain: backfillSentence({ down_minutes: 9, recovered: 1, skipped: 0, expired: 0 }),
          failed: (() => { document.body.insertAdjacentHTML('beforeend',
            '<p id="bfStatus"></p>');
            renderBackfillStatus({ enabled: true, effective: true, last_check_at: prevIso,
              down_minutes: 9, recovered: 3, skipped: 0, expired: 0,
              last_error: 'fetch_failed', last_error_at: nowIso });
            const txt = document.getElementById('bfStatus').textContent;
            document.getElementById('bfStatus').remove();
            return txt; })(),
          notEffective: (() => { document.body.insertAdjacentHTML('beforeend',
            '<p id="bfStatus"></p>');
            renderBackfillStatus({ enabled: true, effective: false, effective_reason: 'mode_not_reviews' });
            const txt = document.getElementById('bfStatus').textContent;
            document.getElementById('bfStatus').remove();
            return txt; })(),
        };
      });
      const truncWant = lang === 'zh' ? /只拉回最近 200 条/ : /newest 200 reviews/;
      const failWant = lang === 'zh' ? /没成功/ : /failed/;
      const effWant = lang === 'zh' ? /不会生效/ : /cannot run/;
      check(`backfill status effective shape ${lang}`, res.shape, JSON.stringify(res).slice(0, 200));
      check(`backfill truncated sentence ${lang}`, truncWant.test(res.truncated), res.truncated);
      check(`backfill plain sentence no truncation claim ${lang}`, !truncWant.test(res.plain), res.plain);
      check(`backfill failed sentence keeps prev result ${lang}`,
        failWant.test(res.failed) && /3/.test(res.failed), res.failed);
      check(`backfill not-effective sentence ${lang}`, effWant.test(res.notEffective), res.notEffective);
    });

    await probe(`coverage honesty ${lang}`, async () => {
      const res = await page.evaluate(async () => {
        const ins = await (await fetch('/api/v1/insights')).json();
        insightsData = { storm: { detected: true, label: 'person',
            cameras: ['front_door', 'side_yard', 'back_yard'], burst_entries: 6, days: 2,
            window_minutes: 10, less_rings: 4, summaries: 2,
            coverage_days: 2, coverage_truncated: true },
          channel_rates_7d: [
            { provider: 'bark', index: 0, sent: 9, failed: 1, sample: 10, sufficient: true,
              rate: 90, coverage_days: 2, coverage_truncated: true },
            { provider: 'webhook', index: 0, sent: 2, failed: 0, sample: 2, sufficient: false,
              coverage_days: 7 }] };
        return {
          stormShape: !!ins.storm && typeof ins.storm.coverage_days === 'number',
          card: stormSuggestionHtml(insightsData.storm),
          rate: chan7Text('bark#0'),
          thinFull: chan7Text('webhook#0'),
          fullNote: coverageNoteText({ coverage_days: 7 }),
        };
      });
      const covWant = lang === 'zh' ? /只保留了最近约 2 天/ : /only retains about the last 2 day/;
      check(`insights coverage shape ${lang}`, res.stormShape, JSON.stringify(res).slice(0, 200));
      check(`storm card names real coverage ${lang}`, covWant.test(res.card), res.card.slice(0, 300));
      check(`7d rate names real coverage ${lang}`, /90%/.test(res.rate) && covWant.test(res.rate), res.rate);
      check(`full coverage stays silent ${lang}`,
        res.fullNote === '' && !covWant.test(res.thinFull), res.thinFull);
    });

    await probe(`summary silence search ${lang}`, async () => {
      const tops = await page.evaluate(() => {
        const top = q => (searchQuery(q).hits[0] || {}).id || '';
        return { zh: top('静默了还响'), en: top('summary rang during silence'),
          cov: top('覆盖天数') };
      });
      check(`summary silence term first hit ${lang}`,
        tops.zh === 'symptom:summary-silence' && tops.en === 'symptom:summary-silence',
        JSON.stringify(tops));
      check(`coverage term first hit ${lang}`, tops.cov === 'chan-rate', JSON.stringify(tops));
    });

    check(`no page errors ${lang}`, errors.length === 0, errors.join('; '));
    await ctx.close();
  }

  // Dark mobile 390: storm card with coverage note, no overflow.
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
      window_minutes: 10, less_rings: 4, summaries: 2,
      coverage_days: 2, coverage_truncated: true }, channel_rates_7d: [] };
    renderStormSurfaces();
    const card = document.getElementById('stormCard');
    return { card: !!card, coverage: card ? /not a full 7 days/.test(card.textContent) : false,
      overflow: document.documentElement.scrollWidth - window.innerWidth };
  });
  check('mobile dark storm coverage, no overflow',
    mob.card && mob.coverage && mob.overflow <= 1, JSON.stringify(mob));
  await mctx.close();
} finally {
  await browser.close();
}
console.log(failures ? `R21 FAIL ${failures}` : 'R21 PASS');
process.exit(failures ? 1 : 0);
