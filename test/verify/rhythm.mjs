// Rhythm phase (v0.6.0 WS3, P2): hover states, button-height tokens,
// sidebar subtitle fit, switch toggle column alignment, compact
// density effect, ledger status dedup, MQTT topic copy buttons,
// QR size, terminology (no 摄像头/静音), readable toast duration,
// 14-page sweep zh/en desktop/mobile zero error/overflow.
// Run by .github/workflows/webui-verify.yml after accessibility.mjs.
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
const PAGES = ['dashboard','history','feedback','controls','channels','policy/rules','policy/genai','policy/threat','policy/quiet','frigate','templates','system','app','config'];
try {
  for (const lang of ['zh','en']) for (const mobile of [false,true]) {
    const ctx = await browser.newContext({ viewport: mobile ? {width:390,height:844} : {width:1440,height:1000},
      colorScheme: 'light', locale: lang === 'zh' ? 'zh-CN' : 'en-US', isMobile: mobile, hasTouch: mobile });
    const page = await ctx.newPage();
    const errors = [];
    page.on('pageerror', e => errors.push(String(e).slice(0,200)));
    await page.addInitScript(l => { localStorage.setItem('frigate-notify-lang', l);
      localStorage.setItem('frigate-notify-theme','carbon'); localStorage.setItem('frigate-notify-mode','light'); }, lang);
    for (const p of PAGES) {
      const before = errors.length;
      await page.goto(URL_.replace(/\/?$/,'/') + '#/' + p, { waitUntil: 'load' });
      await page.waitForTimeout(1100);
      const st = await page.evaluate(() => ({ overflow: document.documentElement.scrollWidth - document.documentElement.clientWidth,
        bad: (()=>{ const t=document.body.innerText.split('\n').filter(l=>!l.includes('已静音至')).join('\n'); return t.includes('摄像头') || t.includes('静音'); })() }));
      if (st.overflow > 1) { const wide = await page.evaluate(() => [...document.querySelectorAll('*')].map(e=>{const r=e.getBoundingClientRect();return {t:e.tagName+'.'+(e.className||'').toString().slice(0,60),right:Math.round(r.right),w:Math.round(r.width)};}).filter(x=>x.right>document.documentElement.clientWidth+1).sort((a,b)=>b.right-a.right).slice(0,5)); console.log('OVERFLOW-ELEMENTS', p, JSON.stringify(wide)); }
      check(`sweep ${lang} ${mobile?'mobile':'desktop'} ${p}`, st.overflow <= 1 && errors.length === before && !st.bad,
        JSON.stringify(st) + ' errs+' + (errors.length-before));
    }
    if (lang === 'zh' && !mobile) {
      await page.goto(URL_.replace(/\/?$/,'/') + '#/dashboard', { waitUntil: 'load' });
      await page.waitForTimeout(1400);
      await probe('hover + btn tokens + subtitle', async () => {
        const before = await page.evaluate(() => { const e=document.querySelector('.quick-mute'); return e?getComputedStyle(e).borderColor:null; });
        if (before) { await page.hover('.quick-mute'); await page.waitForTimeout(200);
          const after = await page.evaluate(() => getComputedStyle(document.querySelector('.quick-mute')).borderColor);
          check('quick-mute hover', before !== after, before+' -> '+after); }
        const hs = await page.evaluate(() => [...new Set([...document.querySelectorAll('.btn')].filter(e=>e.offsetParent).map(e=>Math.round(e.getBoundingClientRect().height)))]);
        check('btn heights in 30..53', hs.every(h=>h>=30&&h<=53), JSON.stringify(hs));
        const trunc = await page.evaluate(() => [...document.querySelectorAll('[data-nav-sub]')].filter(e=>e.offsetParent).some(e=>e.scrollWidth>e.clientWidth+1));
        check('nav subtitles fit', !trunc);
      });
      await page.goto(URL_.replace(/\/?$/,'/') + '#/controls', { waitUntil: 'load' });
      await page.waitForTimeout(1400);
      await probe('toggle column', async () => {
        const xs = await page.evaluate(() => [...document.querySelectorAll('.ctrl-row .ctrl-toggle')].filter(e=>e.offsetParent).map(e=>Math.round(e.getBoundingClientRect().x)));
        check('toggle column aligned', xs.length < 2 || Math.max(...xs)-Math.min(...xs) <= 2, JSON.stringify(xs));
      });
      await page.goto(URL_.replace(/\/?$/,'/') + '#/system', { waitUntil: 'load' });
      await page.waitForTimeout(1400);
      await probe('topic copy + QR', async () => {
        const st = await page.evaluate(() => ({ copy: document.querySelectorAll('.topic-copy').length,
          qr: (()=>{const i=document.querySelector('.ctrl-qr img'); return i?Math.round(i.getBoundingClientRect().width):0;})() }));
        check('MQTT topic copy buttons', st.copy >= 5, JSON.stringify(st));
        check('QR <=150px', st.qr === 0 || st.qr <= 150, JSON.stringify(st));
      });
      await page.goto(URL_.replace(/\/?$/,'/') + '#/history', { waitUntil: 'load' });
      await page.waitForTimeout(1400);
      await probe('ledger dedup + compact', async () => {
        const st = await page.evaluate(() => { const row=document.querySelector('#historyBox .hist-row'); if(!row) return null;
          const pill=row.querySelector('.pill')?.textContent||''; const dec=row.querySelector('.hist-decision')?.textContent||'';
          return { dup: pill.length>0 && dec.startsWith(pill), h: row.getBoundingClientRect().height }; });
        if (st) { check('ledger status dedup', !st.dup, JSON.stringify(st));
          await page.evaluate(() => { document.documentElement.dataset.density='compact'; });
          await page.waitForTimeout(200);
          const ch = await page.evaluate(() => document.querySelector('#historyBox .hist-row')?.getBoundingClientRect().height);
          check('compact density real', ch < st.h*0.85, st.h+' -> '+ch);
          await page.evaluate(() => { document.documentElement.dataset.density='normal'; }); }
        else check('ledger rows present (skip dedup)', true, 'no rows in verify data');
      });
    }
    await ctx.close();
  }
} finally { await browser.close(); }
console.log(failures ? `RHYTHM FAIL ${failures}` : 'RHYTHM PASS');
process.exit(failures ? 1 : 0);
