// M4 visual verification: HomeKit page four states + pairing QR,
// topology node, first-run wizard/unconfigured states, camera
// switch contract page, Carbon theme light/dark/follow-system,
// zh/en, desktop + mobile 390. Serve real dist, seed /api.
// Usage: pnpm build && node scripts/shots-m4.mjs [outDir]
import { chromium } from 'playwright-core';
import { createServer } from 'node:http';
import { readFileSync, existsSync, mkdirSync } from 'node:fs';
import { join, extname } from 'node:path';
import { homedir } from 'node:os';

const dist = new URL('../dist', import.meta.url).pathname;
const out = process.argv[2] ?? join(process.cwd(), 'shots-advanced');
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

function makeRecords(empty) {
  if (empty) return [];
  const rows = [];
  const cams = ['front_door', 'garage', 'backyard', 'living'];
  const labels = ['person', 'car', 'cat', 'dog'];
  let i = 0;
  const push = (ts, kind, decision, extra = {}) => {
    i += 1;
    rows.push({
      id: 'rec' + i, ts, kind, decision,
      camera: kind === 'alert' ? cams[i % 4] : '',
      label: kind === 'alert' ? labels[i % 4] : '',
      reason_code: decision === 'suppressed' ? (i % 2 ? 'quiet_global' : 'cooldown')
        : decision === 'failed' ? 'channel_failed' : undefined,
      gates: [
        { gate: 'detection_level', outcome: 'pass' },
        { gate: 'global_switch', outcome: 'pass' },
        { gate: 'quiet', outcome: decision === 'suppressed' ? 'drop' : 'pass',
          detail: decision === 'suppressed' ? '23:00-07:00' : '' },
        { gate: 'cooldown', outcome: 'pass' },
      ],
      deliveries: decision === 'suppressed' ? [] : [
        { provider: 'telegram', index: 0, status: decision === 'failed' ? 'failed' : 'sent', latency_ms: 320, attempts: 1 },
        { provider: 'bark', index: 0, status: decision === 'partial' ? 'failed' : 'sent', latency_ms: 210, attempts: 1 },
      ],
      ...(decision === 'suppressed' ? {
        why_not_pushed: { reason_code: 'quiet_global', source: 'global_quiet',
          text_zh: '安静时段到了，高级模式里设了这段时间不提醒',
          text_en: 'It is the quiet time set in Advanced mode, so no alert was sent' },
      } : {}),
      ...extra,
    });
  };
  // Today: 9 events + derived entries (event count != entry count).
  for (let k = 0; k < 6; k++) push(now - 600 - k * 1500, 'alert', 'sent');
  push(now - 5400, 'alert', 'suppressed');
  push(now - 7200, 'alert', 'partial');
  push(now - 9000, 'alert', 'failed');
  push(now - 3600, 'summary', 'sent');
  push(now - 1800, 'genai_update', 'sent');
  push(now - 1200, 'system', 'sent');
  // Past 6 days for the trend + 7d success rate.
  for (let d = 1; d <= 6; d++) {
    const n = 3 + ((d * 7) % 6);
    for (let k = 0; k < n; k++) {
      push(now - d * 86400 - k * 2700, 'alert',
        k % 5 === 3 ? 'suppressed' : k % 7 === 5 ? 'failed' : 'sent');
    }
  }
  return rows.sort((a, b) => b.ts - a.ts);
}

function seed(o = {}) {
  const hkState = o.hkState ?? 'unpaired';
  const lang = o.lang ?? 'zh';
  const healthy = o.healthy !== false;
  const profiles = [
    { provider: 'telegram', index: 0, enabled: true, m1_supported: true, title: '家人群',
      has_filters: false, fallback: null, send_after_genai: false,
      fields: { token: { set: true }, chatid: { set: true }, template: '{{ .Camera }} {{ .Label }}' } },
    { provider: 'bark', index: 0, enabled: true, m1_supported: true, title: '',
      has_filters: false, fallback: { provider: 'telegram', index: 0 }, send_after_genai: false,
      fields: { device_key: { set: true }, server: 'https://api.day.app' } },
    { provider: 'ntfy', index: 0, enabled: true, m1_supported: true, title: '',
      has_filters: true, fallback: null, send_after_genai: true,
      fields: { server: 'https://ntfy.sh', topic: { set: true } } },
    { provider: 'matrix', index: 0, enabled: true, m1_supported: false, title: '',
      has_filters: false, fallback: null, send_after_genai: false,
      fields: { server: 'https://matrix.example.com', roomid: { set: true } } },
    { provider: 'discord', index: 0, enabled: false, m1_supported: true, title: '',
      has_filters: false, fallback: null, send_after_genai: false,
      fields: { webhook: { set: true } } },
  ];
  const task = { id: 'simple-digest', enabled: true, times: ['08:00'], repeat_type: 'daily',
    weekdays: [], content_counts: true, content_snapshots: false, content_heartbeat: true,
    targets: [], simple_managed: true, legacy_derived: false };
  const rawConfig = {
    frigate: { server: 'http://192.168.1.10:5000', cameras: { exclude: ['living'] } },
    monitor: { enabled: true, url: 'https://hc.example.com/ping/abc', interval: 60 },
    alerts: {
      general: {
        language: lang, cooldown: 60, max_notifications_per_hour: 30,
        camera_cooldown: { front_door: 30, garage: 120 },
        visit_merge: 'balanced', nosnap: 'allow', audio_only: 'allow',
        attach_snapshot: true, scheduled_summaries: [task],
        incident_grouping: { enabled: true, window_seconds: 180, labels: ['person'] },
        silence_recap: { enabled: true },
        threat_reremind: { enabled: true, interval_minutes: 10, max_reminders: 2 },
        delivery_retry: { enabled: true, max_age_hours: 6, max_entries: 100 },
        mqtt_backfill: { enabled: true },
        disconnect_alerts: { enabled: true, threshold_minutes: 5 },
        genai: { enabled: true, update_notif: true, summary_idle_time: 300,
          schedules: [{ enabled: true, time: '21:00' }] },
      },
      quiet: { start: '23:00', end: '07:00' },
      mute: { enabled: true, cameras: ['living', 'garage'] },
      schedules: [{ name: '午休', start: '12:00', end: '13:00' }],
      zones: { unzoned: 'drop', allow: ['porch', 'driveway'], block: ['street'] },
      labels: { allow: ['person', 'car', 'cat', 'dog'], block: ['package'], min_score: 0.5 },
      sublabels: { allow: [], block: ['neighbor'] },
      license_plate: { enabled: true, allow: ['沪A12345'], block: [] },
      routing: {
        no_match: 'all', semantic_triggers: { enabled: true },
        rules: [
          { name: '门口配送', enabled: true, cameras: ['front_door'],
            triggers: ['delivery_person'], min_trigger_score: 0.7,
            targets: [{ provider: 'telegram', index: 0 }] },
          { name: '低威胁只发 Bark', enabled: false, max_threat: 0,
            targets: [{ provider: 'bark', index: 0 }] },
        ],
        escalation: [{ min_threat: 2, targets: [{ provider: 'ntfy', index: 0 }] }],
      },
      signals: {
        classification: [{ camera: 'front_door', model: 'gate', states: ['open'] }],
        audio: [{ types: ['smoke_alarm', 'glass_break'], cooldown_seconds: 300 }],
      },
      profiles: { enabled: true },
      actions: { callback_base_url: 'https://notify.example.com' },
      controls: { mqtt_enabled: true, topic_prefix: 'frigate-notify-plus', homekit_enabled: true },
    },
  };
  return {
    caps: { version: 'v1.0.0-rc.2', default_mode: 'advanced', language: lang,
      auth: { enabled: true, authenticated: true, password_set: true },
      channels: [], homekit: { available: hkState !== 'disabled' && hkState !== 'error', enabled: hkState !== 'disabled',
        paired: hkState === 'paired', pairings: hkState === 'paired' ? 2 : 0,
        status: hkState, config_number: 7, accessory_count: 6,
        identity_regenerated: false, error: hkState === 'error' ? 'binding HAP port 51826: address in use' : null,
        paired_data_preserved: true, message: '' }, features: { homekit_protocol: true },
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
          delivery_retry_enabled: true, metrics_enabled: true,
          proxy_url: '', proxy_no_proxy: [] },
        labels_allow: ['person', 'car', 'cat', 'dog'], labels_block: ['package'],
        cameras_exclude: ['living'], profiles,
        controls_mqtt_enabled: true, controls_topic_prefix: 'frigate-notify-plus',
        controls_homekit_enabled: hkState !== 'disabled',
      },
      env_managed: [{ var: 'FN_ALERTS__GENERAL__COOLDOWN', path: 'alerts.general.cooldown' }] },
    status: { version: 'v1.0.0-rc.2', default_mode: 'advanced', language: lang,
      connection: { frigate_server_configured: true, mqtt_configured: true, healthy,
        mqtt: { state: healthy ? 'connected' : 'disconnected',
          disconnected_for_secs: healthy ? null : 1500, subscriptions_confirmed: healthy } },
      channels: profiles.map((p) => ({ provider: p.provider, index: 0, enabled: p.enabled,
        supported_m1: p.m1_supported,
        last_status: p.provider === 'bark' ? 'failed' : 'sent', last_at: now - 900 })),
      switches: { global: true, scheduled: true,
        instant: { enabled: false, canonical_present: true, canonical_enabled: true,
          legacy_kind_conflict: false, other_instant_off: ['night_off'],
          global_enabled: true, scheduled_enabled: true },
        rows: [] },
      advanced_rules_present: true,
      advanced_categories: ['quiet', 'routing', 'switches'],
      advanced_details: [
        { category: 'quiet', count: 2, names: ['23:00-07:00', 'ntfy#0'] },
        { category: 'routing', count: 2, names: ['门口配送', '低威胁只发 Bark'] },
        { category: 'switches', count: 1, names: ['night_off'] },
      ],
      server_timezone: { label: 'Asia/Shanghai', source: 'tz_env' },
      mute: { global: { active: true, until: now + 3600, reason: 'silence_all' }, cameras: [] },
      ledger: { entries: 261, skipped_lines: 2, last_error: null, healthy: true },
      homekit: { available: hkState !== 'disabled' && hkState !== 'error', enabled: hkState !== 'disabled',
        paired: hkState === 'paired', pairings: hkState === 'paired' ? 2 : 0,
        status: hkState, config_number: 7, accessory_count: 6,
        identity_regenerated: false, error: hkState === 'error' ? 'binding HAP port 51826: address in use' : null,
        paired_data_preserved: true, message: '' } },
    controls: {
      switches: {
        version: 1, next_camera_aid: 14, next_custom_aid: 104,
        switches: {
          global: { name: '全局通知', type: 'global', target: { kind: 'all', id: '' }, enabled: true, aid: 2 },
          instant_notify: { name: '变动通知', type: 'custom', target: { kind: 'instant', id: '' }, enabled: true, aid: 100 },
          night_off: { name: '夜间关变动', type: 'custom', target: { kind: 'instant', id: '' }, enabled: false, aid: 101 },
          camera_front_door: { name: 'front_door', type: 'camera', target: { kind: 'camera', id: 'front_door' }, enabled: true, aid: 10 },
          camera_living: { name: 'living', type: 'camera', target: { kind: 'camera', id: 'living' }, enabled: false, aid: 13 },
          tg_channel: { name: 'Telegram 渠道', type: 'custom', target: { kind: 'channel', id: 'telegram#0' }, enabled: true, aid: 102 },
        },
        scenes: { away: { name: '离家', enabled: true, aid: 103 } },
        sensors: { front_motion: { name: '前门运动', aid: 104 } },
      },
      instant: { enabled: false, canonical_present: true, canonical_enabled: true,
        legacy_kind_conflict: false, other_instant_off: ['night_off'],
        global_enabled: true, scheduled_enabled: true },
    },
    cameras: { cameras: [
      { id: 'front_door', enabled_in_frigate: true, track_labels: ['person', 'car'], excluded: false, switch_enabled: true, switch_slug: 'camera_front_door' },
      { id: 'garage', enabled_in_frigate: true, track_labels: ['person', 'car'], excluded: false, switch_enabled: true, switch_slug: 'camera_garage' },
      { id: 'backyard', enabled_in_frigate: true, track_labels: ['person', 'cat'], excluded: false, switch_enabled: true, switch_slug: 'camera_backyard' },
      { id: 'living', enabled_in_frigate: true, track_labels: ['person'], excluded: true, switch_enabled: false, switch_slug: 'camera_living' },
    ], source: 'frigate', stale: false },
    recent: [],
    records: makeRecords(o.emptyRecords),
    homekitDetail: {
      available: hkState !== 'disabled' && hkState !== 'error',
      enabled: hkState !== 'disabled', paired: hkState === 'paired',
      pairings: hkState === 'paired' ? 2 : 0, status: hkState,
      config_number: 7, accessory_count: 6, identity_regenerated: !!o.identityRegenerated,
      error: hkState === 'error' ? 'binding HAP port 51826: address in use' : null,
      paired_data_preserved: true, message: '',
      setup_code: hkState === 'disabled' || hkState === 'error' ? null : '031-45-154',
      setup_uri: hkState === 'disabled' || hkState === 'error' ? null : 'X-HM://0023ISYZAAB12',
      bridge_id: hkState === 'disabled' || hkState === 'error' ? null : 'AA:BB:CC:DD:EE:FF',
      setup_id: 'AB12', port: hkState === 'disabled' || hkState === 'error' ? null : 51826,
      accessories: [
        { aid: 1, slug: 'bridge', name: 'Frigate Notify', kind: 'bridge', model: 'FNP-Bridge', serial: 'FNP-BRIDGE-1', on: null, hidden: false, visible: true, held_back: null },
        { aid: 2, slug: 'global', name: '全局通知', kind: 'switch', model: 'FNP-Switch', serial: 'FNP-global', on: true, hidden: false, visible: true, held_back: null },
        { aid: 10, slug: 'camera_front_door', name: 'front_door', kind: 'switch', model: 'FNP-Switch', serial: 'FNP-camera_front_door', on: true, hidden: false, visible: true, held_back: null },
        { aid: 13, slug: 'camera_living', name: 'living', kind: 'switch', model: 'FNP-Switch', serial: 'FNP-camera_living', on: false, hidden: true, visible: false, held_back: 'hidden' },
        { aid: 103, slug: 'away', name: '离家', kind: 'scene', model: 'FNP-Scene', serial: 'FNP-SCENE-away', on: false, hidden: false, visible: true, held_back: null },
        { aid: 104, slug: 'front_door', name: 'front_door', kind: 'motion_sensor', model: 'FNP-MotionSensor', serial: 'FNP-SENSOR-front_door', on: true, hidden: false, visible: true, held_back: null },
      ],
      warnings: [],
    },
    controlsMqtt: { enabled: true, prefix: 'frigate-notify-plus',
      available_topic: 'frigate-notify-plus/available',
      switch_state_topic: 'frigate-notify-plus/switch/{slug}/state',
      switch_set_topic: 'frigate-notify-plus/switch/{slug}/set',
      scene_state_topic: 'frigate-notify-plus/scene/{slug}/state',
      scene_set_topic: 'frigate-notify-plus/scene/{slug}/set',
      sensor_motion_topic: 'frigate-notify-plus/sensor/{camera}/motion',
      ha_discovery_topics: ['homeassistant/switch/fnp_global/config', 'homeassistant/switch/fnp_camera_front_door/config'],
      retained: [{ topic: 'frigate-notify-plus/switch/global/state', payload: 'ON', retain: true }],
      mqtt: { state: 'connected', healthy: true } },
    migration: { unknown_keys: ['alerts.custom_thing'], unsupported_enabled_profiles: ['matrix#0'],
      cut_face_hits: [{ code: 'matrix_e2ee', detail: 'raw', blocking_at_ga: false }],
      env_managed: [], validation_errors: [], notes: [] },
  };
}

async function mock(page, o) {
  const s = seed(o);
  if (o.unconfigured) {
    s.caps.default_mode = 'simple';
    s.config.typed.frigate.server = ''; s.config.typed.frigate.username = ''; s.config.typed.frigate.password_set = false;
    s.config.typed.frigate.mqtt_enabled = false;
    s.config.typed.frigate.mqtt_server = '';
    s.config.typed.profiles = [];
    s.caps.enabled_profiles = [];
    s.status.connection = { frigate_server_configured: false, mqtt_configured: false, healthy: false,
      mqtt: { state: 'disconnected', disconnected_for_secs: null, subscriptions_confirmed: false } };
    s.status.channels = [];
    s.cameras = { cameras: [], source: 'unconfigured', configured: false, cached: false };
    s.recent = []; s.records = [];
  }
  await page.route('**/api/**', async (route) => {
    const url = new URL(route.request().url());
    const p = url.pathname;
    const json = (body, status = 200) =>
      route.fulfill({ status, contentType: 'application/json', body: JSON.stringify(body) });
    if (route.request().method() !== 'GET') {
      if (p.includes('/channels/')) return json({ status: 'sent', outcome: { detail: 'ok' } });
      if (p.endsWith('/config/replay-preview')) return json({
        total: 42, window_hours: 168, read_only: true,
        counts: { original_sent: 30, original_suppressed: 10, original_held: 2,
          replay_sent: 24, replay_suppressed: 14, replay_held: 1,
          replay_unknown: 3, changed: 5 },
        diffs: [
          { id: 'rec7', camera: 'front_door', label: 'person', ts: now - 5400,
            original: 'sent', original_reason: null,
            replay: 'suppressed', replay_reason: 'zone_blocked', unknown_dimensions: [] },
          { id: 'rec9', camera: 'garage', label: 'car', ts: now - 9000,
            original: 'sent', original_reason: null,
            replay: 'unknown', replay_reason: null,
            unknown_dimensions: ['score', 'threat'] },
          { id: 'rec11', camera: 'backyard', label: 'cat', ts: now - 12600,
            original: 'suppressed', original_reason: 'cooldown',
            replay: 'sent', replay_reason: null, unknown_dimensions: [] },
        ],
      });
      if (p.endsWith('/feedback')) return json({ status: 'ok' });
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
      const byDec = Object.fromEntries(countBy('decision').map((x) => [x.key, x.count]));
      return json({ total: rows.length, sent: (byDec.sent ?? 0) + (byDec.partial ?? 0),
        suppressed: byDec.suppressed ?? 0, failed: byDec.failed ?? 0, held: byDec.held ?? 0,
        by_kind: countBy('kind'), by_decision: countBy('decision'),
        by_reason: [], by_camera: [], by_label: [], by_source: [] });
    }
    if (p.endsWith('/capabilities')) return json(s.caps);
    if (p.endsWith('/config')) return json(s.config);
    if (p.endsWith('/status')) return json(s.status);
    if (p.endsWith('/controls')) return json(s.controls);
    if (p.endsWith('/cameras')) return json(s.cameras);
    if (p.endsWith('/recent')) return json({ recent: s.recent });
    if (p.includes('/records/')) {
      const id = p.split('/records/')[1];
      const row = s.records.find((r) => r.id === id);
      return row ? json(row) : json({ status: 'error', code: 'not_found' }, 404);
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
    if (p.endsWith('/controls/homekit')) return json(s.homekitDetail);
    if (p.endsWith('/controls/mqtt')) return json(s.controlsMqtt);
    if (p.endsWith('/controls/scenes')) return json({ scenes: [] });
    if (p.endsWith('/controls/sensors')) return json({ sensors: {}, motion_reset_seconds: 60 });
    if (p.endsWith('/channels')) return json({ channels: [] });
    if (p.endsWith('/delivery/retry-queue')) return json({ enabled: true, total: 0, entries: [], backfill: { state: 'disabled' } });
    if (p.endsWith('/backup')) return json({ backups: [], retention: 7 });
    if (p.endsWith('/update-check')) return json({ current: 'v1.0.0-rc.2', latest: 'v1.0.0-rc.2', update_available: false, release_url: '', checked_at: null, error: '' });
    if (p.endsWith('/mute')) return json({ global: { active: false }, cameras: [] });
    if (p.endsWith('/actions/status')) return json({ enabled: false });
    if (p.endsWith('/delivery_queue')) return json({ delivery_queue: { enabled: true, total: 0, entries: [] }, mqtt_backfill: { enabled: false } });
    if (p.endsWith('/backups/sealed/info')) return json({ homekit_present: true, includes: [] });
    if (p.endsWith('/backups')) return json({ backups: [], retention: 7 });
    return json({ status: 'error', code: 'not_found' }, 404);
  });
}

const chrome = process.env.CHROME
  ?? join(homedir(), '.cache/ms-playwright/chromium_headless_shell-1259/chrome-headless-shell-linux64/chrome-headless-shell');
const browser = await chromium.launch({ executablePath: chrome });

const shots = [
  ['01-homekit-unpaired-zh-light-desktop', '/advanced/homekit', {}],
  ['02-homekit-paired-zh-dark-desktop', '/advanced/homekit', { hkState: 'paired', theme: 'dark' }],
  ['03-homekit-unpaired-en-light-desktop', '/advanced/homekit', { lang: 'en' }],
  ['04-homekit-paired-en-dark-mobile', '/advanced/homekit', { hkState: 'paired', lang: 'en', theme: 'dark', mobile: true }],
  ['05-homekit-unpaired-zh-light-mobile', '/advanced/homekit', { mobile: true }],
  ['06-homekit-disabled-zh-light-desktop', '/advanced/homekit', { hkState: 'disabled' }],
  ['07-homekit-error-zh-dark-desktop', '/advanced/homekit', { hkState: 'error', theme: 'dark' }],
  ['08-homekit-forget-confirm', '/advanced/homekit', { hkState: 'paired' }, async (page) => {
    await page.getByRole('button', { name: /忘记|Forget/ }).first().click();
    await page.waitForTimeout(400);
  }],
  ['09-homekit-reset-confirm-mobile', '/advanced/homekit', { hkState: 'paired', mobile: true }, async (page) => {
    await page.getByRole('button', { name: /重置|Reset/ }).first().click();
    await page.waitForTimeout(400);
  }],
  ['10-topology-homekit-paired-light', '/advanced/link', { hkState: 'paired' }],
  ['11-topology-homekit-unpaired-dark-mobile', '/advanced/link', { theme: 'dark', mobile: true }],
  ['12-first-run-wizard-zh-light', '/', { unconfigured: true, firstRun: true }],
  ['13-first-run-wizard-en-dark-mobile', '/', { unconfigured: true, firstRun: true, lang: 'en', theme: 'dark', mobile: true }],
  ['14-first-run-cameras-unconfigured', '/simple/cameras', { unconfigured: true, simple: true }],
  ['15-simple-cameras-switches-light', '/simple/cameras', { simple: true }],
  ['16-simple-home-carbon-dark', '/simple/home', { simple: true, theme: 'dark' }],
  ['17-advanced-overview-carbon-light-default', '/advanced', {}],
  ['18-advanced-overview-carbon-system-dark', '/advanced', { theme: 'system', scheme: 'dark' }],
  ['19-advanced-overview-carbon-system-light', '/advanced', { theme: 'system', scheme: 'light' }],
  ['20-homekit-identity-regenerated', '/advanced/homekit', { identityRegenerated: true }],
];

for (const [name, path, o, act] of shots) {
  const ctx = await browser.newContext({
    viewport: o.mobile ? { width: 390, height: 844 } : { width: 1440, height: 1000 },
    colorScheme: o.scheme ?? (o.theme === 'dark' ? 'dark' : 'light'),
  });
  const page = await ctx.newPage();
  await page.addInitScript((o) => {
    if (!o.firstRun) {
      localStorage.setItem('fnp_mode_v1', o.simple ? 'simple' : 'advanced');
      localStorage.setItem('fnp_wizard_done_v1', '1');
    }
    if (o.theme) localStorage.setItem('fnp_theme_v1', o.theme);
    if (o.lang) localStorage.setItem('fnp_lang_v1', o.lang);
  }, o);
  await mock(page, o);
  await page.goto(base + path, { waitUntil: 'networkidle' });
  await page.waitForTimeout(700);
  if (act) await act(page);
  await page.screenshot({ path: join(out, name + '.png'), fullPage: !o.mobile && !act });
  console.log(name, page.url());
  await ctx.close();
}
await browser.close();
server.close();
console.log('done ->', out);
