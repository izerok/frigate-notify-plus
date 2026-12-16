// R18 phase: server clock/timezone visibility, ledger-bucket trend,
// summary/update-check failure states, symptom search battery,
// explicit toast kinds. Real clicks, zh/en, plus a dark mobile pass.
// Nothing is saved. Run by .github/workflows/webui-verify.yml after r17.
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
    await page.waitForTimeout(2800);

    await probe(`server clock + trend buckets API ${lang}`, async () => {
      // Trend rebuilds once the 24h summary lands; give it a moment.
      await page.waitForFunction(() => {
        const el = document.querySelector('.dash-trend');
        return el && /·/.test(el.getAttribute('aria-label') || '');
      }, null, { timeout: 8000 }).catch(() => {});
      const res = await page.evaluate(async () => {
        const status = await (await fetch('/api/v1/status')).json();
        const sum = await (await fetch('/api/v1/ledger/summary?window=24h')).json();
        const st = status.status || status;
        const buckets = sum.sent_by_hour || [];
        return {
          serverTime: st.server_time || '', tz: st.server_timezone || '',
          offset: st.server_tz_offset_minutes,
          bucketLen: buckets.length,
          bucketSum: buckets.reduce((a, b) => a + b, 0),
          sentPartial: (sum.by_decision.sent || 0) + (sum.by_decision.partial || 0),
          trendLabel: (document.querySelector('.dash-trend') || {}).getAttribute
            ? document.querySelector('.dash-trend').getAttribute('aria-label') : '',
        };
      });
      check(`server_time/timezone/offset present ${lang}`,
        !!res.serverTime && !!res.tz && typeof res.offset === 'number', JSON.stringify(res));
      check(`sent_by_hour sums to sent+partial ${lang}`,
        res.bucketLen === 24 && res.bucketSum === res.sentPartial, JSON.stringify(res));
      check(`trend label carries ledger total ${lang}`,
        res.trendLabel.includes(String(res.bucketSum)), res.trendLabel);
    });

    await probe(`server clock line on quiet + system ${lang}`, async () => {
      await page.goto(base + '#/policy/quiet', { waitUntil: 'load' });
      await page.waitForTimeout(1800);
      const quiet = await page.evaluate(() =>
        [...document.querySelectorAll('[data-server-clock]')].map(e => e.textContent).filter(Boolean));
      check(`quiet page server clock ${lang}`,
        quiet.some(tx => lang === 'zh' ? /服务器时间/.test(tx) : /server time/i.test(tx)),
        JSON.stringify(quiet));
      await page.goto(base + '#/system', { waitUntil: 'load' });
      await page.waitForTimeout(1800);
      const sys = await page.evaluate(() =>
        [...document.querySelectorAll('[data-server-clock]')].map(e => e.textContent).filter(Boolean));
      check(`system page server clock ${lang}`,
        sys.some(tx => lang === 'zh' ? /服务器时间/.test(tx) : /server time/i.test(tx)),
        JSON.stringify(sys));
    });

    await probe(`search symptom battery ${lang}`, async () => {
      const cases = lang === 'zh'
        ? [['没图', /能力/], ['时区', /静默|安静/], ['忘记密码', /密码/],
           ['断连', /断联/], ['每日总结', /总结/], ['只发严重', /威胁/], ['转码', /模板/]]
        : [['timezone', /quiet/i], ['forgot password', /password/i], ['no image', /capab/i]];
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

    await probe(`toast kind explicit ${lang}`, async () => {
      const kind = await page.evaluate(async () => {
        toast('失败 failed error — but this one succeeded', { kind: 'ok' });
        await new Promise(r => setTimeout(r, 300));
        const el = [...document.querySelectorAll('.toast-item')].pop();
        return el ? el.className : '';
      });
      check(`success wording stays ok ${lang}`, /kind-ok/.test(kind), kind);
      const muteSrc = await page.evaluate(() => doMute.toString());
      check(`mute optimistic row well-formed ${lang}`,
        muteSrc.includes("'</b></div>'") && !muteSrc.includes("'</span></div>'"), '');
    });

    await probe(`ledger summary failure state ${lang}`, async () => {
      await page.route('**/api/v1/ledger/summary**', route =>
        route.fulfill({ status: 500, contentType: 'application/json', body: '{"detail":"boom"}' }));
      await page.goto(base + '#/history', { waitUntil: 'load' });
      await page.waitForTimeout(1200);
      await page.evaluate(() => loadLedgerSummary());
      await page.waitForTimeout(600);
      const st = await page.evaluate(() => ({
        chips: (document.getElementById('ledgerChips') || {}).innerText || '',
        why: (document.getElementById('whyNotBar') || {}).innerText || '',
      }));
      const want = lang === 'zh' ? /没加载出来/ : /did not load/i;
      check(`summary error state, not empty ${lang}`,
        want.test(st.chips) && want.test(st.why), JSON.stringify(st));
      await page.unroute('**/api/v1/ledger/summary**');
    });

    await probe(`force update-check failure visible ${lang}`, async () => {
      await page.route('**/api/v1/version/check?force=1', route =>
        route.fulfill({ status: 500, contentType: 'application/json', body: '{"detail":"boom"}' }));
      await page.goto(base + '#/system', { waitUntil: 'load' });
      await page.waitForTimeout(1800);
      await page.evaluate(() => checkUpdateNow(null));
      await page.waitForTimeout(900);
      const st = await page.evaluate(() => ({
        toast: [...document.querySelectorAll('.toast-item')].map(e => e.innerText).join(' '),
        box: (document.getElementById('sysVersionBox') || {}).innerText || '',
      }));
      const want = lang === 'zh' ? /这次检查没查成/ : /This check did not get through/i;
      check(`force check failure said out loud ${lang}`,
        want.test(st.toast) || want.test(st.box), JSON.stringify(st).slice(0, 300));
      await page.unroute('**/api/v1/version/check?force=1');
    });

    check(`no page errors ${lang}`, errors.length === 0, errors.join('; '));
    await ctx.close();
  }

  // Dark + mobile 390: clock line readable, no horizontal overflow.
  const ctx = await browser.newContext({ viewport: { width: 390, height: 844 },
    colorScheme: 'dark', locale: 'zh-CN', isMobile: true, hasTouch: true });
  const page = await ctx.newPage();
  await page.addInitScript(() => { localStorage.setItem('frigate-notify-lang', 'zh');
    localStorage.setItem('frigate-notify-theme', 'carbon'); localStorage.setItem('frigate-notify-mode', 'dark'); });
  await page.goto(base + '#/policy/quiet', { waitUntil: 'load' });
  await page.waitForTimeout(2200);
  const mob = await page.evaluate(() => ({
    clock: [...document.querySelectorAll('[data-server-clock]')].map(e => e.textContent).filter(Boolean),
    overflow: document.documentElement.scrollWidth - window.innerWidth,
  }));
  check('mobile dark quiet clock + no overflow',
    mob.clock.some(tx => /服务器时间/.test(tx)) && mob.overflow <= 1, JSON.stringify(mob));
  await ctx.close();
} finally {
  await browser.close();
}
console.log(failures ? `R18 FAIL ${failures}` : 'R18 PASS');
process.exit(failures ? 1 : 0);
