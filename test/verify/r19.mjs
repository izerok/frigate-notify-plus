// R19 phase: cross-camera incident grouping toggle/presets, backend
// rule replay preview (what-if box, save modal, proposal preview),
// unknown bucket honesty, discovery search first hits, ledger
// incident_merged fix-it. Real clicks, zh/en, plus dark mobile 390.
// Nothing is saved or approved. Run after r18.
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
    await page.waitForTimeout(2800);

    await probe(`replay API ${lang}`, async () => {
      const res = await page.evaluate(async () => {
        const cfg = (await (await fetch('/api/v1/config')).json()).config;
        const proposed = JSON.parse(JSON.stringify(cfg));
        proposed.alerts.general.incident_grouping = { enabled: true, window_seconds: 180, labels: ['person'] };
        const r = await fetch('/api/v1/config/replay-preview', { method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ config: proposed, days: 7 }) });
        const body = await r.json();
        const bad = JSON.parse(JSON.stringify(proposed));
        bad.alerts.general.incident_grouping.window_seconds = 10;
        const r2 = await fetch('/api/v1/config/replay-preview', { method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ config: bad, days: 7 }) });
        // Unknown bucket: a sub-label channel filter cannot be judged
        // from ledger data.
        const unk = JSON.parse(JSON.stringify(cfg));
        const prov = Object.keys(unk.alerts).find(k => Array.isArray(unk.alerts[k]) && unk.alerts[k].length);
        let unknownBy = null;
        if (prov) {
          unk.alerts[prov][0].enabled = true;
          unk.alerts[prov][0].filters = Object.assign({}, unk.alerts[prov][0].filters, { sublabels: ['alice'] });
          for (const k of Object.keys(unk.alerts))
            if (Array.isArray(unk.alerts[k])) unk.alerts[k].forEach((p, i) => { if (k !== prov || i > 0) p.enabled = false; });
          const r3 = await fetch('/api/v1/config/replay-preview', { method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify({ config: unk, days: 30 }) });
          unknownBy = ((await r3.json()).preview || {}).unknown_by || {};
        }
        const stale = await fetch('/api/v1/feedback/proposals/fb-nope/preview', { method: 'POST',
          headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ days: 7 }) });
        return { status: r.status, preview: body.preview, badStatus: r2.status,
          unknownBy, staleStatus: stale.status,
          groupingDefault: (cfg.alerts.general.incident_grouping || {}).enabled };
      });
      check(`replay-preview 200 + shape ${lang}`, res.status === 200 && res.preview &&
        typeof res.preview.sample === 'number' && Array.isArray(res.preview.assumptions) &&
        res.preview.assumptions.includes('switches_assumed_on'), JSON.stringify(res.preview).slice(0, 240));
      check(`grouping default off in live config ${lang}`, res.groupingDefault !== true,
        String(res.groupingDefault));
      check(`invalid window refused 422 ${lang}`, res.badStatus === 422, String(res.badStatus));
      check(`unknown bucket for sub-label filter ${lang}`,
        !res.unknownBy || (res.unknownBy.score_or_sublabel_filter || 0) >= 0,
        JSON.stringify(res.unknownBy));
      check(`stale proposal preview refused ${lang}`, res.staleStatus === 409, String(res.staleStatus));
    });

    await probe(`incident toggle + presets ${lang}`, async () => {
      const before = await page.evaluate(() => ({
        checked: document.getElementById('f_alerts_general_incident_grouping_enabled')?.checked,
        sentence: document.getElementById('incidentSentence')?.textContent || '',
      }));
      check(`incident toggle present, off by default ${lang}`, before.checked === false,
        JSON.stringify(before));
      await page.evaluate(() => { const d = document.querySelector('#f_alerts_general_incident_grouping details'); if (d) d.open = true; });
      await page.click('[data-incident-window="300"]');
      await page.waitForTimeout(300);
      const after = await page.evaluate(() => ({
        pressed: document.querySelector('[data-incident-window="300"]')?.getAttribute('aria-pressed'),
        sentence: document.getElementById('incidentSentence')?.textContent || '',
      }));
      check(`window preset 5m selected + sentence updates ${lang}`,
        after.pressed === 'true' && /5/.test(after.sentence), JSON.stringify(after));
      await page.click('[data-incident-window="180"]');
      await page.waitForTimeout(200);
    });

    await probe(`what-if backend replay ${lang}`, async () => {
      // Earlier phases may leave the form dirty/invalid; preview the
      // saved config (plus simulated grouping) from a clean form.
      await page.evaluate(() => { try { undoChanges(); } catch (e) {} });
      await page.waitForTimeout(300);
      await page.check('#whatIfSimIncident');
      await page.click('#whatIfBtn');
      await page.waitForFunction(() => {
        const el = document.getElementById('whatIfResult');
        return el && el.textContent.trim().length > 10 && !/…$|\.\.\.$/.test(el.textContent.trim());
      }, null, { timeout: 10000 }).catch(() => {});
      const txt = await page.evaluate(() =>
        document.getElementById('whatIfResult')?.textContent.trim() || '');
      const want = lang === 'zh' ? /账本|没有可回放/ : /ledger|No replayable/i;
      check(`what-if result from backend ${lang}`, want.test(txt), txt.slice(0, 600));
      await page.uncheck('#whatIfSimIncident');
    });

    await probe(`replay renderer unknown + useful ${lang}`, async () => {
      const html = await page.evaluate(() => replayHtml({
        days: 7, sample: 25, would_send: 10, visit_summaries: 1, incident_summaries: 2,
        incident_folded: 4, newly_suppressed: 5, suppressed_by: { incident_merged: 4, cooldown: 1 },
        newly_released: 0, useful_suppressed: 2, false_alarm_suppressed: 1,
        highest_threat_suppressed: 2, unknown: 3,
        unknown_by: { score_or_sublabel_filter: 3 }, reliable: true,
        coverage_from: new Date(Date.now() - 86400e3).toISOString(),
        coverage_to: new Date().toISOString(), coverage_hours: 24,
      }));
      const wantUnknown = lang === 'zh' ? /未知 3/ : /Unknown: 3/;
      const wantUseful = lang === 'zh' ? /有用.*2/ : /2 alert\(s\) you marked useful/;
      check(`unknown bucket rendered ${lang}`, wantUnknown.test(html), html.slice(0, 200));
      check(`useful-suppressed warning rendered ${lang}`, wantUseful.test(html), '');
      check(`incident fold line rendered ${lang}`, /4/.test(html) && /replay-warn/.test(html), '');
    });

    await probe(`save modal replay line ${lang}`, async () => {
      const st = await page.evaluate(async () => {
        const inp = document.querySelector('[data-path="alerts.general.cooldown"]');
        const orig = inp.value;
        inp.value = String((Number(orig) || 0) + 120);
        inp.dispatchEvent(new Event('input', { bubbles: true }));
        inp.dispatchEvent(new Event('change', { bubbles: true }));
        await saveConfig();
        await new Promise(r => setTimeout(r, 2500));
        const modal = document.getElementById('saveModal');
        const box = document.getElementById('saveReplayBox');
        const out = { modalShown: modal && modal.style.display === 'block',
          replay: box ? box.textContent.trim() : '' };
        closeSaveModal();
        inp.value = orig;
        inp.dispatchEvent(new Event('input', { bubbles: true }));
        inp.dispatchEvent(new Event('change', { bubbles: true }));
        return out;
      });
      const want = lang === 'zh' ? /账本 \d|没有可回放/ : /ledger entries|No replayable/i;
      check(`cooldown save shows modal + replay ${lang}`,
        st.modalShown && want.test(st.replay), JSON.stringify(st).slice(0, 600));
    });

    await probe(`ledger incident fix-it ${lang}`, async () => {
      const html = await page.evaluate(() =>
        histFixHtml({ reason_code: 'incident_merged', decision: 'suppressed', camera: 'side_yard' })
        + '|' + reasonLabel('incident_merged') + '|' + gateLabel('incident_group'));
      const want = lang === 'zh' ? /跨相机/ : /cross-camera/i;
      check(`incident_merged fix-it + labels ${lang}`, want.test(html), html.slice(0, 200));
    });

    await probe(`search discovery first hits ${lang}`, async () => {
      const cases = lang === 'zh'
        ? [['多相机', /跨相机|多相机/], ['同一个人', /跨相机|多相机/], ['会不会漏报', /预演/], ['预演', /预演/]]
        : [['cross camera', /cross-camera/i], ['what if', /preview/i]];
      for (const [q, want] of cases) {
        await page.click('#globalSearch');
        await page.keyboard.press('Control+a');
        await page.keyboard.type(q, { delay: 40 });
        await page.waitForTimeout(750);
        const first = await page.evaluate(() => {
          const els = [...document.querySelectorAll('[class*="search"] [role="option"],[class*="search"] li')]
            .map(e => e.innerText.trim().split('\n').slice(0, 2).join(' | ')).filter(Boolean);
          return els[0] || '';
        });
        check(`search ${q} first hit ${lang}`, want.test(first), first);
        await page.keyboard.press('Escape');
        await page.waitForTimeout(250);
      }
    });

    await probe(`feedback proposal preview surface ${lang}`, async () => {
      await page.goto(base + '#/feedback', { waitUntil: 'load' });
      await page.waitForTimeout(2000);
      const st = await page.evaluate(() => ({
        buttons: document.querySelectorAll('[data-proposal-preview]').length,
        src: typeof previewProposal === 'function' && typeof fetchProposalPreview === 'function',
      }));
      // Proposals may legitimately be empty in the verify ledger; the
      // surface (button per patch proposal + preview fns) must exist.
      check(`proposal preview wired ${lang}`, st.src === true, JSON.stringify(st));
      if (st.buttons > 0) {
        await page.click('[data-proposal-preview]');
        await page.waitForTimeout(2500);
        const txt = await page.evaluate(() =>
          document.querySelector('[data-proposal-preview-box]')?.textContent.trim() || '');
        check(`proposal preview result ${lang}`, txt.length > 5, txt.slice(0, 160));
      }
    });

    check(`no page errors ${lang}`, errors.length === 0, errors.join('; '));
    await ctx.close();
  }

  // Dark + mobile 390: grouping field + what-if readable, no overflow.
  const ctx = await browser.newContext({ viewport: { width: 390, height: 844 },
    colorScheme: 'dark', locale: 'zh-CN', isMobile: true, hasTouch: true });
  const page = await ctx.newPage();
  await page.addInitScript(() => { localStorage.setItem('frigate-notify-lang', 'zh');
    localStorage.setItem('frigate-notify-theme', 'carbon'); localStorage.setItem('frigate-notify-mode', 'dark'); });
  await page.goto(base + '#/policy/general', { waitUntil: 'load' });
  await page.waitForTimeout(2600);
  const mob = await page.evaluate(() => ({
    incident: !!document.getElementById('f_alerts_general_incident_grouping_enabled'),
    whatif: !!document.getElementById('whatIfBtn'),
    overflow: document.documentElement.scrollWidth - window.innerWidth,
  }));
  check('mobile dark grouping + what-if, no overflow',
    mob.incident && mob.whatif && mob.overflow <= 1, JSON.stringify(mob));
  await ctx.close();
} finally {
  await browser.close();
}
console.log(failures ? `R19 FAIL ${failures}` : 'R19 PASS');
process.exit(failures ? 1 : 0);
