// Visual verification shots (SPEC §5.4 R3): serve the real built dist,
// intercept /api with seeded responses, screenshot every simple page,
// wizard step, modal, empty/error state, light/dark, zh/en, mobile 390.
// Usage: pnpm build && node scripts/shots.mjs [outDir]
import { chromium } from 'playwright-core';
import { createServer } from 'node:http';
import { readFileSync, existsSync, mkdirSync } from 'node:fs';
import { join, extname } from 'node:path';
import { homedir } from 'node:os';

const dist = new URL('../dist', import.meta.url).pathname;
const out = process.argv[2] ?? join(process.cwd(), 'shots-r3');
mkdirSync(out, { recursive: true });
const mime = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.svg': 'image/svg+xml' };
const server = createServer((req, res) => {
  const path = decodeURIComponent(new URL(req.url, 'http://x').pathname);
  const file = join(dist, path);
  if (path !== '/' && existsSync(file) && !file.endsWith('.gz')) {
    res.writeHead(200, { 'content-type': mime[extname(file)] ?? 'application/octet-stream' });
    res.end(readFileSync(file));
  } else {
    res.writeHead(200, { 'content-type': 'text/html' });
    res.end(readFileSync(join(dist, 'index.html')));
  }
});
await new Promise((r) => server.listen(0, '127.0.0.1', r));
const base = `http://127.0.0.1:${server.address().port}`;

const now = Math.floor(Date.now() / 1000);
function seed(o = {}) {
  const lang = o.lang ?? 'zh';
  const healthy = o.healthy !== false;
  const profiles = o.noChannel ? [] : [
    { provider: 'telegram', index: 0, enabled: true, m1_supported: true, title: '', has_filters: false, fallback: null, fields: { token: { set: true }, chatid: { set: true } } },
    { provider: 'bark', index: 0, enabled: true, m1_supported: true, title: '', has_filters: false, fallback: null, fields: { device_key: { set: true }, server: 'https://api.day.app' } },
    ...(o.moreEnabled ? [{ provider: 'matrix', index: 0, enabled: true, m1_supported: false, title: '', has_filters: false, fallback: null, fields: {} }] : []),
  ];
  const task = { id: 'simple-digest', enabled: !!o.scheduledOn, times: ['08:00', '21:30'], repeat_type: 'daily', weekdays: [], content_counts: true, content_snapshots: false, content_heartbeat: true, targets: [], simple_managed: true, legacy_derived: false };
  return {
    caps: { version: 'v1.0.0-rs.1', default_mode: o.defaultMode ?? 'simple', language: lang,
      auth: { enabled: !!o.passwordSet, authenticated: !o.login, password_set: !!o.passwordSet },
      channels: [], enabled_profiles: profiles.filter(p => p.enabled).map(p => `${p.provider}#0`) },
    config: { version: 'tok1', config: { frigate: { server: o.noServer ? '' : 'http://192.168.1.10:5000' }, alerts: { general: { scheduled_summaries: [task] },
        routing: { rules: o.referenced ? [{ name: 'night', targets: [{ provider: 'telegram', index: 0 }] }] : [] } } },
      typed: {
        frigate: { server: o.noServer ? '' : 'http://192.168.1.10:5000', username: '', password_set: false,
          public_url: '', webapi_enabled: false, mqtt_enabled: !o.noServer, mqtt_server: o.noServer ? '' : '192.168.1.10', mqtt_port: 1883,
          mqtt_username: '', mqtt_password_set: false, mqtt_topic_prefix: 'frigate' },
        general: { language: lang, attach_snapshot: o.attachOff ? false : true, nosnap: 'allow',
          scheduled_summaries: [task], genai_schedules_enabled: 0 },
        labels_allow: ['person', 'car'], labels_block: o.blocked ? ['package'] : [],
        cameras_exclude: o.excluded ? ['living'] : [], profiles,
      }, env_managed: o.envManaged
        ? [{ var: 'FN_ALERTS__TELEGRAM__0__TOKEN', path: 'alerts.telegram[0].token' },
           { var: 'FN_FRIGATE__SERVER', path: 'frigate.server' }]
        : [] },
    status: { version: 'v1.0.0-rs.1', default_mode: 'simple', language: lang,
      connection: { frigate_server_configured: !o.noServer, mqtt_configured: true, healthy,
        mqtt: { state: healthy ? 'connected' : 'disconnected', disconnected_for_secs: healthy ? null : 720, subscriptions_confirmed: healthy } },
      channels: profiles.map(p => ({ provider: p.provider, index: 0, enabled: p.enabled, supported_m1: p.m1_supported,
        last_status: o.channelBad && p.provider === 'bark' ? 'failed' : 'sent', last_at: now - 600 })),
      switches: { global: !o.globalOff, scheduled: !o.scheduledGateOff,
        instant: { enabled: !o.instantOff && !o.instantOtherOff, canonical_present: true, canonical_enabled: !o.instantOff,
          legacy_kind_conflict: !!o.instantConflict, other_instant_off: o.instantOtherOff ? ['night_off'] : [],
          global_enabled: !o.globalOff, scheduled_enabled: !o.scheduledGateOff },
        rows: o.instantOtherOff ? [{ slug: 'night_off', kind: 'instant', target_id: '', enabled: false }] : [] },
      advanced_rules_present: o.advanced !== false,
      advanced_categories: o.advanced === false ? [] : ['quiet', 'labels', 'exclude', 'channels', 'switches'],
      advanced_details: o.advanced === false ? [] : [
        { category: 'quiet', count: 2, names: ['23:00-07:00', 'telegram#0'] },
        { category: 'labels', count: 1, names: ['package'] },
        { category: 'exclude', count: 1, names: ['living'] },
        { category: 'channels', count: 1, names: ['matrix#0'] },
        { category: 'switches', count: 1, names: ['night_off'] },
      ],
      server_timezone: { label: 'Asia/Shanghai', source: 'tz_env' },
      ledger: { entries: 261, healthy: true } },
    controls: null, // filled below from status
    cameras: o.zeroCam ? { cameras: [], source: 'frigate', stale: false }
      : o.camUnavailable ? { cameras: [], source: 'unavailable', stale: true }
      : { cameras: [
          { id: 'front_door', enabled_in_frigate: true, track_labels: ['person', 'car', 'cat', 'dog'], excluded: false, switch_enabled: true, switch_slug: 'camera_front_door' },
          { id: 'garage', enabled_in_frigate: true, track_labels: ['person', 'car'], excluded: false, switch_enabled: true, switch_slug: 'camera_garage' },
          { id: 'backyard', enabled_in_frigate: true, track_labels: ['person', 'cat', 'dog'], excluded: false, switch_enabled: true, switch_slug: 'camera_backyard' },
          { id: 'living', enabled_in_frigate: true, track_labels: ['person'], excluded: !!o.excluded, switch_enabled: false, switch_slug: 'camera_living' },
        ], source: 'frigate', stale: false },
    recent: o.emptyRecent ? [] : [
      { id: 'r1', ts: now - 720, camera: 'front_door', title: lang === 'zh' ? '有人经过' : 'Person', decision: 'sent', thumbnail_available: true, thumbnail_url: '/api/v1/recent/r1/thumbnail' },
      { id: 'r2', ts: now - 3600, camera: 'garage', title: lang === 'zh' ? '车辆进出' : 'Car', decision: 'sent', thumbnail_available: true, thumbnail_url: '/api/v1/recent/r2/thumbnail' },
      { id: 'r3', ts: now - 7200, camera: 'front_door', title: lang === 'zh' ? '有人经过' : 'Person', decision: 'suppressed', thumbnail_available: true, thumbnail_url: '/api/v1/recent/r3/thumbnail',
        why_not_pushed: { reason_code: 'quiet_global', source: 'global_quiet', zh: '安静时段到了，高级模式里设了这段时间不提醒', en: 'It is the quiet time set in Advanced mode, so no alert was sent' } },
    ],
    probe: o.probeFail
      ? { reachable: false, version: null, cameras: [], fill: {}, human_form_needed: true, message: 'fail', failure: { code: 'network', message: 'timeout' } }
      : { reachable: true, version: '0.16.0', cameras: [{ id: 'front_door' }], fill: {}, human_form_needed: false, mqtt_trial_ok: true, message: 'ok' },
    migration: { unknown_keys: ['alerts.custom_thing'], new_keys_present: [],
      unsupported_enabled_profiles: o.moreEnabled ? ['matrix#0'] : [],
      unsupported_profiles: o.moreEnabled ? ['matrix#0'] : [],
      cut_face_hits: [{ code: 'matrix_e2ee', detail: 'raw', blocking_at_ga: false }],
      env_managed: [], validation_errors: [], notes: [] },
  };
}
const thumbSvg = (c1, c2, label) => `<svg xmlns="http://www.w3.org/2000/svg" width="320" height="220"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="${c1}"/><stop offset="1" stop-color="${c2}"/></linearGradient></defs><rect width="320" height="220" fill="url(#g)"/><circle cx="250" cy="45" r="24" fill="#fde68a" opacity=".85"/><path d="M0 180 L90 110 L170 165 L240 105 L320 170 L320 220 L0 220Z" fill="#052e22" opacity=".75"/><rect x="128" y="92" width="52" height="86" rx="20" fill="#f8fafc" opacity=".9"/><circle cx="154" cy="76" r="17" fill="#fcd9b8"/><text x="14" y="205" font-family="sans-serif" font-size="15" fill="#fff">${label}</text></svg>`;

async function mock(page, o) {
  const s = seed(o);
  s.controls = { switches: {}, instant: s.status.switches.instant };
  await page.route('**/api/**', async (route) => {
    const url = new URL(route.request().url());
    const p = url.pathname;
    const json = (body, status = 200) => route.fulfill({ status, contentType: 'application/json', body: JSON.stringify(body) });
    if (p.endsWith('/thumbnail')) {
      if (p.includes('/r2/')) return route.fulfill({ status: 404, contentType: 'application/json', body: '{"status":"error"}' });
      return route.fulfill({ status: 200, contentType: 'image/svg+xml', body: thumbSvg('#14532d', '#1e3a5f', p.includes('/r3/') ? 'front_door night' : 'front_door') });
    }
    if (route.request().method() !== 'GET') {
      if (o.conflict && p.includes('/config/simple')) {
        return json({ status: 'error', code: 'version_conflict',
          message: 'config changed since it was read', paths: [] }, 409);
      }
      if (p.includes('/connection/probe')) return json(s.probe);
      if (p.includes('/channels/')) return json({ status: 'sent', outcome: { detail: 'ok' } });
      if (p.includes('/controls/instant')) return json({ status: 'ok', changed: true, instant: s.status.switches.instant });
      if (p.includes('/summaries/')) return json({ status: 'sent' });
      return json({ status: 'ok', version: 'tok2', changed_paths: [] });
    }
    if (p.endsWith('/capabilities')) return json(s.caps);
    if (p.endsWith('/config')) return json(s.config);
    if (p.endsWith('/status')) return json(s.status);
    if (p.endsWith('/controls')) return json(s.controls);
    if (p.endsWith('/cameras')) return json(s.cameras);
    if (p.endsWith('/recent')) return json({ recent: s.recent });
    if (p.endsWith('/records')) return o.emptyRecent
      ? json({ total: 0, records: [] })
      : json({ total: 23, records: Array.from({ length: 23 }, (_, i) => ({ id: 'x' + i, ts: now - i * 600, decision: 'sent' })) });
    if (p.endsWith('/summaries')) return json({ summaries: [{ id: 'simple-digest', last_summary_at: now - 86400 }] });
    if (p.endsWith('/migration-report')) return json(s.migration);
    return json({ status: 'error', code: 'not_found' }, 404);
  });
}

const chrome = process.env.CHROME
  ?? join(homedir(), '.cache/ms-playwright/chromium_headless_shell-1259/chrome-headless-shell-linux64/chrome-headless-shell');
const browser = await chromium.launch({ executablePath: chrome });
const shots = [
  ['01-home-dark-zh', '/simple/home', {}],
  ['02-home-light-zh', '/simple/home', { theme: 'light' }],
  ['03-home-dark-en', '/simple/home', { lang: 'en' }],
  ['04-connect', '/simple/connect', {}],
  ['05-connect-fail', '/simple/connect', { probeFail: true }, async (page) => { await page.getByRole('button', { name: /检测连接/ }).click(); await page.waitForTimeout(500); }],
  ['06-cameras', '/simple/cameras', { excluded: true }],
  ['07-channels', '/simple/channels', { moreEnabled: true }],
  ['08-push-scheduled-on', '/simple/push', { scheduledOn: true }],
  ['09-push-scheduled-off', '/simple/push', {}],
  ['10-wizard-1', '/wizard/1', { noServer: true, noChannel: true, advanced: false, wizard: true, healthy: false, zeroCam: true }],
  ['11-wizard-2', '/wizard/2', { wizard: true }],
  ['12-wizard-3', '/wizard/3', { wizard: true }],
  ['13-wizard-4', '/wizard/4', { wizard: true }],
  ['14-switch-confirm', '/advanced', {}, async (page) => { await page.getByRole('button', { name: '简易模式' }).first().click(); await page.waitForTimeout(400); }],
  ['15-advanced-placeholder', '/advanced', { moreEnabled: true }],
  ['16-home-empty', '/simple/home', { emptyRecent: true, advanced: false, passwordSet: true }],
  ['17-home-disconnected', '/simple/home', { healthy: false, channelBad: true }],
  ['18-zero-camera', '/simple/cameras', { zeroCam: true }],
  ['19-mobile-home', '/simple/home', { mobile: true }],
  ['20-mobile-channels', '/simple/channels', { mobile: true }],
  ['21-mobile-push', '/simple/push', { mobile: true, scheduledOn: true }],
  ['22-settings-menu', '/simple/home', {}, async (page) => { await page.getByRole('button', { name: '设置', exact: true }).click(); await page.waitForTimeout(400); }],
  ['23-recent-detail', '/simple/home', {}, async (page) => { await page.locator('.recent-row').first().click(); await page.waitForTimeout(400); }],
  ['24-toast-test', '/simple/home', {}, async (page) => { await page.getByRole('button', { name: '发送测试' }).click(); await page.waitForTimeout(700); }],
  ['25-unsaved-modal', '/simple/connect', {}, async (page) => {
    await page.locator('#frigate-server').fill('http://192.168.1.99:5000');
    await page.locator('.rail a').first().click(); await page.waitForTimeout(400);
  }],
  ['26-home-global-off', '/simple/home', { globalOff: true, instantOff: true }],
  ['27-push-instant-conflict', '/simple/push', { instantConflict: true, scheduledGateOff: true }],
  ['28-mobile-home-en-light', '/simple/home', { mobile: true, lang: 'en', theme: 'light' }],
  ['29-login', '/simple/home', { passwordSet: true, login: true }],
  ['30-channels-smtp', '/simple/channels', {}, async (page) => {
    await page.getByRole('button', { name: /SMTP/ }).first().click(); await page.waitForTimeout(400);
  }],
  ['31-home-privacy-thumb', '/simple/home', { attachOff: true }],
  ['32-cameras-unavailable', '/simple/cameras', { camUnavailable: true }],
  ['33-channels-env-managed', '/simple/channels', { envManaged: true }],
  ['34-connect-env-managed', '/simple/connect', { envManaged: true }],
  ['35-conflict-modal', '/simple/connect', { conflict: true }, async (page) => {
    await page.locator('#frigate-server').fill('http://192.168.1.99:5000');
    await page.getByRole('button', { name: '保存', exact: true }).click();
    await page.waitForTimeout(600);
  }],
  ['36-wizard-3-no-channel', '/wizard/3', { wizard: true, noChannel: true }, async (page) => {
    await page.getByRole('button', { name: '下一步' }).click();
    await page.waitForTimeout(400);
  }],
  ['37-settings-password', '/simple/home', { passwordSet: true }, async (page) => {
    await page.getByRole('button', { name: '设置', exact: true }).click();
    await page.waitForTimeout(400);
  }],
  ['38-home-other-instant-off', '/simple/home', { instantOtherOff: true }],
  ['39-wizard-1-probe-fail', '/wizard/1', { wizard: true, noServer: true, noChannel: true, advanced: false, healthy: false, probeFail: true, zeroCam: true }, async (page) => {
    await page.locator('#frigate-server').fill('http://192.168.1.10:5000');
    await page.getByRole('button', { name: '下一步' }).click();
    await page.waitForTimeout(600);
  }],
  ['40-migration-human', '/wizard/1', { wizard: true, moreEnabled: true }, async (page) => {
    await page.getByRole('button', { name: /查看迁移报告/ }).click();
    await page.waitForTimeout(500);
  }],
  ['41-channels-ntfy-masked', '/simple/channels', {}, async (page) => {
    await page.getByRole('button', { name: /ntfy/ }).first().click();
    await page.waitForTimeout(400);
  }],
  ['42-mobile-advanced', '/advanced', { mobile: true, moreEnabled: true }],
];
for (const [name, path, opts, act] of shots) {
  const ctx = await browser.newContext({
    viewport: opts.mobile ? { width: 390, height: 844 } : { width: 1440, height: 900 },
    colorScheme: opts.theme === 'light' ? 'light' : 'dark',
    deviceScaleFactor: 1,
  });
  await ctx.addInitScript((o) => {
    localStorage.setItem('fnp_mode_v1', o.path.startsWith('/advanced') ? 'advanced' : 'simple');
    if (!o.wizard) localStorage.setItem('fnp_wizard_done_v1', '1');
    if (o.theme) localStorage.setItem('fnp_theme_v1', o.theme);
    localStorage.setItem('fnp_connect_signals_v1', JSON.stringify({ attempts: 3, failures: 1, lastStep: 'message-server' }));
  }, { ...opts, path });
  const page = await ctx.newPage();
  page.on('pageerror', (e) => console.error(name, 'pageerror', e.message));
  await mock(page, opts);
  await page.goto(base + path, { waitUntil: 'networkidle' });
  await page.waitForTimeout(450);
  if (act) await act(page);
  await page.screenshot({ path: join(out, name + '.png') });
  console.log('shot', name);
  await ctx.close();
}
await browser.close();
server.close();
console.log('done ->', out);
