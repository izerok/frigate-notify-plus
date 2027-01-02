export class ApiError extends Error {
  status: number; code: string; paths: string[];
  constructor(status: number, code: string, message: string, paths: string[] = []) {
    super(message); this.status = status; this.code = code; this.paths = paths;
  }
}
async function req<T>(path: string, init?: RequestInit): Promise<T> {
  let res: Response;
  try {
    res = await fetch(path, { credentials: 'same-origin', headers: { 'content-type': 'application/json' }, ...init });
  } catch {
    throw new ApiError(0, 'network_error', 'network_error');
  }
  const text = await res.text();
  let data: any = null;
  try { data = text ? JSON.parse(text) : null; } catch { /* non-json */ }
  if (!res.ok) throw new ApiError(res.status, data?.code ?? 'http_error', data?.message ?? text ?? res.statusText, data?.paths ?? []);
  return data as T;
}
export const api = {
  capabilities: () => req<any>('/api/v1/capabilities'),
  config: () => req<any>('/api/v1/config'),
  status: () => req<any>('/api/v1/status'),
  controls: () => req<any>('/api/v1/controls'),
  cameras: () => req<any>('/api/v1/cameras'),
  recent: (limit = 8) => req<any>(`/api/v1/recent?limit=${limit}`),
  records: (qs: string) => req<any>(`/api/v1/records?${qs}`),
  summaries: () => req<any>('/api/v1/summaries'),
  migration: () => req<any>('/api/v1/migration-report'),
  patchSimple: (version: string, changes: Record<string, unknown>, onlyIfMissing: string[] = [], clear: string[] = []) =>
    req<any>('/api/v1/config/simple', { method: 'PATCH', body: JSON.stringify({ version, changes, only_if_missing: onlyIfMissing, clear }) }),
  patchAdvanced: (version: string, changes: Record<string, unknown>, clear: string[] = []) =>
    req<any>('/api/v1/config/advanced', { method: 'PATCH', body: JSON.stringify({ version, changes, clear }) }),
  recordDetail: (id: string) => req<any>(`/api/v1/records/${encodeURIComponent(id)}`),
  ledgerSummary: (qs: string) => req<any>(`/api/v1/ledger/summary?${qs}`),
  replayPreview: (body: Record<string, unknown>) =>
    req<any>('/api/v1/config/replay-preview', { method: 'POST', body: JSON.stringify(body) }),
  feedback: (ledgerId: string, verdict: string) =>
    req<any>('/api/v1/feedback', { method: 'POST', body: JSON.stringify({ ledger_id: ledgerId, verdict }) }),
  setInstant: (enabled: boolean) => req<any>('/api/v1/controls/instant', { method: 'POST', body: JSON.stringify({ enabled }) }),
  setSwitch: (slug: string, enabled: boolean) => req<any>(`/api/v1/controls/switches/${encodeURIComponent(slug)}`, { method: 'POST', body: JSON.stringify({ enabled }) }),
  reconcile: () => req<any>('/api/v1/controls/cameras/reconcile', { method: 'POST', body: '{}' }),
  probe: (body: Record<string, unknown>) => req<any>('/api/v1/connection/probe', { method: 'POST', body: JSON.stringify(body) }),
  channelTest: (provider: string, fields: Record<string, unknown>, index = 0) =>
    req<any>(`/api/v1/channels/${provider}/test`, { method: 'POST', body: JSON.stringify({ index, fields }) }),
  runSummary: (id: string, body: Record<string, unknown> = {}) =>
    req<any>(`/api/v1/summaries/${encodeURIComponent(id)}/run`, { method: 'POST', body: JSON.stringify(body) }),
  login: (password: string) => req<any>('/api/v1/auth/login', { method: 'POST', body: JSON.stringify({ password }) }),
  logout: () => req<any>('/api/v1/auth/logout', { method: 'POST', body: '{}' }),
  setPassword: (current: string | null, next: string) =>
    req<any>('/api/v1/auth/password', { method: 'POST', body: JSON.stringify({ current, new: next }) }),
  disablePassword: (current: string) =>
    req<any>('/api/v1/auth/disable', { method: 'POST', body: JSON.stringify({ current }) }),
  // ---- M2 existing endpoints wired in M3-E (noise / export /
  // scenes / per-switch schedules) ----
  feedbackNoise: (windowDays: number, minSamples?: number) =>
    req<any>(`/api/v1/feedback/noise?window_days=${windowDays}`
      + (minSamples ? `&min_samples=${minSamples}` : '')),
  scenes: () => req<any>('/api/v1/controls/scenes'),
  saveScene: (slug: string | null, body: Record<string, unknown>) =>
    req<any>(slug ? `/api/v1/controls/scenes/${encodeURIComponent(slug)}`
      : '/api/v1/controls/scenes',
      { method: 'POST', body: JSON.stringify(body) }),
  deleteScene: (slug: string) =>
    req<any>(`/api/v1/controls/scenes/${encodeURIComponent(slug)}`, { method: 'DELETE' }),
  activateScene: (slug: string, enabled: boolean) =>
    req<any>(`/api/v1/controls/scenes/${encodeURIComponent(slug)}/activate`,
      { method: 'POST', body: JSON.stringify({ enabled }) }),
  switchSchedule: (slug: string) =>
    req<any>(`/api/v1/controls/schedule/${encodeURIComponent(slug)}`),
  saveSwitchSchedule: (slug: string, schedule: unknown[]) =>
    req<any>(`/api/v1/controls/schedule/${encodeURIComponent(slug)}`,
      { method: 'POST', body: JSON.stringify({ schedule }) }),
  // ---- M3 contract endpoints (backend alignment is the
  // integration lane's job; UI degrades honestly on 404 instead
  // of faking state) ----
  // GET /api/v1/channels -> {channels:[{provider,supported,
  //   profiles:[{index,enabled}]}]}; POST {provider} creates a
  //   new profile and returns it.
  channelsMeta: () => req<any>('/api/v1/channels'),
  createChannelProfile: (provider: string) =>
    req<any>('/api/v1/channels', { method: 'POST', body: JSON.stringify({ provider }) }),
  // GET /api/v1/delivery/retry-queue -> {enabled,total,entries:[
  //   {id,provider,index,camera,label,title,attempts,created_at,
  //    next_retry_at,expires_at,last_error,status}]}
  retryQueue: () => req<any>('/api/v1/delivery/retry-queue'),
  retryQueueRetry: (id: string) =>
    req<any>(`/api/v1/delivery/retry-queue/${encodeURIComponent(id)}/retry`,
      { method: 'POST', body: '{}' }),
  retryQueueCancel: (id: string) =>
    req<any>(`/api/v1/delivery/retry-queue/${encodeURIComponent(id)}`,
      { method: 'DELETE' }),
  // GET /api/v1/backup -> {backups:[{name,created_at,size_bytes,
  //   includes_secrets}],retention}; POST creates one;
  // GET /api/v1/backup/{name} downloads; DELETE removes;
  // POST /api/v1/backup/restore {name} or multipart file=...;
  // POST /api/v1/backup/export-encrypted {password,include_auth}
  //   returns the encrypted file as an attachment.
  backupList: () => req<any>('/api/v1/backup'),
  backupCreate: () => req<any>('/api/v1/backup', { method: 'POST', body: '{}' }),
  backupDelete: (name: string) =>
    req<any>(`/api/v1/backup/${encodeURIComponent(name)}`, { method: 'DELETE' }),
  backupRestore: (name: string) =>
    req<any>('/api/v1/backup/restore',
      { method: 'POST', body: JSON.stringify({ name }) }),
  // GET /api/v1/update-check -> {current,latest,update_available,
  //   release_url,checked_at,error}
  updateCheck: () => req<any>('/api/v1/update-check'),
  // ---- M4 HomeKit (authenticated detail; setup code/URI only
  // ever come from here, never from capabilities) ----
  homekit: () => req<any>('/api/v1/controls/homekit'),
  homekitForget: () => req<any>('/api/v1/controls/homekit/forget-pairings',
    { method: 'POST', body: JSON.stringify({ confirm: true }) }),
  homekitReset: () => req<any>('/api/v1/controls/homekit/reset-identity',
    { method: 'POST', body: JSON.stringify({ confirm: true }) }),
  controlsMqtt: () => req<any>('/api/v1/controls/mqtt'),
};

/** Download an attachment endpoint (ledger export, backup,
 * encrypted export). Filename comes from Content-Disposition when
 * the server provides one. Throws ApiError like req(). */
export async function download(path: string, init?: RequestInit): Promise<string> {
  let res: Response;
  try {
    res = await fetch(path, { credentials: 'same-origin', ...init });
  } catch {
    throw new ApiError(0, 'network_error', 'network_error');
  }
  if (!res.ok) {
    const text = await res.text().catch(() => '');
    let data: any = null;
    try { data = text ? JSON.parse(text) : null; } catch { /* non-json */ }
    throw new ApiError(res.status, data?.code ?? 'http_error',
      data?.message ?? text ?? res.statusText, data?.paths ?? []);
  }
  const disp = res.headers.get('content-disposition') ?? '';
  const name = /filename="?([^";]+)"?/.exec(disp)?.[1] ?? 'download';
  const blob = await res.blob();
  const a = document.createElement('a');
  a.href = URL.createObjectURL(blob);
  a.download = name;
  a.click();
  URL.revokeObjectURL(a.href);
  return name;
}
export const COMMON = ['telegram', 'bark', 'ntfy', 'gotify', 'discord', 'smtp', 'webhook'];
export const MORE = ['pushover', 'apprise_api', 'mattermost', 'matrix', 'signal'];
// Proper nouns only; every user-facing sentence lives in i18n.ts so
// the vocabulary audit covers it (SPEC §1.4).
export const CHANNEL_NAMES: Record<string, string> = {
  telegram: 'Telegram', bark: 'Bark', ntfy: 'ntfy', gotify: 'Gotify', discord: 'Discord',
  smtp: 'SMTP', webhook: 'Webhook', pushover: 'Pushover', apprise_api: 'Apprise',
  mattermost: 'Mattermost', matrix: 'Matrix', signal: 'Signal',
};
export interface FieldDef {
  key: string;
  type: 'text' | 'password' | 'number' | 'checkbox' | 'textarea';
  required?: boolean;
  hint?: string;
  /** UI prefill for a not-yet-created profile; never patched as a
   * change on its own (dirty-only). */
  defaultValue?: string | number | boolean;
  /** Backend masks this field as {set} even though it is not a
   * password input (chatid/topic): empty input means keep. */
  masked?: boolean;
}
export const CHANNEL_FIELDS: Record<string, FieldDef[]> = {
  telegram: [
    { key: 'token', type: 'password', required: true, hint: 'BotFather' },
    { key: 'chatid', type: 'number', required: true, masked: true },
  ],
  bark: [
    { key: 'device_key', type: 'password', required: true },
    { key: 'server', type: 'text', hint: 'https://api.day.app' },
  ],
  ntfy: [
    { key: 'server', type: 'text', required: true, hint: 'https://ntfy.sh' },
    { key: 'topic', type: 'text', required: true, masked: true },
  ],
  gotify: [
    { key: 'server', type: 'text', required: true },
    { key: 'token', type: 'password', required: true },
  ],
  discord: [{ key: 'webhook', type: 'password', required: true }],
  smtp: [
    { key: 'server', type: 'text', required: true },
    { key: 'port', type: 'number', defaultValue: 25 },
    { key: 'from', type: 'text', required: true },
    { key: 'recipient', type: 'text', required: true },
    { key: 'user', type: 'text' },
    { key: 'password', type: 'password' },
    { key: 'tls', type: 'checkbox' },
  ],
  webhook: [{ key: 'server', type: 'text', required: true, masked: true }],
  // M3 five (simple minimal fields = fnp-config
  // simple_minimal_fields; full field sets live in
  // CHANNEL_ADV_FIELDS for the advanced page).
  pushover: [
    { key: 'token', type: 'password', required: true },
    { key: 'userkey', type: 'password', required: true },
  ],
  apprise_api: [
    { key: 'server', type: 'text', required: true, hint: 'http://192.168.1.10:8000' },
    { key: 'urls', type: 'textarea', required: true, masked: true },
    { key: 'tags', type: 'text' },
  ],
  mattermost: [
    { key: 'webhook', type: 'password', required: true },
    { key: 'channel', type: 'text' },
  ],
  matrix: [
    { key: 'server', type: 'text', required: true, hint: 'https://matrix.org' },
    { key: 'username', type: 'text', required: true },
    { key: 'password', type: 'password', required: true },
    { key: 'roomid', type: 'text', required: true, masked: true },
  ],
  signal: [
    { key: 'server', type: 'text', required: true, hint: 'http://192.168.1.10:8080' },
    { key: 'account', type: 'text', required: true, masked: true },
    { key: 'recipients', type: 'textarea', required: true, masked: true },
  ],
};

/** Advanced full-field form per provider (SPEC §2.2 投递：渠道
 * 12 渠道全字段）. Keys mirror the fnp-config registry
 * `alerts.<provider>[].*` minus enabled/template/filters/
 * fallback, which the advanced page renders as shared sections.
 * Labels live in the adv dictionary as `f_<key>`. */
export const CHANNEL_ADV_FIELDS: Record<string, FieldDef[]> = {
  telegram: [
    { key: 'token', type: 'password', required: true },
    { key: 'chatid', type: 'number', required: true, masked: true },
    { key: 'message_thread_id', type: 'number' },
    { key: 'send_clip', type: 'checkbox' },
    { key: 'send_clip_after_snapshot', type: 'checkbox' },
    { key: 'clip_max_size', type: 'number' },
    { key: 'clip_transcode', type: 'checkbox' },
    { key: 'clip_transcode_height', type: 'number' },
    { key: 'clip_transcode_bitrate', type: 'text' },
    { key: 'clip_transcode_timeout', type: 'number' },
    { key: 'clip_transcode_vaapi_device', type: 'text' },
    { key: 'buttons_enabled', type: 'checkbox' },
    { key: 'action_buttons', type: 'checkbox' },
  ],
  bark: [
    { key: 'device_key', type: 'password', required: true },
    { key: 'server', type: 'text', hint: 'https://api.day.app' },
    { key: 'group', type: 'text' },
    { key: 'sound', type: 'text' },
    { key: 'level', type: 'text' },
    { key: 'badge', type: 'number' },
    { key: 'icon', type: 'text' },
    { key: 'url', type: 'text' },
    { key: 'update_in_place', type: 'checkbox' },
    { key: 'ack_action', type: 'checkbox' },
  ],
  ntfy: [
    { key: 'server', type: 'text', required: true, hint: 'https://ntfy.sh' },
    { key: 'topic', type: 'text', required: true, masked: true },
    { key: 'headers', type: 'textarea' },
    { key: 'actions_enabled', type: 'checkbox' },
    { key: 'action_buttons', type: 'checkbox' },
  ],
  gotify: [
    { key: 'server', type: 'text', required: true },
    { key: 'token', type: 'password', required: true },
    { key: 'priority', type: 'number' },
    { key: 'actions_enabled', type: 'checkbox' },
    { key: 'action_buttons', type: 'checkbox' },
  ],
  discord: [
    { key: 'webhook', type: 'password', required: true },
    { key: 'disable_embed', type: 'checkbox' },
  ],
  smtp: [
    { key: 'server', type: 'text', required: true },
    { key: 'port', type: 'number', defaultValue: 25 },
    { key: 'from', type: 'text', required: true },
    { key: 'recipient', type: 'text', required: true },
    { key: 'user', type: 'text' },
    { key: 'password', type: 'password' },
    { key: 'tls', type: 'checkbox' },
    { key: 'authtype', type: 'text' },
    { key: 'thread', type: 'checkbox' },
    { key: 'msguuid', type: 'checkbox' },
  ],
  webhook: [
    { key: 'server', type: 'text', required: true, masked: true },
    { key: 'method', type: 'text', hint: 'POST' },
    { key: 'params', type: 'textarea' },
    { key: 'headers', type: 'textarea' },
  ],
  pushover: [
    { key: 'token', type: 'password', required: true },
    { key: 'userkey', type: 'password', required: true },
    { key: 'devices', type: 'text' },
    { key: 'sound', type: 'text' },
    { key: 'priority', type: 'number' },
    { key: 'retry', type: 'number' },
    { key: 'expire', type: 'number' },
    { key: 'ttl', type: 'number' },
  ],
  apprise_api: [
    { key: 'server', type: 'text', required: true },
    { key: 'urls', type: 'textarea', required: true, masked: true },
    { key: 'tags', type: 'text' },
    { key: 'token', type: 'password' },
  ],
  mattermost: [
    { key: 'webhook', type: 'password', required: true },
    { key: 'channel', type: 'text' },
    { key: 'username', type: 'text' },
    { key: 'priority', type: 'text' },
    { key: 'headers', type: 'textarea' },
  ],
  matrix: [
    { key: 'server', type: 'text', required: true, hint: 'https://matrix.org' },
    { key: 'username', type: 'text', required: true },
    { key: 'password', type: 'password', required: true },
    { key: 'roomid', type: 'text', required: true, masked: true },
  ],
  signal: [
    { key: 'server', type: 'text', required: true },
    { key: 'account', type: 'text', required: true, masked: true },
    { key: 'recipients', type: 'textarea', required: true, masked: true },
  ],
};
/** Providers whose registry carries ignoressl (all but bark /
 * telegram / discord / pushover). */
export const CHANNEL_IGNORESSL = [
  'ntfy', 'gotify', 'smtp', 'webhook', 'apprise_api', 'mattermost', 'matrix', 'signal',
];
