// R15 W2 phase: delivery-retry card (default off, whole-sentence
// status, advanced fold), external heartbeat card (masked URL,
// test-only-saved, period/grace words), disconnect reminder field,
// history four delivery states, and search hits for the new cards.
// Real clicks, zh/en desktop + mobile 390 dark. Nothing is saved:
// form state lives only in this browser context (the heartbeat test
// click with no saved URL must not ping anything).
// Run by .github/workflows/webui-verify.yml after r14.mjs.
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
    await page.waitForTimeout(2600);
    await probe(`delivery card ${lang}`, async () => {
      const st = await page.evaluate(() => {
        const card = document.getElementById('deliveryRetryCard');
        if (!card) return null;
        const det = card.closest('details'); if (det) det.open = true;
        card.scrollIntoView({ block: 'center' });
        const cb = card.querySelector('[data-path="alerts.general.delivery_retry.enabled"]');
        const adv = card.querySelector('details.note-fold');
        return { checked: cb ? cb.checked : null, advOpen: adv ? adv.open : null,
          status: (document.getElementById('drStatus') || {}).textContent || '',
          text: card.innerText };
      });
      check(`delivery default off + sentence ${lang}`,
        !!st && st.checked === false && st.advOpen === false &&
          (lang === 'zh' ? /自动补推/.test(st.text) && /现在关着|待补推/.test(st.status)
                         : /resend failed/i.test(st.text) && /Off|waiting to resend/.test(st.status)) &&
          !/outbox|DLQ/i.test(st.text),
        JSON.stringify(st && st.status));
      // Advanced fold opens to the two numbers at their defaults.
      await page.click('#deliveryRetryCard details.note-fold summary');
      await page.waitForTimeout(400);
      const adv = await page.evaluate(() => ({
        age: document.querySelector('[data-path="alerts.general.delivery_retry.max_age_hours"]')?.value,
        entries: document.querySelector('[data-path="alerts.general.delivery_retry.max_entries"]')?.value }));
      check(`delivery advanced defaults ${lang}`, adv.age === '6' && adv.entries === '100', JSON.stringify(adv));
      await page.click('[data-path="alerts.general.delivery_retry.enabled"]');
      await page.waitForTimeout(600);
      const dirty = await page.evaluate(() => {
        const b = document.getElementById('saveBtn');
        return b ? { disabled: b.disabled } : null; });
      check(`delivery toggle dirties save ${lang}`, !!dirty && !dirty.disabled, JSON.stringify(dirty));
      await page.click('[data-path="alerts.general.delivery_retry.enabled"]');
      await page.waitForTimeout(600);
    });
    await probe(`heartbeat card ${lang}`, async () => {
      const st = await page.evaluate(() => {
        const card = document.getElementById('heartbeatCard');
        if (!card) return null;
        const det = card.closest('details'); if (det) det.open = true;
        card.scrollIntoView({ block: 'center' });
        const url = card.querySelector('[data-path="monitor.url"]');
        return { type: url ? url.type : null, value: url ? url.value : null,
          ph: url ? url.placeholder : '', secret: url ? !!url.dataset.secret : null,
          interval: card.querySelector('[data-path="monitor.interval"]')?.value,
          status: (document.getElementById('hbStatus') || {}).textContent || '',
          text: card.innerText };
      });
      check(`heartbeat masked + period/grace words ${lang}`,
        !!st && st.type === 'password' && st.secret === true && st.interval === '60' &&
          (lang === 'zh' ? /心跳/.test(st.text) && /宽限/.test(st.text) && /粘贴/.test(st.ph)
                         : /heartbeat/i.test(st.text) && /grace/.test(st.text) && /Paste/.test(st.ph)),
        JSON.stringify(st && { ph: st.ph, status: st.status }));
      // No saved URL in the verify config: the test button must
      // explain, never ping an unsaved/empty address.
      if (st && !st.value) {
        await page.click('#hbTestBtn');
        await page.waitForTimeout(600);
        const toast = await page.evaluate(() => document.body.innerText);
        check(`heartbeat test without saved URL explains ${lang}`,
          lang === 'zh' ? /还没填心跳地址|先保存/.test(toast) : /No heartbeat address|Save first/.test(toast), '');
      }
    });
    await probe(`disconnect reminder ${lang}`, async () => {
      const st = await page.evaluate(() => {
        const card = document.getElementById('disconnectCard');
        if (!card) return null;
        const det = card.closest('details'); if (det) det.open = true;
        card.scrollIntoView({ block: 'center' });
        const inp = card.querySelector('[data-path="alerts.general.disconnect_alerts.reminder_minutes"]');
        return { value: inp ? inp.value : null,
          status: (document.getElementById('discStatus') || {}).textContent || '',
          text: card.innerText };
      });
      check(`disconnect reminder default 0 + status ${lang}`,
        !!st && st.value === '0' && st.status.length > 4 &&
          (lang === 'zh' ? /长故障/.test(st.text) : /long outage/.test(st.text)),
        JSON.stringify(st && st.status));
    });
    await probe(`search hits ${lang}`, async () => {
      const hits = await page.evaluate(() => {
        const q = s => { const h = searchQuery(s).hits; return h.length ? h[0].id : ''; };
        return { a: q('补推'), b: q('心跳'), c: q('断联恢复'), d: q('retry'), e: q('heartbeat') };
      });
      check(`search symptom words land ${lang}`,
        hits.a === 'leaf:general:delivery' && hits.b === 'leaf:general:heartbeat' &&
          hits.c === 'leaf:general:disconnect' && hits.d === 'leaf:general:delivery' &&
          hits.e === 'leaf:general:heartbeat',
        JSON.stringify(hits));
    });
    await probe(`history four states ${lang}`, async () => {
      const out = await page.evaluate(() => {
        const mk = (code, dl) => ledgerDetailHtml({ id: 'x', kind: code ? 'redelivery' : 'alert',
          detail_code: code || '', detail_args: { provider: 'webhook', attempts: '2', reason_code: 'ttl_expired' },
          deliveries: [dl] }).replace(/<[^>]*>/g, ' ');
        return {
          sent: mk('', { provider: 'webhook', index: 0, status: 'sent', latency_ms: 300 }),
          queued: mk('', { provider: 'webhook', index: 0, status: 'failed', queued: true,
            error: 'http_503', error_category: 'http', http_status: 503,
            next_attempt_at: new Date(Date.now() + 600000).toISOString() }),
          failed: mk('', { provider: 'webhook', index: 0, status: 'failed',
            error: 'http_401', error_category: 'http', http_status: 401 }),
          expired: mk('delivery_expired', { provider: 'webhook', index: 0, status: 'failed',
            error: 'network', error_category: 'network', attempts: 5 }),
          redelivered: mk('delivery_redelivered', { provider: 'webhook', index: 0, status: 'sent', attempts: 2 }),
        };
      });
      const ok = lang === 'zh'
        ? /已送达/.test(out.sent) && /待补推/.test(out.queued) && /下次补推/.test(out.queued) &&
          /失败/.test(out.failed) && /不认这个密钥/.test(out.failed) &&
          /已过期未补推/.test(out.expired) && /补推后已送达/.test(out.redelivered)
        : /Delivered/.test(out.sent) && /Waiting to resend/.test(out.queued) && /next resend/.test(out.queued) &&
          /Failed/.test(out.failed) && /do not accept this secret/.test(out.failed) &&
          /Expired, never resent/.test(out.expired) && /Delivered after resend/.test(out.redelivered);
      check(`history four states human words ${lang}`, ok,
        JSON.stringify(out).slice(0, 300));
    });
    await probe(`i18n parity ${lang}`, async () => {
      const diff = await page.evaluate(() => {
        const pre = /^(dr\.|hb\.|disc\.|err\.cat\.|hist\.delivery|hist\.kind\.redelivery|search\.(delivery|heartbeat|disconnect))/;
        const zk = Object.keys(I18N.zh).filter(k => pre.test(k)).sort();
        const ek = Object.keys(I18N.en).filter(k => pre.test(k)).sort();
        return { z: zk.length, e: ek.length,
          onlyZ: zk.filter(k => !ek.includes(k)), onlyE: ek.filter(k => !zk.includes(k)) };
      });
      check(`r15 i18n parity ${lang}`, diff.z === diff.e && !diff.onlyZ.length && !diff.onlyE.length,
        JSON.stringify(diff));
    });
    check(`no page errors ${lang}`, errors.length === 0, errors.join('; '));
    await ctx.close();
  }

  // Mobile 390 dark: both cards reachable, no horizontal overflow.
  {
    const ctx = await browser.newContext({ viewport: { width: 390, height: 844 },
      colorScheme: 'dark', locale: 'zh-CN', isMobile: true, hasTouch: true });
    const page = await ctx.newPage();
    await page.addInitScript(() => { localStorage.setItem('frigate-notify-lang', 'zh');
      localStorage.setItem('frigate-notify-theme', 'carbon'); localStorage.setItem('frigate-notify-mode', 'dark'); });
    await page.goto(base + '#/policy/general', { waitUntil: 'load' });
    await page.waitForTimeout(2600);
    await probe('mobile cards', async () => {
      const st = await page.evaluate(() => {
        const out = {};
        for (const id of ['deliveryRetryCard', 'heartbeatCard']) {
          const el = document.getElementById(id);
          if (el) { el.scrollIntoView({ block: 'center' });
            out[id] = Math.round(el.getBoundingClientRect().width); }
        }
        out.overflow = document.documentElement.scrollWidth > 391;
        return out;
      });
      check('mobile delivery+heartbeat fit 390',
        !!st.deliveryRetryCard && !!st.heartbeatCard && !st.overflow &&
          st.deliveryRetryCard <= 390 && st.heartbeatCard <= 390,
        JSON.stringify(st));
    });
    await ctx.close();
  }
} finally {
  await browser.close();
}
console.log(failures ? `FAILURES ${failures}` : 'ALL PASS');
process.exit(failures ? 1 : 0);
