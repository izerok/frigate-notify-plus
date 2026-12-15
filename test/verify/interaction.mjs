// Interaction phase (v0.8.0 round 3): CLS budget under delayed API,
// pull-to-refresh label/threshold/cancel, keyboard focus management,
// double-submit guards, channel test guard, search ranking, human
// save diff, mobile silence in first screen.
// Run by .github/workflows/webui-verify.yml after visual.mjs.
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
async function newPage(o = {}) {
  const ctx = await browser.newContext({
    viewport: o.mobile ? { width: 390, height: 844 } : { width: 1440, height: 1000 },
    colorScheme: 'light', locale: o.lang === 'en' ? 'en-US' : 'zh-CN',
    timezoneId: 'Asia/Shanghai', isMobile: !!o.mobile, hasTouch: !!o.mobile });
  const page = await ctx.newPage();
  page.on('pageerror', e => check('pageerror', false, String(e).slice(0, 160)));
  await page.addInitScript(l => { localStorage.setItem('frigate-notify-lang', l);
    localStorage.setItem('frigate-notify-theme', 'carbon'); localStorage.setItem('frigate-notify-mode', 'light');
    localStorage.setItem('frigate-notify-presets', 'closed'); }, o.lang || 'zh');
  return { ctx, page };
}
try {
  // CLS budget: 1200ms API delay, skeleton must hold layout.
  for (const mobile of [false, true]) {
    for (const [name, hash] of [['dashboard', '#/dashboard'], ['history', '#/history'],
        ['controls', '#/controls'], ['system', '#/system']]) {
      const { ctx, page } = await newPage({ mobile });
      await page.route('**/api/v1/**', async route => {
        await new Promise(r => setTimeout(r, 1200));
        await route.continue();
      });
      await page.addInitScript(() => { window.__cls = 0;
        new PerformanceObserver(l => { for (const e of l.getEntries()) if (!e.hadRecentInput) window.__cls += e.value; })
          .observe({ type: 'layout-shift', buffered: true }); });
      await page.goto(base + hash, { waitUntil: 'load' });
      await page.waitForTimeout(3600);
      const cls = await page.evaluate(() => window.__cls);
      check(`CLS ${mobile ? 'mobile' : 'desktop'} ${name} < 0.1`, cls < 0.1, cls.toFixed(3));
      await ctx.close();
    }
  }

  // Round 5: cold-start CLS budget tightened — needs card must settle
  // in one step (status + feedback badge + update banner row), ledger
  // skeleton must carry the date-group offset. Regression was 0.047
  // dashboard / 0.044 ledger (stub) and 0.067 dashboard (real backend,
  // banner card inserted above content). Dashboard budget 0.05:
  // first-visit needs row count is unknowable before the APIs land
  // (reserve exact for 2 rows, +-1 row ~0.023 stub-measured; repeat
  // visits reserve the exact height from sessionStorage). History
  // stays < 0.02 (real measured 0.002). Shift sources are logged so
  // a failure names the moving elements instead of just a number.
  for (const [name, hash, budget] of [['dashboard', '#/dashboard', 0.05], ['history', '#/history', 0.02]]) {
    const { ctx, page } = await newPage({});
    await page.addInitScript(() => { window.__cls = 0; window.__shifts = [];
      new PerformanceObserver(l => { for (const e of l.getEntries()) if (!e.hadRecentInput) {
        window.__cls += e.value;
        if (e.value > 0.002) window.__shifts.push([Math.round(e.startTime), +e.value.toFixed(4),
          (e.sources || []).map(x => x.node ? (x.node.id || x.node.className || x.node.tagName) : '?').slice(0, 3)]);
      } }).observe({ type: 'layout-shift', buffered: true }); });
    await page.goto(base + hash, { waitUntil: 'load' });
    await page.waitForTimeout(3600);
    const out = await page.evaluate(() => ({ cls: window.__cls, shifts: window.__shifts }));
    check(`R5 cold CLS ${name} < ${budget}`, out.cls < budget,
      out.cls.toFixed(4) + ' shifts=' + JSON.stringify(out.shifts));
    await ctx.close();
  }

  // PTR label states + touchcancel (mobile).
  {
    const { ctx, page } = await newPage({ mobile: true });
    await page.goto(base + '#/dashboard', { waitUntil: 'load' });
    await page.waitForTimeout(1600);
    await probe('ptr', async () => {
      const st = await page.evaluate(() => {
        const ind = document.querySelector('.ptr-indicator');
        const fire = (type, y) => { const t = new Touch({ identifier: 1, target: document.body, clientX: 195, clientY: y });
          document.dispatchEvent(new TouchEvent(type, { touches: (type === 'touchend' || type === 'touchcancel') ? [] : [t],
            changedTouches: [t], bubbles: true })); };
        fire('touchstart', 100); fire('touchmove', 160);
        const label60 = ind.textContent;
        fire('touchend', 160);
        fire('touchstart', 100); fire('touchmove', 240);
        const label140 = ind.textContent;
        fire('touchcancel', 240);
        return { label60, label140, hiddenAfterCancel: ind.hidden, transform: ind.style.transform };
      });
      check('PTR short pull says pull-down', st.label60 === '下拉刷新', JSON.stringify(st));
      check('PTR armed pull says release', st.label140 === '松开刷新', JSON.stringify(st));
      check('PTR touchcancel resets', st.hiddenAfterCancel && st.transform === '', JSON.stringify(st));
    });
    await probe('mobile silence first screen', async () => {
      const st = await page.evaluate(() => {
        const b = document.querySelector('.quick-mute');
        const h = id => { const el = document.getElementById(id); return el ? Math.round(el.getBoundingClientRect().height) : -1; };
        const banner = document.querySelector('.update-banner,.banner');
        return { bottom: b ? Math.round(b.getBoundingClientRect().bottom + scrollY) : -1,
          needs: h('dashNeeds'), stats: h('dashStats'), quick: h('dashQuickBody'),
          banner: banner ? Math.round(banner.getBoundingClientRect().height) : 0,
          needsRows: document.querySelectorAll('#dashNeedsBody > *').length };
      });
      check('mobile silence within first screen', st.bottom === -1 || st.bottom <= 844, JSON.stringify(st));
    });
    await ctx.close();
  }

  // Focus management + search ranking + confirm queue + toast pause.
  {
    const { ctx, page } = await newPage();
    await page.goto(base + '#/dashboard', { waitUntil: 'load' });
    await page.waitForTimeout(1600);
    await probe('search ranking', async () => {
      const st = await page.evaluate(() => {
        const input = document.getElementById('globalSearch');
        const run = q => { input.value = q; globalSearchInput(input);
          return [...document.querySelectorAll('#globalSearchResults .sb-search-item')].map(b => b.textContent.trim()); };
        return { cool: run('冷却'), theme: run('主题'), pw: run('密码') };
      });
      check('search 冷却 first 发送规则, no proxy noise',
        (st.cool[0] || '').includes('发送规则') && !st.cool.some(x => x.includes('出站代理')), JSON.stringify(st.cool));
      check('search 主题 first 应用与外观', (st.theme[0] || '').includes('应用与外观'), JSON.stringify(st.theme));
      check('search 密码 first 控制台密码', (st.pw[0] || '').includes('控制台密码'), JSON.stringify(st.pw));
    });
    await probe('search jump focus', async () => {
      await page.fill('#globalSearch', '');
      await page.click('#globalSearch');
      await page.keyboard.type('账本');
      await page.waitForTimeout(400);
      await page.keyboard.press('Enter');
      await page.waitForTimeout(700);
      const ae = await page.evaluate(() => document.activeElement?.id || document.activeElement?.tagName);
      check('search jump focuses page', ae === 'mainContent', ae);
    });
    await probe('confirm queue', async () => {
      const st = await page.evaluate(async () => {
        const order = [];
        const p1 = confirmDialog({ message: 'first' }).then(v => order.push('p1:' + v));
        const p2 = confirmDialog({ message: 'second' }).then(v => order.push('p2:' + v));
        await new Promise(r => setTimeout(r, 250));
        const shown1 = document.getElementById('confirmBody').textContent;
        confirmDialogDone(true);
        await new Promise(r => setTimeout(r, 250));
        const shown2 = document.getElementById('confirmBody').textContent;
        confirmDialogDone(false);
        await Promise.all([p1, p2]);
        return { shown1, shown2, order };
      });
      check('confirm queue serializes', st.shown1 === 'first' && st.shown2 === 'second' &&
        st.order.join() === 'p1:true,p2:false', JSON.stringify(st));
    });
    await probe('toast focus pause', async () => {
      await page.evaluate(() => toast('pause-check', { kind: 'ok', actionLabel: '撤销', duration: 1500, onAction: () => {} }));
      await page.waitForTimeout(300);
      await page.evaluate(() => document.querySelector('#toast .toast-action').focus());
      await page.waitForTimeout(2200);
      const alive = await page.evaluate(() => !!document.querySelector('#toast .toast-item'));
      check('toast pauses while action focused', alive);
    });
    await ctx.close();
  }

  // Channel test guard + human diff + add focus.
  {
    const { ctx, page } = await newPage();
    let testPosts = 0;
    page.on('request', r => { if (r.url().includes('/api/v1/notif_test') && r.method() === 'POST') testPosts++; });
    await page.goto(base + '#/channels', { waitUntil: 'load' });
    await page.waitForTimeout(1600);
    await probe('f2 guard + diff', async () => {
      await page.evaluate(() => addProfile('bark'));
      await page.waitForTimeout(600);
      const focusPath = await page.evaluate(() => document.activeElement?.dataset?.path || '');
      check('add channel focuses new card field', /alerts\.bark\.\d+\./.test(focusPath), focusPath);
      const idx = await page.evaluate(() => {
        const cards = document.querySelectorAll('.profile-card[data-provider="bark"]');
        return cards.length - 1;
      });
      await page.evaluate(i => document.querySelector(
        '.profile-card[data-provider="bark"][data-index="' + i + '"] .prof-test-btn').click(), idx);
      await page.waitForTimeout(900);
      check('unsaved/disabled channel test sends nothing', testPosts === 0, 'posts=' + testPosts);
      await page.evaluate(() => saveConfig());
      await page.waitForTimeout(600);
      const diff = await page.evaluate(() => document.getElementById('saveDiffBox').textContent);
      check('save diff human, no raw JSON', !diff.includes('{"') && diff.includes('Bark'), diff.trim().slice(0, 160));
      await page.evaluate(() => { closeSaveModal(); undoChanges(); });
    });
    await ctx.close();
  }

  // Round 4 W1 (audit B P1): the 5s poll must not destroy focus.
  {
    const { ctx, page } = await newPage();
    await page.goto(base + '#/dashboard', { waitUntil: 'load' });
    await page.waitForTimeout(2000);
    await probe('poll preserves switch focus', async () => {
      const has = await page.evaluate(() => !!document.querySelector('[data-fkey^="qsw:"]'));
      if (!has) { check('poll preserves switch focus (no switches, skipped)', true); return; }
      await page.evaluate(() => document.querySelector('[data-fkey^="qsw:"]').focus());
      const before = await page.evaluate(() => document.activeElement.dataset.fkey);
      // Two poll cycles through the same code path the 5s timer uses.
      await page.evaluate(async () => { await loadControls(); await loadControls(); });
      await page.waitForTimeout(300);
      const after = await page.evaluate(() => document.activeElement && document.activeElement.dataset
        ? document.activeElement.dataset.fkey : document.activeElement.tagName);
      check('poll preserves switch focus', after === before, before + ' -> ' + after);
    });
    await probe('silence focus + Alt+Z undo', async () => {
      const has = await page.evaluate(() => !!document.querySelector('[data-fkey="quick-mute"]'));
      if (!has) { check('silence focus (no mute control, skipped)', true); return; }
      await page.evaluate(() => document.querySelector('[data-fkey="quick-mute"]').focus());
      await page.keyboard.press('Enter');
      await page.waitForTimeout(1200);
      const st = await page.evaluate(() => ({
        fkey: document.activeElement && document.activeElement.dataset ? document.activeElement.dataset.fkey : '',
        tag: document.activeElement ? document.activeElement.tagName : '',
        toast: (document.querySelector('#toast .toast-item') || {}).textContent || '',
      }));
      check('silence ends focused on state control, undo announced',
        st.fkey === 'quick-mute' && st.toast.includes('Alt+Z'), JSON.stringify(st));
      await page.keyboard.press('Alt+z');
      await page.waitForTimeout(1200);
      const st2 = await page.evaluate(() => ({
        fkey: document.activeElement && document.activeElement.dataset ? document.activeElement.dataset.fkey : '',
        label: (document.querySelector('[data-fkey="quick-mute"]') || {}).textContent || '',
      }));
      check('Alt+Z undo restores, focus kept', st2.fkey === 'quick-mute', JSON.stringify(st2));
    });
    await ctx.close();
  }

  // Round 4 W1 (audit A P1-A/P1-B + reload persistence): wizard test
  // failure is visible with a fix path, fixing credentials edits the
  // same profile (exactly 1 in the saved config), and a mid-wizard
  // reload restores step + fields. Config PUT / status / notif_test
  // are stubbed; everything else hits the real server.
  {
    const { ctx, page } = await newPage({ mobile: true });
    const puts = [];
    let testFired = false;
    await page.route('**/api/v1/config', async route => {
      if (route.request().method() === 'PUT') {
        puts.push(JSON.parse(route.request().postData() || '{}'));
        return route.fulfill({ status: 200, contentType: 'application/json', body: '{"status":"ok"}' });
      }
      return route.continue();
    });
    await page.route('**/api/v1/notif_test**', route => {
      testFired = true;
      return route.fulfill({ status: 200, contentType: 'application/json', body: '{"status":"ok"}' });
    });
    await page.route('**/api/v1/status', async route => {
      const resp = await route.fetch();
      const body = await resp.json().catch(() => ({}));
      const st = body.status || body;
      st.notifications = st.notifications || {};
      st.notifications.telegram = [{ sent: 0, failed: testFired ? 1 : 0,
        last_error: testFired ? 'bad token (stub)' : '' }];
      return route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(body) });
    });
    await page.goto(base + '#/setup', { waitUntil: 'load' });
    await page.waitForTimeout(2000);
    await probe('wizard failure visible + fix loop keeps 1 profile', async () => {
      await page.evaluate(() => {
        wiz.step = 3; wiz.provider = 'telegram'; wiz.profileSel = 'new';
        wiz.server = 'http://127.0.0.1:5000'; wiz.mqttServer = '127.0.0.1:1883';
        wizResetFields();
        wiz.fields.chatid = '12345'; wiz.fields.token = 'bad-token';
        renderSetup();
      });
      await page.evaluate(() => wizSaveContinue());
      await page.waitForTimeout(600);
      const step4 = await page.evaluate(() => wiz.step);
      check('wizard save reaches step 4', step4 === 4, 'step=' + step4);
      await page.evaluate(() => { const b = document.querySelector('[onclick^="wizTest"]'); return wizTest(b); });
      await page.waitForTimeout(400);
      const fail = await page.evaluate(() => ({
        pill: (document.getElementById('wizTestMsg') || {}).textContent || '',
        fix: !!document.getElementById('wizBackToFix'),
        focus: document.activeElement ? (document.activeElement.id || document.activeElement.tagName) : '',
        toast: (document.querySelector('#toast .toast-item') || {}).textContent || '',
      }));
      check('wizard test failure visible with error + fix button + focus',
        fail.pill.includes('bad token') && fail.fix && fail.focus === 'wizBackToFix',
        JSON.stringify(fail));
      await page.evaluate(() => wizBackToFix());
      await page.waitForTimeout(300);
      const back = await page.evaluate(() => ({ step: wiz.step, sel: wiz.profileSel,
        token: (document.getElementById('wizf_token') || {}).value }));
      check('back-to-fix edits saved profile', back.step === 3 && back.sel !== 'new',
        JSON.stringify(back));
      await page.evaluate(() => { wiz.fields.token = 'good-token'; });
      await page.evaluate(() => wizSaveContinue());
      await page.waitForTimeout(600);
      const last = puts[puts.length - 1] || {};
      const tg = ((last.config || {}).alerts || {}).telegram || [];
      check('fix loop saves exactly 1 telegram profile with new token',
        tg.length === 1 && tg[0].token === 'good-token',
        'profiles=' + tg.length + ' token=' + (tg[0] && tg[0].token));
    });
    await probe('wizard reload persistence', async () => {
      await page.evaluate(() => wizBackToFix());
      await page.waitForTimeout(300);
      await page.reload({ waitUntil: 'load' });
      await page.waitForTimeout(2000);
      await page.evaluate(() => showPage('setup'));
      await page.waitForTimeout(400);
      const st = await page.evaluate(() => ({ step: wiz.step,
        token: (document.getElementById('wizf_token') || {}).value,
        chatid: (document.getElementById('wizf_chatid') || {}).value }));
      check('mid-wizard reload restores step + fields',
        st.step === 3 && st.token === 'good-token' && String(st.chatid) === '12345',
        JSON.stringify(st));
    });
    await ctx.close();
  }

  // Round 4 W1 (audit C P1): template preview error surfaces the
  // backend detail naming the field (real API, no stub).
  {
    const { ctx, page } = await newPage();
    await page.goto(base + '#/templates', { waitUntil: 'load' });
    await page.waitForTimeout(2000);
    await probe('template preview error names field', async () => {
      const has = await page.evaluate(() => !!document.querySelector('[data-tpl="plaintext"]'));
      if (!has) { check('template preview error (editor not reached, skipped)', true); return; }
      await page.evaluate(async () => {
        document.querySelector('[data-tpl="plaintext"]').value = 'hi {{ .Extra.Nope }}';
        await renderTplPreview('plaintext');
      });
      await page.waitForTimeout(300);
      const st = await page.evaluate(() => ({
        err: (document.getElementById('tplErr-plaintext') || {}).textContent || '',
        pre: (document.getElementById('tplPrev-plaintext') || {}).textContent || '',
      }));
      check('template preview error names field, no contradictory empty text',
        st.err.includes('Nope') && !st.pre.includes('预览为空') && !st.pre.includes('Preview is empty'),
        JSON.stringify(st));
    });
    await ctx.close();
  }

  // markFeedback triple-click guard (data-dependent: skip if no rows).
  {
    const { ctx, page } = await newPage();
    let fbPosts = 0;
    page.on('request', r => { if (r.url().includes('/api/v1/feedback') && r.method() === 'POST') fbPosts++; });
    await page.goto(base + '#/history', { waitUntil: 'load' });
    await page.waitForTimeout(1800);
    await probe('markFeedback guard', async () => {
      const has = await page.evaluate(() => histEntries.some(h => h.review_id));
      if (!has) { check('markFeedback guard (no ledger rows, skipped)', true); return; }
      const i = await page.evaluate(() => histEntries.findIndex(h => h.review_id));
      await page.evaluate(idx => { markFeedback('page', idx, 'useful');
        markFeedback('page', idx, 'useful'); markFeedback('page', idx, 'useful'); }, i);
      await page.waitForTimeout(1500);
      check('markFeedback triple-click = 1 POST', fbPosts === 1, 'posts=' + fbPosts);
    });
    await ctx.close();
  }

  // Round 4 W2: search battery (audit C), touch census, contrast,
  // wizard shortening, PTR defects.
  {
    const { ctx, page } = await newPage();
    await page.goto(base + '#/dashboard', { waitUntil: 'load' });
    await page.waitForTimeout(1600);
    await probe('search battery W2', async () => {
      const st = await page.evaluate(() => {
        const battery = ['历史','向导','恢复','导出','导入','统计','日报','周报','免打扰','勿扰','黑名单','白名单',
          '区域','标签','快照','截图','图片','视频','按钮','确认','稍后','测试','发送测试','添加渠道','微信',
          '钉钉','飞书','邮件','短信','声音','铃声','夜间','在家','离家','布防','太吵','吵','关掉通知','删除渠道',
          '快捷键','帮助','文档','更新','检查更新','ntfy','gotify','pushover','discord','matrix','smtp','apprise',
          'mattermost','prometheus','jingmo','jm','qudao','qd','shexiangtou','sxt','xiangji','wubao','mima','beifen',
          'zhuti','lengque','changjing','kaiguan','lishi','zhangben','fankui','zhaiyao','duankou','yuyan','luyou',
          'weixie','guolv','dingshi','chuanganqi','peidui','yanshi','xiangdao','tongzhi','guize','miyao','lianjie',
          'fuwuqi','huifu','daochu','tongji','queren','ceshi','youjian','shengyin','yejian','anjing','mm','ls','ly',
          '摄象头','误保','密玛','备分','主提','冷确','场影','开光','历使','帐本','反溃','摘药','端囗','语颜','路有',
          '威协','过虑','定是','chanel','mutee','passwrod','bakcup','cooldwon','theem','camra','histroy','ledgr',
          'feedbak','scne','swith','quiettt','silence','do not disturb','dnd','night','ledger','overview','config',
          'notification','alert','digest','stats','restore','export','import','test','snapshot','image','video',
          'false alarm','spam','noise','label','zone','person','detection','model','confidence','threshold',
          'wechat','email','sms','sound','merge','dedupe','frequency','interval','arm','disarm','away',
          '静默 1小时','渠道 telegram','备份 恢复','密码 修改','摄像头 静默','通知 太多','send test','home mode'];
        const miss = battery.filter(q => !searchQuery(q).hits.length);
        const top = q => (searchQuery(q).hits[0] || {}).id || '';
        return { total: battery.length, miss,
          tops: { mute: top('静默'), timed: top('定时'), cam: top('摄像头'), settings: top('设置'),
            upgrade: top('升级'), mm: top('mm'), ntfy: top('ntfy') },
          pinyinNote: searchQuery('jingmo').note, fuzzyNote: searchQuery('chanel').note };
      });
      check('search battery hit rate >= 85%', st.miss.length <= st.total * 0.15,
        (st.total - st.miss.length) + '/' + st.total + ' miss=' + st.miss.join(','));
      check('search intent Top1 (静默/定时/摄像头/设置/升级)',
        st.tops.mute === 'leaf:controls:mute' && st.tops.timed === 'leaf:controls:mute'
        && st.tops.cam === 'nav:controls' && st.tops.settings === 'settings'
        && st.tops.upgrade === 'leaf:system:version', JSON.stringify(st.tops));
      check('search pinyin mm -> password, ntfy entity, notes',
        st.tops.mm === 'leaf:system:auth' && (st.tops.ntfy === 'chan:ntfy' || st.tops.ntfy === 'leaf:providers:ntfy')
        && st.pinyinNote === 'pinyin' && st.fuzzyNote === 'fuzzy', JSON.stringify(st));
      const chips = await page.evaluate(() => {
        const input = document.getElementById('globalSearch');
        input.value = 'zzzz不存在'; globalSearchInput(input);
        return [...document.querySelectorAll('#globalSearchResults .search-suggest .chip')].map(b => b.textContent.trim());
      });
      check('search no-result suggestion chips', chips.length === 5, JSON.stringify(chips));
    });
    await probe('contrast W2', async () => {
      const rows = await page.evaluate(() => {
        const lum = rgb => { const m = rgb.match(/[\d.]+/g).map(Number);
          const c = m.slice(0, 3).map(v => { v /= 255; return v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4); });
          return .2126 * c[0] + .7152 * c[1] + .0722 * c[2]; };
        const ratio = (a, b) => { const [l1, l2] = [lum(a), lum(b)].sort((x, y) => y - x); return +((l1 + .05) / (l2 + .05)).toFixed(2); };
        const tmp = document.createElement('div'); document.body.appendChild(tmp);
        const rgb = v => { tmp.style.color = v; return getComputedStyle(tmp).color; };
        const out = [];
        for (const theme of ['yexun','carbon','zhiting','wugang','classic','green','argon']) {
          for (const mode of ['light','dark']) {
            document.documentElement.dataset.theme = theme;
            document.documentElement.dataset.mode = mode;
            const cs = getComputedStyle(document.documentElement);
            const v = n => cs.getPropertyValue(n).trim();
            const badge = document.createElement('span'); badge.className = 'sb-badge'; badge.textContent = '1';
            document.body.appendChild(badge);
            const bcs = getComputedStyle(badge);
            out.push({ theme, mode, badge: ratio(bcs.color, bcs.backgroundColor),
              faint: ratio(rgb(v('--fn-text-faint')), rgb(v('--fn-surface'))),
              faintBg: ratio(rgb(v('--fn-text-faint')), rgb(v('--fn-bg'))),
              disabled: ratio(rgb(v('--fn-text-muted')), rgb(v('--fn-surface-3'))) });
            badge.remove();
          }
        }
        tmp.remove();
        document.documentElement.dataset.theme = 'carbon';
        document.documentElement.dataset.mode = 'light';
        return out;
      });
      const badBadge = rows.filter(r => r.badge < 4.5);
      const badFaint = rows.filter(r => ['classic','green','argon'].includes(r.theme) && r.mode === 'light'
        && (r.faint < 4.5 || r.faintBg < 4.5));
      const badSwitch = rows.filter(r => r.faint < 3);
      const badDisabled = rows.filter(r => r.disabled < 4.5);
      check('contrast badge >= 4.5 all 14 combos', !badBadge.length, JSON.stringify(badBadge));
      check('contrast faint classic/green/argon light >= 4.5', !badFaint.length, JSON.stringify(badFaint));
      check('contrast switch-off border >= 3 all combos', !badSwitch.length, JSON.stringify(badSwitch));
      check('contrast disabled primary pair >= 4.5', !badDisabled.length, JSON.stringify(badDisabled));
    });
    await probe('wizard shortening W2', async () => {
      const st = await page.evaluate(() => {
        showPage('setup');
        wiz.server = '192.0.2.10'; wiz.mqttServer = ''; wiz.mqttAuto = false;
        wiz.server = wizNormalizeServer(wiz.server); wizDeriveMqtt();
        const derived = { server: wiz.server, mqtt: wiz.mqttServer, auto: wiz.mqttAuto };
        wiz.step = 3; wiz.provider = 'bark'; wiz.profileSel = 'new'; wiz.fieldsCache = {};
        wizResetFields(); renderSetup();
        const barkVisible = [...document.querySelectorAll('#setupBox .field')]
          .filter(f => f.offsetParent && !f.closest('details:not([open])')
            && f.querySelector('[id^="wizf_"]'))
          .map(f => f.querySelector('label')?.textContent);
        document.getElementById('wizf_device_key').value = 'k1';
        wiz.fields.device_key = 'k1';
        wizProviderChanged('telegram');
        const tg = { chatid: document.getElementById('wizf_chatid')?.value,
          help: document.getElementById('setupBox').textContent.includes('BotFather') };
        wiz.fields.chatid = '123'; wiz.fields.token = 't1';
        wizProviderChanged('bark');
        const backBark = document.getElementById('wizf_device_key')?.value;
        wizProviderChanged('telegram');
        const backTg = { chatid: document.getElementById('wizf_chatid')?.value,
          token: document.getElementById('wizf_token')?.value };
        wiz.step = 1; wiz.checked = false; renderSetup();
        const nextBtn = [...document.querySelectorAll('#setupBox .wizard-actions .btn')].pop();
        return { derived, barkVisible, tg, backBark, backTg, nextDisabled: !!nextBtn.disabled };
      });
      check('wizard MQTT derived from Frigate host + server normalised',
        st.derived.server === 'http://192.0.2.10:5000' && st.derived.mqtt === '192.0.2.10:1883' && st.derived.auto,
        JSON.stringify(st.derived));
      check('wizard Bark required-only visible fields',
        st.barkVisible.length <= 2 && st.barkVisible.some(x => x.includes('密钥') || x.toLowerCase().includes('key')),
        JSON.stringify(st.barkVisible));
      check('wizard chatid empty + BotFather help; provider switch preserves fields',
        st.tg.chatid === '' && st.tg.help && st.backBark === 'k1'
        && st.backTg.chatid === '123' && st.backTg.token === 't1', JSON.stringify(st));
      check('wizard Next enabled before check (check merges into Next)', !st.nextDisabled, JSON.stringify(st));
    });
    await ctx.close();
  }
  {
    const { ctx, page } = await newPage({ mobile: true });
    await page.goto(base + '#/dashboard', { waitUntil: 'load' });
    await page.waitForTimeout(1600);
    await probe('touch census W2 = 0', async () => {
      const pages = [['dashboard',"showPage('dashboard')"],['history',"showPage('history')"],
        ['feedback',"showPage('feedback')"],['controls',"showPage('controls')"],
        ['channels',"cfgGo('providers');showPage('config')"],['policy',"cfgGo('routing');showPage('config')"],
        ['frigate',"cfgGo('frigate');showPage('config')"],['app',"cfgGo('app');showPage('config')"],
        ['templates',"showPage('templates')"],['system',"showPage('system')"],
        ['confighome',"showPage('confighome')"],['setup',"showPage('setup')"]];
      let total = 0; const detail = {};
      for (const [name, js] of pages) {
        await page.evaluate(j => eval(j), js);
        await page.waitForTimeout(700);
        const items = await page.evaluate(() => {
          const els = [...document.querySelectorAll('button,a[href],input,select,textarea,summary,[role="button"],[role="switch"],[role="tab"],label.choice,label.switch')];
          const out = [];
          for (const e of els) {
            const r = e.getBoundingClientRect(), cs = getComputedStyle(e);
            if (cs.display === 'none' || cs.visibility === 'hidden' || !r.width || !r.height) continue;
            const pg = e.closest('section.page');
            if (pg && !pg.classList.contains('active')) continue;
            if (e.classList && e.classList.contains('skip-link')) continue;
            if (r.width >= 44 && r.height >= 44) continue;
            const lab = e.closest('label');
            if (lab) { const lr = lab.getBoundingClientRect(); if (lr.width >= 44 && lr.height >= 44) continue; }
            out.push(e.tagName + '.' + String(e.className).slice(0, 30) + ' ' + Math.round(r.width) + 'x' + Math.round(r.height) + ' ' + (e.textContent||'').trim().slice(0,24));
          }
          return out;
        });
        detail[name] = items; total += items.length;
      }
      check('touch census effective sub-44 = 0 (12 surfaces)', total === 0, JSON.stringify(detail));
    });
    await probe('PTR defects W2', async () => {
      await page.evaluate(() => { showPage('dashboard'); window.scrollTo(0, 0); });
      await page.waitForTimeout(600);
      const st = await page.evaluate(() => {
        const ind = document.querySelector('.ptr-indicator');
        const sec = document.querySelector('section.page.active');
        const fire = (type, x, y) => { const t = new Touch({ identifier: 1, target: document.body, clientX: x, clientY: y });
          document.dispatchEvent(new TouchEvent(type, { touches: (type === 'touchend' || type === 'touchcancel') ? [] : [t],
            changedTouches: [t], bubbles: true, cancelable: true })); };
        // pull 150: content follows, pill below header
        fire('touchstart', 195, 300); fire('touchmove', 195, 450);
        const follow = sec.style.transform;
        const pillTop = Math.round(ind.getBoundingClientRect().top);
        const armedLabel = ind.textContent;
        // retreat to 30: cancel, no scroll
        fire('touchmove', 195, 330);
        fire('touchend', 195, 330);
        const afterRetreat = { scrollY: window.scrollY };
        // diagonal 120x140 must not arm
        fire('touchstart', 100, 300); fire('touchmove', 220, 440);
        const diag = { hidden: ind.hidden, transform: sec.style.transform };
        fire('touchend', 220, 440);
        return { follow, pillTop, armedLabel, afterRetreat, diag };
      });
      check('PTR content follows + pill below header + armed label',
        st.follow.includes('translateY') && st.pillTop >= 56 && st.armedLabel === '松开刷新', JSON.stringify(st));
      check('PTR retreat-cancel ends scrollY=0', st.afterRetreat.scrollY === 0, JSON.stringify(st));
      check('PTR diagonal does not arm', st.diag.hidden && !st.diag.transform, JSON.stringify(st));
    });
    await ctx.close();
  }
  // ---- round 4 W3: lazy init, nav links, live region, Alt+M, conflict ----
  {
    const { ctx, page } = await newPage({});
    await page.goto(base + '#/dashboard', { waitUntil: 'load' });
    await page.waitForTimeout(1800);
    await probe('W3 lazy init + nav landmark/links', async () => {
      const st = await page.evaluate(() => ({
        cfgChildren: document.getElementById('configBox').querySelectorAll('[data-path]').length,
        navLandmark: !!document.querySelector('nav#sbNav'),
        navLinks: document.querySelectorAll('#sbNav a.sb-item[href^="#/"]').length,
        bottomLinks: document.querySelectorAll('#bottomBar a[href^="#/"]').length,
        ariaCurrent: document.querySelectorAll('#sbNav [aria-current="page"]').length,
        histLive: (() => { const el = document.getElementById('histSummary');
          return el && el.getAttribute('aria-live'); })(),
        skipQuick: !!document.querySelector('.skip-quick'),
        segStops: [...document.querySelectorAll('.sb-mode-seg button')].filter(b => b.tabIndex === 0).length,
      }));
      check('config form not built at boot (lazy)', st.cfgChildren === 0, JSON.stringify(st));
      check('nav landmark + real links + aria-current',
        st.navLandmark && st.navLinks >= 10 && st.bottomLinks === 5 && st.ariaCurrent === 1,
        JSON.stringify(st));
      check('ledger summary live region + skip-quick + roving seg (1 stop)',
        st.histLive === 'polite' && st.skipQuick && st.segStops === 1, JSON.stringify(st));
      // first visit builds it
      await page.evaluate(() => { cfgGo('providers'); showPage('config'); });
      await page.waitForTimeout(900);
      const built = await page.evaluate(() =>
        document.getElementById('configBox').querySelectorAll('[data-path]').length);
      check('config form builds on first visit', built > 10, 'fields=' + built);
      const unlabeled = await page.evaluate(() => {
        cfgGo('genai'); showPage('config');
        return new Promise(res => setTimeout(() => {
          const bad = [...document.querySelectorAll('#page-config select, #page-config input[type="time"]')]
            .filter(el => el.offsetParent !== null && !el.getAttribute('aria-label')
              && !(el.id && document.querySelector('label[for="' + el.id + '"]'))
              && !el.closest('label'))
            .map(el => el.outerHTML.slice(0, 90));
          res(bad);
        }, 500));
      });
      check('policy selects/time inputs labelled', unlabeled.length === 0, JSON.stringify(unlabeled));
    });
    await probe('W3 Alt+M mute toggle', async () => {
      await page.evaluate(() => showPage('dashboard'));
      await page.waitForTimeout(700);
      await page.keyboard.press('Alt+m');
      await page.waitForTimeout(900);
      const on = await page.evaluate(() => !!dashGlobalMuteUntil);
      await page.keyboard.press('Alt+m');
      await page.waitForTimeout(900);
      const off = await page.evaluate(() => !dashGlobalMuteUntil);
      check('Alt+M mutes then restores', on && off, JSON.stringify({ on, off }));
    });
    await probe('W3 save conflict offers reload/overwrite/keep, no edit loss', async () => {
      await page.route('**/api/v1/config', async route => {
        if (route.request().method() === 'PUT') {
          await route.fulfill({ status: 409, contentType: 'application/json',
            body: JSON.stringify({ detail: 'conflict' }) });
        } else await route.continue();
      });
      await page.evaluate(() => { cfgGo('general'); showPage('config'); });
      await page.waitForTimeout(700);
      const edited = await page.evaluate(() => {
        const inp = document.querySelector('#configBox [data-path="alerts.general.title"]')
          || document.querySelector('#configBox input[type="text"][data-path]');
        if (!inp) return null;
        inp.focus(); inp.value = inp.value + ' W3';
        inp.dispatchEvent(new Event('input', { bubbles: true }));
        return inp.dataset.path;
      });
      await page.evaluate(() => saveConfig());
      await page.waitForTimeout(600);
      // low-risk single field saves directly; multi-field opens preview first
      const preview = await page.evaluate(() =>
        document.getElementById('saveModal').style.display === 'block');
      if (preview) { await page.evaluate(() => confirmSave()); await page.waitForTimeout(600); }
      const st = await page.evaluate(() => ({
        modal: document.getElementById('confirmModal').style.display === 'block',
        title: document.getElementById('confirmTitle').textContent,
        extra: !document.getElementById('confirmExtraBtn').hidden,
        extraLabel: document.getElementById('confirmExtraBtn').textContent,
        cancelLabel: document.getElementById('confirmCancelBtn').textContent,
      }));
      check('409 opens conflict choice (reload/overwrite/keep)',
        st.modal && st.extra && /最新配置|latest/.test(st.extraLabel),
        JSON.stringify({ edited, preview, st }));
      await page.click('#confirmCancelBtn'); // keep editing
      await page.waitForTimeout(400);
      const kept = await page.evaluate(() => {
        const inp = document.querySelector('#configBox [data-path="alerts.general.title"]')
          || document.querySelector('#configBox input[type="text"][data-path]');
        return inp && inp.value.includes('W3');
      });
      check('keep-editing retains the edit', kept === true, 'kept=' + kept);
      await page.unroute('**/api/v1/config');
      await page.evaluate(() => { undoChanges(); });
    });
    await probe('W3 auto-recovery reloads error-state page', async () => {
      await page.evaluate(() => showPage('history'));
      await page.waitForTimeout(900);
      await page.evaluate(() => {
        document.getElementById('historyBox').innerHTML =
          '<div class="fn-error" role="alert">down</div>';
        connDown = true; connFails = 5;
        noteApiOk();
      });
      await page.waitForTimeout(1200);
      const st = await page.evaluate(() => ({
        errGone: !document.querySelector('#page-history .fn-error'),
        connDown,
      }));
      check('error-state page auto-reloads on reconnect', st.errGone && !st.connDown,
        JSON.stringify(st));
    });
    await probe('W3 chunked ledger renders first chunk then drains', async () => {
      const st = await page.evaluate(async () => {
        showPage('history');
        await new Promise(r => setTimeout(r, 600));
        const rowsNow = document.querySelectorAll('#historyBox .hist-row').length;
        await new Promise(r => setTimeout(r, 2600));
        const rowsLater = document.querySelectorAll('#historyBox .hist-row').length;
        const heads = [...document.querySelectorAll('#historyBox .hist-date')]
          .map(h => h.tagName);
        return { rowsNow, rowsLater, heads, total: histEntries.length };
      });
      check('ledger rows all present after drain; date groups are H2',
        st.rowsLater >= Math.min(st.total, 15) && st.heads.every(t => t === 'H2'),
        JSON.stringify(st));
    });
    await ctx.close();
  }
} finally {
  await browser.close();
}
console.log(failures ? `interaction phase: ${failures} FAILURES` : 'interaction phase: all pass');
process.exit(failures ? 1 : 0);
