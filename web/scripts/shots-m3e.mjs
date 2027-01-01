// Visual verification shots for M3-E: UI gap-fill + topology +
// 12-channel forms + retry queue + backup/update. Serves the real
// built dist, intercepts /api with seeded responses (including the
// M3 contract endpoints), screenshots new/changed surfaces:
// zh/en, light/dark, desktop/390, modals, empty + honest-404
// states. Also asserts key interactions fire the contracted
// requests. Seed data only — not a real backend, not a real device.
// Usage: pnpm build && node scripts/shots-m3e.mjs [outDir]
import { chromium } from 'playwright-core';
import { createServer } from 'node:http';
import { readFileSync, existsSync, mkdirSync } from 'node:fs';
import { join, extname } from 'node:path';
import { homedir } from 'node:os';

const dist = new URL('../dist', import.meta.url).pathname;
const out = process.argv[2] ?? join(process.cwd(), 'shots-m3e');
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
const ALL = ['telegram', 'bark', 'ntfy', 'gotify', 'discord', 'smtp', 'webhook',
  'pushover', 'apprise_api', 'mattermost', 'matrix', 'signal'];

function makeRecords() {
  const rows = [];
  const cams = ['front_door', 'garage', 'backyard', 'living'];
  const labels = ['person', 'car', 'cat', 'dog'];
  let i = 0;
  const push = (ts, kind, decision) => {
    i += 1;
    rows.push({ id: 'rec' + i, ts, kind, decision,
      camera: kind === 'alert' ? cams[i % 4] : '',
      label: kind === 'alert' ? labels[i % 4] : '',
      reason_code: decision === 'suppressed' ? 'quiet_global'
        : decision === 'failed' ? 'channel_failed' : undefined,
      gates: [{ gate: 'global_switch', outcome: 'pass' },
        { gate: 'quiet', outcome: decision === 'suppressed' ? 'drop' : 'pass' }],
      deliveries: decision === 'suppressed' ? [] : [
        { provider: 'telegram', index: 0, status: decision === 'failed' ? 'failed' : 'sent' },
        { provider: 'bark', index: 0, status: decision === 'partial' ? 'failed' : 'sent' }],
      ...(decision === 'suppressed' ? { why_not_pushed: {
        reason_code: 'quiet_global', source: 'global_quiet',
        text_zh: '安静时段到了，高级模式里设了这段时间不提醒',
        text_en: 'It is the quiet time set in Advanced mode' } } : {}) });
  };
  for (let k = 0; k < 6; k++) push(now - 600 - k * 1500, 'alert', 'sent');
  push(now - 5400, 'alert', 'suppressed');
  push(now - 7200, 'alert', 'partial');
  push(now - 9000, 'alert', 'failed');
  push(now - 3600, 'summary', 'sent');
  for (let d = 1; d <= 6; d++) {
    for (let k = 0; k < 5; k++) {
      push(now - d * 86400 - k * 2700, 'alert', k % 5 === 3 ? 'suppressed' : 'sent');
    }
  }
  return rows.sort((a, b) => b.ts - a.ts);
}

function seed(o = {}) {
  const lang = o.lang ?? 'zh';
  const healthy = o.healthy !== false;
  const F = (fields) => fields;
  const profiles = [
    { provider: 'telegram', index: 0, enabled: true, m1_supported: true, title: '家人群',
      has_filters: false, fallback: null, send_after_genai: false,
      fields: F({ token: { set: true }, chatid: { set: true }, buttons_enabled: true,
        action_buttons: true, send_clip: true, template: '{{ .Camera }} {{ .Label }}' }) },
    { provider: 'bark', index: 0, enabled: true, m1_supported: true, title: '',
      has_filters: false, fallback: { provider: 'telegram', index: 0 }, send_after_genai: false,
      fields: F({ device_key: { set: true }, server: 'https://api.day.app', group: 'frigate', level: 'active' }) },
    { provider: 'ntfy', index: 0, enabled: true, m1_supported: true, title: '',
      has_filters: true, fallback: null, send_after_genai: true,
      fields: F({ server: 'https://ntfy.sh', topic: { set: true },
        filters: { cameras: ['front_door'], labels: ['person'], min_score: 0.6 } }) },
    { provider: 'gotify', index: 0, enabled: false, m1_supported: true, title: '',
      has_filters: false, fallback: null, send_after_genai: false,
      fields: F({ server: 'https://gotify.example.com', token: { set: true }, priority: 5 }) },
    { provider: 'discord', index: 0, enabled: false, m1_supported: true, title: '',
      has_filters: false, fallback: null, send_after_genai: false,
      fields: F({ webhook: { set: true } }) },
    { provider: 'smtp', index: 0, enabled: true, m1_supported: true, title: '',
      has_filters: false, fallback: null, send_after_genai: false,
      fields: F({ server: 'smtp.example.com', port: 587, from: 'notify@example.com',
        recipient: 'me@example.com', user: 'notify', password: { set: true }, tls: true, authtype: 'plain' }) },
    { provider: 'webhook', index: 0, enabled: false, m1_supported: true, title: '',
      has_filters: false, fallback: null, send_after_genai: false,
      fields: F({ server: { set: true }, method: 'POST' }) },
    { provider: 'pushover', index: 0, enabled: true, m1_supported: true, title: '',
      has_filters: false, fallback: { provider: 'bark', index: 0 }, send_after_genai: false,
      fields: F({ token: { set: true }, userkey: { set: true }, devices: 'iphone', priority: 0, sound: 'pushover' }) },
    { provider: 'apprise_api', index: 0, enabled: true, m1_supported: true, title: '',
      has_filters: false, fallback: null, send_after_genai: false,
      fields: F({ server: 'http://192.168.1.10:8000', urls: { set: true }, tags: 'frigate' }) },
    { provider: 'mattermost', index: 0, enabled: false, m1_supported: true, title: '',
      has_filters: false, fallback: null, send_after_genai: false,
      fields: F({ webhook: { set: true }, channel: 'alerts', username: 'frigate-notify' }) },
    { provider: 'matrix', index: 0, enabled: true, m1_supported: true, title: '',
      has_filters: false, fallback: null, send_after_genai: false,
      fields: F({ server: 'https://matrix.example.com', username: '@notify:example.com',
        password: { set: true }, roomid: { set: true } }) },
    { provider: 'signal', index: 0, enabled: false, m1_supported: true, title: '',
      has_filters: false, fallback: null, send_after_genai: false,
      fields: F({ server: 'http://192.168.1.10:8080', account: { set: true }, recipients: { set: true } }) },
  ];
  const task = { id: 'simple-digest', enabled: true, times: ['08:00'], repeat_type: 'daily',
    weekdays: [], content_counts: true, content_snapshots: false, content_heartbeat: true,
    targets: [], simple_managed: true, legacy_derived: false };
  const rawConfig = {
    frigate: { server: 'http://192.168.1.10:5000', cameras: { exclude: ['living'] } },
    monitor: { enabled: true, url: 'https://hc.example.com/ping/abc', interval: 60 },
    alerts: {
      general: { language: lang, cooldown: 60, max_notifications_per_hour: 30,
        visit_merge: 'balanced', nosnap: 'allow', audio_only: 'allow',
        attach_snapshot: true, scheduled_summaries: [task],
        incident_grouping: { enabled: true, window_seconds: 180, labels: ['person'] },
        silence_recap: { enabled: true },
        threat_reremind: { enabled: true, interval_minutes: 10, max_reminders: 2 },
        delivery_retry: { enabled: true, max_age_hours: 6, max_entries: 100 },
        mqtt_backfill: { enabled: true },
        disconnect_alerts: { enabled: true, threshold_minutes: 5 },
        genai: { enabled: true, update_notif: true, summary_idle_time: 300,
          schedules: [{ enabled: true, time: '21:00' }] } },
      quiet: { start: '23:00', end: '07:00' },
      mute: { enabled: false, cameras: [] },
      schedules: [{ name: '午休', start: '12:00', end: '13:00' }],
      zones: { unzoned: 'drop', allow: ['porch'], block: ['street'] },
      labels: { allow: ['person', 'car'], block: [], min_score: 0.5 },
      routing: { no_match: 'all', semantic_triggers: { enabled: true }, rules: [] },
      profiles: { enabled: true },
    },
  };
  const switches = {
    global: { name: '全局通知', type: 'global', target: { kind: 'all', id: '' }, enabled: true, aid: 2 },
    instant_notify: { name: '变动通知', type: 'custom', target: { kind: 'instant', id: '' }, enabled: true, aid: 100,
      schedule: [{ days: [1, 2, 3, 4, 5], time: '22:00', enabled: false, active: true },
        { days: [1, 2, 3, 4, 5], time: '07:00', enabled: true, active: true }] },
    night_off: { name: '夜间关变动', type: 'custom', target: { kind: 'instant', id: '' }, enabled: false, aid: 101 },
    camera_front_door: { name: 'front_door', type: 'camera', target: { kind: 'camera', id: 'front_door' }, enabled: true, aid: 10 },
    camera_living: { name: 'living', type: 'camera', target: { kind: 'camera', id: 'living' }, enabled: false, aid: 13 },
    tg_channel: { name: 'Telegram 渠道', type: 'custom', target: { kind: 'channel', id: 'telegram#0' }, enabled: true, aid: 102 },
  };
  const scenes = {
    away: { name: '离家', aid: 103, frigate_profile: 'away', homekit_hidden: false,
      actions: [{ slug: 'instant_notify', enabled: true }, { slug: 'camera_front_door', enabled: true }] },
    night: { name: '夜间', aid: 104, homekit_hidden: true,
      actions: [{ slug: 'night_off', enabled: true }, { slug: 'tg_channel', enabled: false }] },
  };
  return {
    caps: { version: 'v1.0.0-rs.2', default_mode: 'advanced', language: lang,
      auth: { enabled: true, authenticated: true, password_set: true },
      channels: ALL.map((provider) => ({ provider, m1_supported: true, supported: true })),
      homekit: { status: 'not_started_m1' },
      enabled_profiles: profiles.filter((p) => p.enabled).map((p) => `${p.provider}#0`) },
    config: { version: 'tok1', config: rawConfig,
      typed: {
        frigate: { server: 'http://192.168.1.10:5000', username: 'admin', password_set: true,
          public_url: 'https://frigate.example.com', ignoressl: false, webapi_enabled: false,
          mqtt_enabled: true, mqtt_server: '192.168.1.10', mqtt_port: 1883,
          mqtt_clientid: 'frigate-notify-plus', mqtt_username: '', mqtt_password_set: false,
          mqtt_topic_prefix: 'frigate' },
        general: { language: lang, attach_snapshot: true, nosnap: 'allow',
          scheduled_summaries: [task], genai_schedules_enabled: 1,
          delivery_retry_enabled: true, metrics_enabled: true, proxy_url: '', proxy_no_proxy: [] },
        labels_allow: ['person', 'car'], labels_block: [],
        cameras_exclude: ['living'], profiles,
        controls_mqtt_enabled: true, controls_topic_prefix: 'frigate-notify-plus',
        controls_homekit_enabled: true },
      env_managed: [] },
    status: { version: 'v1.0.0-rs.2', default_mode: 'advanced', language: lang,
      connection: { frigate_server_configured: true, mqtt_configured: true, healthy,
        mqtt: { state: healthy ? 'connected' : 'disconnected',
          disconnected_for_secs: healthy ? null : 1500, subscriptions_confirmed: healthy } },
      channels: profiles.map((p) => ({ provider: p.provider, index: 0, enabled: p.enabled,
        supported_m1: true,
        last_status: p.provider === 'bark' ? 'failed' : 'sent', last_at: now - 900 })),
      switches: { global: true, scheduled: true,
        instant: { enabled: false, canonical_present: true, canonical_enabled: true,
          legacy_kind_conflict: false, other_instant_off: ['night_off'],
          global_enabled: true, scheduled_enabled: true }, rows: [] },
      advanced_rules_present: true, advanced_categories: ['quiet', 'switches'],
      advanced_details: [{ category: 'quiet', count: 1, names: ['23:00-07:00'] }],
      server_timezone: { label: 'Asia/Shanghai', source: 'tz_env' },
      mute: { global: { active: false, until: 0 }, cameras: [] },
      ledger: { entries: 261, skipped_lines: 2, last_error: null, healthy: true },
      homekit: { status: 'not_started_m1' } },
    controls: { switches: { version: 1, next_camera_aid: 14, next_custom_aid: 105,
        switches, scenes, sensors: { front_motion: { name: '前门运动', aid: 105 } } },
      instant: { enabled: false, canonical_present: true, canonical_enabled: true,
        legacy_kind_conflict: false, other_instant_off: ['night_off'],
        global_enabled: true, scheduled_enabled: true } },
    scenesList: { scenes: Object.entries(scenes).map(([slug, scene]) => ({
      slug, scene,
      state: scene.actions.every((a) => switches[a.slug]?.enabled === a.enabled) })) },
    cameras: { cameras: [
      { id: 'front_door', enabled_in_frigate: true, track_labels: ['person', 'car'], excluded: false, switch_enabled: true, switch_slug: 'camera_front_door' },
      { id: 'garage', enabled_in_frigate: true, track_labels: ['person', 'car'], excluded: false, switch_enabled: true, switch_slug: 'camera_garage' },
      { id: 'backyard', enabled_in_frigate: true, track_labels: ['person', 'cat'], excluded: false, switch_enabled: true, switch_slug: 'camera_backyard' },
      { id: 'living', enabled_in_frigate: true, track_labels: ['person'], excluded: true, switch_enabled: false, switch_slug: 'camera_living' },
    ], source: 'frigate', stale: false },
    recent: [], records: makeRecords(),
    migration: { unknown_keys: [], unsupported_enabled_profiles: [],
      cut_face_hits: [], env_managed: [], validation_errors: [], notes: [] },
    noise: o.noiseEmpty
      ? { enabled: true, window_days: 14, min_samples: 5, marked: 0, false_alarm: 0,
          useful: 0, alert_total: 86, coverage: 0,
          by_camera_label: [], by_camera_zone: [], by_hour: [] }
      : { enabled: true, window_days: 14, min_samples: 5, marked: 34, false_alarm: 11,
          useful: 23, alert_total: 86, coverage: 34 / 86,
          by_camera_label: [
            { key: 'front_door|person', marked: 14, false_alarm: 7, useful: 7, false_alarm_rate: 0.5, insufficient_samples: false },
            { key: 'garage|car', marked: 10, false_alarm: 2, useful: 8, false_alarm_rate: 0.2, insufficient_samples: false },
            { key: 'backyard|cat', marked: 3, false_alarm: 2, useful: 1, false_alarm_rate: null, insufficient_samples: true },
            { key: 'front_door|car', marked: 7, false_alarm: 0, useful: 7, false_alarm_rate: 0, insufficient_samples: false }],
          by_camera_zone: [
            { key: 'front_door|porch', marked: 12, false_alarm: 6, useful: 6, false_alarm_rate: 0.5, insufficient_samples: false },
            { key: 'garage|driveway', marked: 8, false_alarm: 1, useful: 7, false_alarm_rate: 0.125, insufficient_samples: false }],
          by_hour: [
            { key: '23', marked: 9, false_alarm: 5, useful: 4, false_alarm_rate: 5 / 9, insufficient_samples: false },
            { key: '08', marked: 11, false_alarm: 1, useful: 10, false_alarm_rate: 1 / 11, insufficient_samples: false }] },
    queue: { enabled: true, total: 2, backfill: { state: 'idle' }, entries: [
      { id: 'q1', provider: 'bark', index: 0, camera: 'front_door', label: 'person',
        title: '前门有人', attempts: 3, created_at: now - 1800, next_retry_at: now + 600,
        expires_at: now + 5 * 3600, last_error: 'http_502', status: 'pending' },
      { id: 'q2', provider: 'pushover', index: 0, camera: 'garage', label: 'car',
        title: '车库有车', attempts: 1, created_at: now - 600, next_retry_at: now + 120,
        expires_at: now + 6 * 3600, last_error: 'timeout', status: 'pending' }] },
    backups: { retention: 20, backups: [
      { name: 'backup-20270102-030000.zip', created_at: now - 86400, size_bytes: 48213, includes_secrets: false },
      { name: 'backup-20270101-030000.zip', created_at: now - 2 * 86400, size_bytes: 47102, includes_secrets: false }] },
    update: o.updateNone
      ? { current: 'v1.0.0-rs.2', latest: 'v1.0.0-rs.2', update_available: false,
          release_url: 'https://example.com/releases', checked_at: now - 3600, error: null }
      : { current: 'v1.0.0-rs.2', latest: 'v1.0.0-rc.1', update_available: true,
          release_url: 'https://example.com/releases/v1.0.0-rc.1', checked_at: now - 3600, error: null },
  };
}

const requests = [];
async function mock(page, o) {
  const s = seed(o);
  await page.route('**/api/**', async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const p = url.pathname;
    const json = (body, status = 200) =>
      route.fulfill({ status, contentType: 'application/json', body: JSON.stringify(body) });
    const notFound = () => json({ status: 'error', code: 'not_found' }, 404);
    if (req.method() !== 'GET') {
      requests.push(`${req.method()} ${p}`);
      if (p.endsWith('/backup/export-encrypted')) {
        return route.fulfill({ status: 200, contentType: 'application/octet-stream',
          headers: { 'content-disposition': 'attachment; filename="pairing-export.enc"' },
          body: 'seed-encrypted' });
      }
      if (p.includes('/channels/') && p.endsWith('/test')) {
        return json({ status: 'sent', outcome: { detail: 'ok' } });
      }
      return json({ status: 'ok', version: 'tok2', changed_paths: [] });
    }
    if (p.endsWith('/ledger/summary')) {
      const from = Number(url.searchParams.get('from_ts') ?? 0);
      const to = Number(url.searchParams.get('to_ts') ?? Number.MAX_SAFE_INTEGER);
      const rows = s.records.filter((r) => r.ts >= from && r.ts < to);
      const countBy = (key) => {
        const m = new Map();
        for (const r of rows) if (r[key]) m.set(r[key], (m.get(r[key]) ?? 0) + 1);
        return [...m.entries()].map(([k, count]) => ({ key: k, count }));
      };
      return json({ total: rows.length, by_kind: countBy('kind'),
        by_decision: countBy('decision'), by_reason: [], by_camera: [], by_label: [], by_source: [] });
    }
    if (p.endsWith('/history/export')) {
      const fmt = url.searchParams.get('format') ?? 'jsonl';
      return route.fulfill({ status: 200, contentType: 'application/octet-stream',
        headers: { 'content-disposition': `attachment; filename="ledger.${fmt}"` },
        body: s.records.map((r) => JSON.stringify(r)).join('\n') });
    }
    if (p.endsWith('/feedback/noise')) return json(s.noise);
    if (p.endsWith('/controls/scenes')) return json(s.scenesList);
    if (p.includes('/controls/schedule/')) {
      const slug = decodeURIComponent(p.split('/controls/schedule/')[1]);
      return json({ slug, schedule: s.controls.switches.switches[slug]?.schedule ?? [] });
    }
    if (p.endsWith('/channels')) {
      return json({ channels: ALL.map((provider) => ({ provider, supported: true,
        profiles: s.config.typed.profiles.filter((x) => x.provider === provider)
          .map((x) => ({ index: x.index, enabled: x.enabled })) })) });
    }
    if (p.endsWith('/delivery/retry-queue')) return o.queue404 ? notFound() : json(s.queue);
    if (p.endsWith('/backup')) return o.backup404 ? notFound() : json(s.backups);
    if (p.includes('/backup/')) {
      return route.fulfill({ status: 200, contentType: 'application/zip',
        headers: { 'content-disposition': 'attachment; filename="backup-seed.zip"' },
        body: 'seed-zip' });
    }
    if (p.endsWith('/update-check')) return o.update404 ? notFound() : json(s.update);
    if (p.endsWith('/capabilities')) return json(s.caps);
    if (p.endsWith('/config')) return json(s.config);
    if (p.endsWith('/status')) return json(s.status);
    if (p.endsWith('/controls')) return json(s.controls);
    if (p.endsWith('/cameras')) return json(s.cameras);
    if (p.endsWith('/recent')) return json({ recent: s.recent });
    if (p.includes('/records/')) {
      const row = s.records.find((r) => r.id === p.split('/records/')[1]);
      return row ? json(row) : notFound();
    }
    if (p.endsWith('/records')) {
      const q = url.searchParams;
      let rows = s.records;
      if (q.get('decision')) rows = rows.filter((r) => r.decision === q.get('decision'));
      if (q.get('kind')) rows = rows.filter((r) => r.kind === q.get('kind'));
      if (q.get('camera')) rows = rows.filter((r) => r.camera === q.get('camera'));
      if (q.get('q')) rows = rows.filter((r) => JSON.stringify(r).includes(q.get('q')));
      const offset = Number(q.get('offset') ?? 0);
      const limit = Number(q.get('limit') ?? 50);
      return json({ total: rows.length, records: rows.slice(offset, offset + limit) });
    }
    if (p.endsWith('/summaries')) return json({ summaries: [{ id: 'simple-digest', last_summary_at: now - 86400 }] });
    if (p.endsWith('/migration-report')) return json(s.migration);
    return notFound();
  });
}

const chrome = process.env.CHROME
  ?? join(homedir(), '.cache/ms-playwright/chromium_headless_shell-1259/chrome-headless-shell-linux64/chrome-headless-shell');
const browser = await chromium.launch({ executablePath: chrome });
const clickText = (page, text) => page.getByRole('button', { name: text, exact: false }).first().click();

const shots = [
  ['01-overview-update-queue', '/advanced', {}],
  ['02-silence-scenes', '/advanced/silence', {}],
  ['03-scene-edit-modal', '/advanced/silence', {}, async (page) => {
    await page.locator('.card', { hasText: '场景' }).getByRole('button', { name: '编辑' }).first().click();
    await page.waitForTimeout(400);
  }],
  ['04-schedule-modal', '/advanced/silence', {}, async (page) => {
    await page.locator('.kv', { hasText: 'instant_notify' })
      .getByRole('button', { name: '定时计划' }).click();
    await page.waitForTimeout(500);
  }],
  ['05-channels-12', '/advanced/channels', {}],
  ['06-channel-edit-matrix', '/advanced/channels', {}, async (page) => {
    const card = page.locator('.card', { has: page.locator('h2', { hasText: 'Matrix' }) }).first();
    await card.scrollIntoViewIfNeeded();
    await card.getByRole('button', { name: '编辑' }).click();
    await page.waitForTimeout(400);
    await card.scrollIntoViewIfNeeded();
  }],
  ['07-reroute-queue', '/advanced/reroute', {}],
  ['08-reroute-queue-404', '/advanced/reroute', { queue404: true }],
  ['09-records-noise-export', '/advanced/records', { full: true }],
  ['10-records-noise-empty', '/advanced/records', { noiseEmpty: true }, async (page) => {
    await page.getByRole('heading', { name: '噪声报告' }).scrollIntoViewIfNeeded();
    await page.waitForTimeout(300);
  }],
  ['11-link-break-channel', '/advanced/link', {}],
  ['12-link-break-mqtt', '/advanced/link', { healthy: false }],
  ['13-link-en', '/advanced/link', { lang: 'en' }],
  ['14-link-light', '/advanced/link', { theme: 'light' }],
  ['15-system-backup-update', '/advanced/system', {}],
  ['16-enc-export-modal', '/advanced/system', {}, async (page) => {
    await clickText(page, '加密导出（跨机迁移单项）');
    await page.waitForTimeout(400);
  }],
  ['17-backup-restore-confirm', '/advanced/system', {}, async (page) => {
    await page.getByRole('button', { name: '恢复', exact: true }).first().click();
    await page.waitForTimeout(400);
  }],
  ['18-system-backup-404', '/advanced/system', { backup404: true, update404: true }],
  ['19-simple-channels-more', '/simple/channels', { simple: true }],
  ['20-simple-matrix-form', '/simple/channels', { simple: true }, async (page) => {
    await page.getByRole('button', { name: /Matrix/ }).first().click();
    await page.waitForTimeout(400);
  }],
  ['21-mobile-link', '/advanced/link', { mobile: true }],
  ['22-mobile-channels', '/advanced/channels', { mobile: true }],
  ['23-mobile-records-noise', '/advanced/records', { mobile: true }, async (page) => {
    await page.getByRole('heading', { name: '噪声报告' }).scrollIntoViewIfNeeded();
    await page.waitForTimeout(300);
  }],
  ['24-mobile-silence', '/advanced/silence', { mobile: true }],
  ['25-mobile-system', '/advanced/system', { mobile: true }],
  ['26-overview-en', '/advanced', { lang: 'en' }],
  ['27-channels-en', '/advanced/channels', { lang: 'en' }],
  ['28-link-queue-unknown', '/advanced/link', { queue404: true }],
];

for (const [name, path, o, act] of shots) {
  const ctx = await browser.newContext({
    viewport: o.mobile ? { width: 390, height: 844 } : { width: 1440, height: 1000 },
    colorScheme: o.theme === 'light' ? 'light' : 'dark',
    acceptDownloads: true,
  });
  const page = await ctx.newPage();
  await page.addInitScript((arg) => {
    localStorage.setItem('fnp_mode_v1', arg.simple ? 'simple' : 'advanced');
    localStorage.setItem('fnp_wizard_done_v1', '1');
    if (arg.theme) localStorage.setItem('fnp_theme_v1', arg.theme);
  }, { theme: o.theme ?? null, simple: !!o.simple });
  await mock(page, o);
  await page.goto(base + path, { waitUntil: 'networkidle' });
  await page.waitForTimeout(700);
  if (act) await act(page);
  await page.screenshot({ path: join(out, name + '.png'), fullPage: !!o.full || (!o.mobile && !act) });
  console.log(name);
  await ctx.close();
}

// ---- interaction assertions (contracted requests actually fire) ----
async function interact(name, path, fn, expect) {
  const ctx = await browser.newContext({ viewport: { width: 1440, height: 1000 }, acceptDownloads: true });
  const page = await ctx.newPage();
  await page.addInitScript(() => {
    localStorage.setItem('fnp_mode_v1', 'advanced');
    localStorage.setItem('fnp_wizard_done_v1', '1');
  });
  await mock(page, {});
  requests.length = 0;
  await page.goto(base + path, { waitUntil: 'networkidle' });
  await page.waitForTimeout(700);
  const downloadP = page.waitForEvent('download', { timeout: 4000 }).catch(() => null);
  await fn(page);
  await page.waitForTimeout(600);
  const dl = await downloadP;
  const hit = requests.some((r) => r.includes(expect)) || (dl && expect === 'download');
  console.log(`${hit ? 'PASS' : 'FAIL'} ${name} -> ${expect} [${requests.join(', ')}]${dl ? ' download=' + dl.suggestedFilename() : ''}`);
  await ctx.close();
  if (!hit) process.exitCode = 1;
}
await interact('queue-retry', '/advanced/reroute', async (page) => {
  await page.getByRole('button', { name: '立即重试' }).first().click();
}, 'POST /api/v1/delivery/retry-queue/q1/retry');
await interact('queue-cancel', '/advanced/reroute', async (page) => {
  await page.getByRole('button', { name: '取消', exact: true }).first().click();
  await page.waitForTimeout(300);
  await page.getByRole('button', { name: '确认' }).click();
}, 'DELETE /api/v1/delivery/retry-queue/q1');
await interact('scene-save', '/advanced/silence', async (page) => {
  await page.locator('.card', { hasText: '场景' }).getByRole('button', { name: '编辑' }).first().click();
  await page.waitForTimeout(300);
  await page.locator('.modal input').first().fill('离家模式');
  await page.locator('.modal').getByRole('button', { name: '保存' }).click();
}, 'POST /api/v1/controls/scenes/away');
await interact('schedule-save', '/advanced/silence', async (page) => {
  await page.locator('.kv', { hasText: 'instant_notify' })
    .getByRole('button', { name: '定时计划' }).click();
  await page.waitForTimeout(500);
  await page.locator('.modal').getByRole('button', { name: '保存' }).click();
}, 'POST /api/v1/controls/schedule/instant_notify');
await interact('channel-save', '/advanced/channels', async (page) => {
  const card = page.locator('.card', { has: page.locator('h2', { hasText: 'Pushover' }) }).first();
  await card.scrollIntoViewIfNeeded();
  await card.getByRole('button', { name: '编辑' }).click();
  await page.waitForTimeout(300);
  await card.locator('input').nth(2).fill('iphone,ipad');
  await card.getByRole('button', { name: '保存' }).click();
}, 'PATCH /api/v1/config/advanced');
await interact('export-all', '/advanced/records', async (page) => {
  await page.getByRole('button', { name: /导出全部/ }).click();
}, 'download');
await interact('backup-create', '/advanced/system', async (page) => {
  await page.getByRole('button', { name: '立即备份' }).click();
}, 'POST /api/v1/backup');
await interact('enc-export', '/advanced/system', async (page) => {
  await clickText(page, '加密导出（跨机迁移单项）');
  await page.waitForTimeout(300);
  const inputs = page.locator('.modal input[type=password]');
  await inputs.nth(0).fill('correct horse battery');
  await inputs.nth(1).fill('correct horse battery');
  await page.locator('.modal').getByRole('button', { name: '加密导出', exact: true }).click();
}, 'POST /api/v1/backup/export-encrypted');

await browser.close();
server.close();
console.log('done ->', out);
