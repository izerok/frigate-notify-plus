export class ApiError extends Error {
  status: number; code: string; paths: string[];
  constructor(status: number, code: string, message: string, paths: string[] = []) {
    super(message); this.status = status; this.code = code; this.paths = paths;
  }
}
async function req<T>(path: string, init?: RequestInit): Promise<T> {
  const res = await fetch(path, { credentials: 'same-origin', headers: { 'content-type': 'application/json' }, ...init });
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
  setInstant: (enabled: boolean) => req<any>('/api/v1/controls/instant', { method: 'POST', body: JSON.stringify({ enabled }) }),
  setSwitch: (slug: string, enabled: boolean) => req<any>(`/api/v1/controls/switches/${encodeURIComponent(slug)}`, { method: 'POST', body: JSON.stringify({ enabled }) }),
  reconcile: () => req<any>('/api/v1/controls/cameras/reconcile', { method: 'POST', body: '{}' }),
  probe: (body: Record<string, unknown>) => req<any>('/api/v1/connection/probe', { method: 'POST', body: JSON.stringify(body) }),
  channelTest: (provider: string, fields: Record<string, unknown>) =>
    req<any>(`/api/v1/channels/${provider}/test`, { method: 'POST', body: JSON.stringify({ index: 0, fields }) }),
  runSummary: (id: string) => req<any>(`/api/v1/summaries/${encodeURIComponent(id)}/run`, { method: 'POST', body: '{}' }),
  login: (password: string) => req<any>('/api/v1/auth/login', { method: 'POST', body: JSON.stringify({ password }) }),
  logout: () => req<any>('/api/v1/auth/logout', { method: 'POST', body: '{}' }),
  setPassword: (current: string | null, next: string) =>
    req<any>('/api/v1/auth/password', { method: 'POST', body: JSON.stringify({ current, new: next }) }),
};
export const COMMON = ['telegram', 'bark', 'ntfy', 'gotify', 'discord', 'smtp', 'webhook'];
export const MORE = ['pushover', 'apprise_api', 'mattermost', 'matrix', 'signal'];
export const CHANNEL_NAMES: Record<string, string> = {
  telegram: 'Telegram', bark: 'Bark', ntfy: 'ntfy', gotify: 'Gotify', discord: 'Discord',
  smtp: 'SMTP', webhook: 'Webhook', pushover: 'Pushover', apprise_api: 'Apprise',
  mattermost: 'Mattermost', matrix: 'Matrix', signal: 'Signal',
};
export interface FieldDef { key: string; label: string; labelZh?: string; type: 'text' | 'password' | 'number' | 'checkbox' | 'textarea'; required?: boolean; hint?: string }
export const CHANNEL_FIELDS: Record<string, FieldDef[]> = {
  telegram: [
    { key: 'token', label: 'Bot Token', type: 'password', required: true, hint: 'BotFather' },
    { key: 'chatid', label: 'Chat ID', type: 'number', required: true },
  ],
  bark: [
    { key: 'device_key', label: 'Device Key', type: 'password', required: true },
    { key: 'server', label: 'Server', labelZh: '服务器地址', type: 'text', hint: 'https://api.day.app' },
  ],
  ntfy: [
    { key: 'server', label: 'Server', labelZh: '服务器地址', type: 'text', required: true, hint: 'https://ntfy.sh' },
    { key: 'topic', label: 'Topic', labelZh: '主题', type: 'text', required: true },
  ],
  gotify: [
    { key: 'server', label: 'Server', labelZh: '服务器地址', type: 'text', required: true },
    { key: 'token', label: 'Token', type: 'password', required: true },
  ],
  discord: [{ key: 'webhook', label: 'Webhook URL', type: 'password', required: true }],
  smtp: [
    { key: 'server', label: 'SMTP Server', labelZh: '邮件服务器', type: 'text', required: true },
    { key: 'port', label: 'Port', labelZh: '端口', type: 'number' },
    { key: 'from', label: 'From', labelZh: '发件人', type: 'text', required: true },
    { key: 'recipient', label: 'Recipient', labelZh: '收件人', type: 'text', required: true },
    { key: 'user', label: 'User', labelZh: '账号', type: 'text' },
    { key: 'password', label: 'Password', labelZh: '密码', type: 'password' },
    { key: 'tls', label: 'TLS', type: 'checkbox' },
  ],
  webhook: [{ key: 'server', label: 'URL', labelZh: '地址', type: 'text', required: true }],
};
export const CHANNEL_HELP: Record<string, { zh: string; en: string }> = {
  telegram: { zh: '在 Telegram 里找 BotFather 建一个机器人，它会给你 Token；给机器人发一句话，就能拿到 Chat ID。', en: 'Create a bot with BotFather in Telegram to get a token. Message the bot once to get your Chat ID.' },
  bark: { zh: '打开 Bark App，首页就能看到 Device Key。', en: 'Open the Bark app; the Device Key is on its home screen.' },
  ntfy: { zh: '填 ntfy 服务器地址和你订阅的主题名。', en: 'Enter the ntfy server address and the topic you subscribe to.' },
  gotify: { zh: '在 Gotify 里新建一个应用，把它的 Token 填进来。', en: 'Create an application in Gotify and paste its token here.' },
  discord: { zh: '在 Discord 频道设置里新建一个 Webhook，把地址填进来。', en: 'Create a webhook in your Discord channel settings and paste its address here.' },
  smtp: { zh: '填你的邮箱服务器。收件人填想收到通知的邮箱。', en: 'Enter your mail server. The recipient is the mailbox that should get alerts.' },
  webhook: { zh: '变动时会向这个地址发一条请求。', en: 'Movement alerts are posted to this address.' },
};
