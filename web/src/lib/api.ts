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
};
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
};
