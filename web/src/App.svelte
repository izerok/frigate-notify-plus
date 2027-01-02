<script lang="ts">
  import Icon from './lib/Icon.svelte';
  import Advanced from './lib/Advanced.svelte';
  import { ADV_GROUPS, advPath, advPathForCategory, advGroupOf } from './lib/advanced';
  import { api, ApiError, COMMON, MORE, CHANNEL_NAMES, CHANNEL_FIELDS } from './lib/api';
  import { dict, fmt, type Lang, type SimpleKey, type AdvKey } from './lib/i18n';

  const ls = {
    get(k: string) { try { return localStorage.getItem(k); } catch { return null; } },
    set(k: string, v: string) { try { localStorage.setItem(k, v); } catch { /* private mode */ } },
    del(k: string) { try { localStorage.removeItem(k); } catch { /* ignore */ } },
  };

  let lang = $state<Lang>(ls.get('fnp_lang_v1') === 'en' ? 'en' : 'zh');
  const t = (k: SimpleKey, vars: Record<string, string | number> = {}) => fmt(dict[lang].simple[k], vars);
  const ta = (k: AdvKey) => dict[lang].adv[k];
  // Carbon theme: new installs / no stored preference default to
  // light; an explicitly chosen preference is never overwritten.
  // 'system' leaves data-theme unset so the CSS media query
  // tracks prefers-color-scheme live.
  const storedTheme = ls.get('fnp_theme_v1');
  // Legacy theme names map onto light/dark/system by keyword
  // instead of all collapsing to light.
  let theme = $state(
    storedTheme === 'dark' || storedTheme === 'system' || storedTheme === 'light'
      ? storedTheme
      : storedTheme?.includes('dark') ? 'dark'
      : storedTheme?.includes('system') || storedTheme?.includes('auto') ? 'system'
      : 'light');
  function applyTheme(persist = true) {
    if (theme === 'light' || theme === 'dark') document.documentElement.dataset.theme = theme;
    else delete document.documentElement.dataset.theme;
    if (persist) ls.set('fnp_theme_v1', theme);
  }
  applyTheme(false);

  let route = $state(location.pathname + location.hash);
  let caps = $state<any>(null);
  let cfg = $state<any>(null);       // GET /config body
  let status = $state<any>(null);
  let controls = $state<any>(null);
  let cams = $state<any>(null);
  let recent = $state<any[]>([]);
  let summaries = $state<any[]>([]);
  let todaySent = $state<number | null>(null);
  let loadError = $state('');
  let booted = $state(false);
  let toast = $state<{ text: string; ok: boolean } | null>(null);
  let toastTimer: ReturnType<typeof setTimeout> | undefined;
  function showToast(text: string, ok = true) {
    toast = { text, ok };
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => (toast = null), 4200);
  }

  const typed = $derived(cfg?.typed ?? null);
  const instant = $derived(controls?.instant ?? status?.switches?.instant ?? null);
  const globalOn = $derived(instant?.global_enabled ?? status?.switches?.global ?? true);
  const scheduledGateOn = $derived(instant?.scheduled_enabled ?? status?.switches?.scheduled ?? true);
  const profiles = $derived<any[]>(typed?.profiles ?? []);
  const enabledProfiles = $derived(profiles.filter((p) => p.enabled));
  // A channel can send only when the backend catalogue says so
  // (M3 flips the five); before that they stay later-version and
  // are never counted as sendable.
  const channelSupported = (provider: string) => {
    const cat = (caps?.channels ?? []).find((c: any) => c.provider === provider);
    if (cat && typeof cat.supported === 'boolean') return cat.supported;
    const prof = profiles.find((x) => x.provider === provider);
    if (prof && typeof prof.supported === 'boolean') return prof.supported;
    // Metadata unavailable: unknown is not sendable (never
    // fake-open the common seven on a failed caps fetch).
    return false;
  };
  const enabledSupported = $derived(enabledProfiles.filter((p) => channelSupported(p.provider)));
  const enabledLater = $derived(enabledProfiles.filter((p) => !channelSupported(p.provider)));
  const healthy = $derived(!!status?.connection?.healthy);
  const serverConfigured = $derived(!!typed?.frigate?.server);
  const channelBad = $derived((status?.channels ?? []).some((c: any) => c.enabled && channelSupported(c.provider) && c.last_status === 'failed'));
  const mode = $derived(route.startsWith('/advanced') ? 'advanced' : 'simple');
  const page = $derived.by(() => {
    const p = route.split('#')[0];
    if (p.startsWith('/advanced')) return 'advanced';
    if (p.startsWith('/wizard')) return 'wizard';
    const seg = p.replace('/simple/', '').replace('/simple', '') || 'home';
    return ['home', 'connect', 'cameras', 'channels', 'push'].includes(seg) ? seg : 'home';
  });
  const wizardStep = $derived(Math.min(4, Math.max(1, parseInt(route.split('/')[2] ?? '1') || 1)));
  const advPage = $derived.by(() => {
    const seg = route.split('#')[0].replace('/advanced/', '').replace('/advanced', '');
    return seg || 'overview';
  });
  // Advanced rule-page drafts register their dirty state and
  // save/discard handlers so the one navigation guard covers them.
  let advDirty = $state(false);
  let advSave: (() => Promise<void>) | null = null;
  let advDiscard: (() => void) | null = null;

  // Mode fact source is the route; localStorage mirrors the last
  // visited mode and only decides where `/` lands. Deep links
  // reconcile the mirror so the next `/` does not bounce modes.
  function reconcileMode(path: string) {
    if (path.startsWith('/advanced')) ls.set('fnp_mode_v1', 'advanced');
    else if (path.startsWith('/simple') || path.startsWith('/wizard')) ls.set('fnp_mode_v1', 'simple');
  }
  function navigate(path: string) {
    history.pushState(null, '', path);
    route = path;
    reconcileMode(path);
    const hash = path.split('#')[1];
    if (hash) {
      setTimeout(() => document.getElementById(hash)?.scrollIntoView({ block: 'start' }), 60);
    } else {
      window.scrollTo(0, 0);
    }
  }
  addEventListener('popstate', () => {
    const target = location.pathname + location.hash;
    if (anyDirty && target.split('#')[0] !== route.split('#')[0]) {
      // Stay on the current page until the user decides; the
      // pending action re-navigates to the popstate target.
      history.pushState(null, '', route);
      pendingAction = { run: () => navigate(target) };
      return;
    }
    route = target;
    reconcileMode(target);
  });
  addEventListener('beforeunload', (e) => {
    if (anyDirty) e.preventDefault();
  });

  // ---------- forms (dirty-tracked) ----------
  let connectForm = $state<any>({ server: '', username: '', password: '', mqttServer: '', mqttPort: 1883, mqttUser: '', mqttPass: '', mqttPrefix: 'frigate', showMsg: false });
  let probe = $state<any>(null);
  let probing = $state(false);
  let objectSel = $state<string[]>(['person', 'car']);
  let chanSel = $state('telegram');
  let chanForm = $state<Record<string, any>>({});
  let chanEnabled = $state(false);
  let pushForm = $state<any>({ enabled: false, times: ['08:00'], repeat: 'daily', weekdays: [1], counts: true, snapshots: false, heartbeat: true, attach: true });
  let snapshots0 = $state<Record<string, string>>({});
  const snap = (o: unknown) => JSON.stringify(o);
  function markClean() {
    snapshots0 = {
      connect: snap(connectForm), objects: snap(objectSel),
      channel: snap({ f: chanForm, e: chanEnabled, s: chanSel }), push: snap(pushForm),
    };
  }
  const dirtyPage = $derived.by(() => {
    if (!booted) return '';
    if (page === 'connect' && snap(connectForm) !== snapshots0.connect) return 'connect';
    if (page === 'cameras' && snap(objectSel) !== snapshots0.objects) return 'cameras';
    if (page === 'channels' && snap({ f: chanForm, e: chanEnabled, s: chanSel }) !== snapshots0.channel) return 'channels';
    if (page === 'push' && snap(pushForm) !== snapshots0.push) return 'push';
    if (page === 'wizard') {
      if (wizardStep === 1 && snap(connectForm) !== snapshots0.connect) return 'connect';
      if (wizardStep === 2 && snap(objectSel) !== snapshots0.objects) return 'cameras';
      if (wizardStep === 3 && snap({ f: chanForm, e: chanEnabled, s: chanSel }) !== snapshots0.channel) return 'channels';
      if (wizardStep === 4 && snap(pushForm) !== snapshots0.push) return 'push';
    }
    return '';
  });
  const anyDirty = $derived(!!dirtyPage || (mode === 'advanced' && advDirty));

  function initForms() {
    const f = typed?.frigate ?? {};
    connectForm = {
      server: f.server ?? '', username: f.username ?? '', password: '',
      mqttServer: f.mqtt_server ?? '', mqttPort: f.mqtt_port ?? 1883,
      mqttUser: f.mqtt_username ?? '', mqttPass: '', mqttPrefix: f.mqtt_topic_prefix || 'frigate',
      showMsg: !!(f.mqtt_server),
    };
    const allow: string[] = typed?.labels_allow ?? [];
    const block: string[] = typed?.labels_block ?? [];
    const managed = ['person', 'car', 'cat', 'dog', 'package'];
    objectSel = managed.filter((l) => (allow.length === 0 || allow.includes(l)) && !block.includes(l));
    if (objectSel.length === 0) objectSel = ['person'];
    const task = (typed?.general?.scheduled_summaries ?? []).find(
      (x: any) => x.simple_managed || x.legacy_derived);
    pushForm = task ? {
      enabled: !!task.enabled, times: task.times?.length ? [...task.times] : ['08:00'],
      repeat: task.repeat_type || 'daily', weekdays: task.weekdays?.length ? [...task.weekdays] : [1],
      counts: task.content_counts !== false, snapshots: !!task.content_snapshots,
      heartbeat: task.content_heartbeat !== false, attach: typed?.general?.attach_snapshot !== false,
    } : { enabled: false, times: ['08:00'], repeat: 'daily', weekdays: [1], counts: true, snapshots: false, heartbeat: true, attach: typed?.general?.attach_snapshot !== false };
    selectChannelRaw(chanSel, true);
    markClean();
  }
  function profileOf(provider: string, index = 0) {
    return profiles.find((p) => p.provider === provider && p.index === index);
  }
  function selectChannelRaw(provider: string, keepSnap = false) {
    chanSel = provider;
    const p = profileOf(provider);
    chanEnabled = !!p?.enabled;
    const form: Record<string, any> = {};
    for (const fd of CHANNEL_FIELDS[provider] ?? []) {
      const v = p?.fields?.[fd.key];
      // Masked marker {set}: empty input means keep (chatid/topic
      // included, not only password fields).
      if (v && typeof v === 'object') form[fd.key] = '';
      else if (v !== undefined && v !== null && v !== '') form[fd.key] = v;
      else form[fd.key] = fd.defaultValue ?? (fd.type === 'checkbox' ? false : '');
    }
    chanForm = form;
    if (!keepSnap) snapshots0 = { ...snapshots0, channel: snap({ f: chanForm, e: chanEnabled, s: chanSel }) };
  }
  function selectChannel(provider: string) {
    if (provider === chanSel) return;
    requestGuarded(() => selectChannelRaw(provider));
  }
  // env-managed fields (MAPPING §4.2.6): read-only with the variable
  // named, never editable-then-409.
  function envFor(path: string): string | null {
    for (const e of cfg?.env_managed ?? []) {
      const p = String(e.path ?? '');
      if (path === p || path.startsWith(p + '.') || path.startsWith(p + '[')
        || p.startsWith(path + '.') || p.startsWith(path + '[')) return String(e.var ?? '');
    }
    return null;
  }
  const fieldLabel = (provider: string, key: string) =>
    t(`field_${provider}_${key}` as SimpleKey);
  const fieldHelp = (provider: string) => t(`help_${provider}` as SimpleKey);

  async function loadAll() {
    caps = await api.capabilities();
    if (caps.auth?.enabled && !caps.auth?.authenticated) { booted = true; return; }
    // Core state (config/status/controls) is fatal if unreadable.
    // Cameras/recent/summaries degrade to honest empty markers:
    // zero configuration is a normal first-run state and must
    // reach the setup wizard, never a "service not ready" wall
    // (rc.1 field report: cameras 503 on an unconfigured install
    // failed the whole boot).
    const [c, s, ct, cm, rc, sm] = await Promise.all([
      api.config(), api.status(), api.controls(),
      api.cameras().catch(() => ({ cameras: [], source: 'unavailable', configured: false })),
      api.recent(8).catch(() => ({ recent: [] })),
      api.summaries().catch(() => ({ summaries: [] })),
    ]);
    cfg = c; status = s; controls = ct; cams = cm; recent = rc.recent ?? []; summaries = sm.summaries ?? [];
    const cfgLang: Lang = c.typed?.general?.language === 'en' ? 'en' : 'zh';
    lang = cfgLang; ls.set('fnp_lang_v1', cfgLang);
    document.documentElement.lang = cfgLang;
    initForms();
    booted = true;
    api.records('kind=alert&decision=sent&limit=500').then((r) => {
      const start = new Date(); start.setHours(0, 0, 0, 0);
      todaySent = (r.records ?? []).filter((x: any) => (x.ts ?? 0) * 1000 >= start.getTime()).length;
    }).catch(() => { todaySent = null; });
  }
  async function boot() {
    try {
      await loadAll();
      if (caps?.auth?.enabled && !caps.auth?.authenticated) return;
      let storedMode = ls.get('fnp_mode_v1');
      if (!storedMode) { storedMode = caps?.default_mode === 'advanced' ? 'advanced' : 'simple'; ls.set('fnp_mode_v1', storedMode); }
      const p = location.pathname;
      if (p === '/' || p === '') {
        const fresh = !serverConfigured && enabledProfiles.length === 0 && !ls.get('fnp_wizard_done_v1');
        if (fresh && storedMode === 'simple') navigate('/wizard/1');
        else navigate(storedMode === 'advanced' ? '/advanced' : '/simple/home');
      }
    } catch (e) {
      // Never surface raw backend English on the simple surface.
      loadError = errText(e);
      booted = true;
    }
  }
  boot();
  setInterval(() => {
    if (document.visibilityState !== 'visible' || !booted || (caps?.auth?.enabled && !caps.auth?.authenticated)) return;
    Promise.all([api.status(), api.controls(), api.recent(8)]).then(([s, ct, rc]) => {
      status = s; controls = ct; recent = rc.recent ?? [];
    }).catch(() => { /* keep last honest state */ });
  }, 20000);

  function refresh() {
    requestGuarded(async () => {
      try { await loadAll(); showToast(t('saved')); } catch (e) { showToast(errText(e), false); }
    });
  }
  // Backend errors are localised by code; raw messages (English,
  // may carry advanced words) never reach the simple surface.
  function errText(e: unknown): string {
    if (e instanceof ApiError) {
      switch (e.code) {
        case 'env_managed': return t('errEnvManaged');
        case 'version_conflict': return t('errVersionConflict');
        case 'external_change': return t('errExternalChange');
        case 'validation_failed': case 'type_mismatch': case 'invalid_labels':
        case 'invalid_scheduled_summaries': case 'null_not_allowed':
        case 'index_out_of_range': case 'duplicate_path': case 'bad_request':
        case 'version_required': case 'clear_not_allowed_simple':
          return t('errValidation');
        case 'out_of_whitelist': return t('errWhitelist');
        case 'unauthorized': case 'login_failed': return t('errUnauthorized');
        case 'not_found': return t('errNotFound');
        case 'unavailable': case 'not_started': return t('errUnavailable');
        case 'network_error': return t('errNetwork');
        case 'auth_failed': return t('errPasswordWrong');
        default: return t('genericError');
      }
    }
    return t('genericError');
  }
  let lastPatch = $state<{ changes: Record<string, unknown>; onlyIfMissing: string[] } | null>(null);
  let conflict = $state<any>(null);
  async function patch(changes: Record<string, unknown>, onlyIfMissing: string[] = []) {
    lastPatch = { changes, onlyIfMissing };
    const out = await api.patchSimple(cfg.version, changes, onlyIfMissing);
    cfg = { ...cfg, version: out.version };
    const [c, s] = await Promise.all([api.config(), api.status()]);
    cfg = c; status = s;
    return out;
  }
  function getPath(root: any, path: string): any {
    const parts = path.replace(/\[(\d+)\]/g, '.$1').split('.');
    let cur = root;
    for (const part of parts) {
      if (cur === null || cur === undefined) return undefined;
      cur = cur[part];
    }
    return cur;
  }
  function displayValue(v: any): string {
    if (v === undefined || v === null || v === '') return t('conflictEmpty');
    if (typeof v === 'object') {
      if ('set' in v) return v.set ? t('conflictSecretSet') : t('conflictEmpty');
      return JSON.stringify(v);
    }
    return String(v);
  }
  // 409 triage (MAPPING §4.3): env-managed is its own message;
  // version/external conflicts keep the user's edits and offer a
  // per-field comparison instead of silently re-reading.
  async function handleSaveError(e: unknown) {
    if (e instanceof ApiError && (e.code === 'version_conflict' || e.code === 'external_change')) {
      try {
        const [latest, s] = await Promise.all([api.config(), api.status()]);
        status = s;
        conflict = { latest, attempt: lastPatch };
        return;
      } catch { /* fall through to toast */ }
    }
    showToast(errText(e), false);
  }
  async function conflictRetry() {
    if (!conflict?.attempt) { conflict = null; return; }
    const attempt = conflict.attempt;
    cfg = conflict.latest;
    conflict = null;
    try {
      await patch(attempt.changes, attempt.onlyIfMissing);
      initForms();
      showToast(t('saved'));
    } catch (e) { await handleSaveError(e); }
  }
  function conflictDiscard() {
    if (conflict) cfg = conflict.latest;
    conflict = null;
    initForms();
  }
  function conflictStay() {
    // User has seen the comparison; adopt the new version token so
    // the next save is a deliberate retry, edits untouched.
    if (conflict) cfg = conflict.latest;
    conflict = null;
  }

  // ---------- save handlers ----------
  async function saveConnect(): Promise<boolean> {
    const f = typed.frigate;
    const changes: Record<string, unknown> = {};
    if (connectForm.server !== f.server) changes['frigate.server'] = connectForm.server.trim();
    if (connectForm.username !== f.username) changes['frigate.username'] = connectForm.username;
    if (connectForm.password) changes['frigate.password'] = connectForm.password;
    const fill: Record<string, unknown> = probe?.fill ?? {};
    const onlyMissing = Object.keys(fill);
    for (const [k, v] of Object.entries(fill)) changes[k] = v;
    if (connectForm.showMsg) {
      if (connectForm.mqttServer && connectForm.mqttServer !== f.mqtt_server) changes['frigate.mqtt.server'] = connectForm.mqttServer.trim();
      if (Number(connectForm.mqttPort) !== f.mqtt_port) changes['frigate.mqtt.port'] = Number(connectForm.mqttPort);
      if (connectForm.mqttUser !== f.mqtt_username) changes['frigate.mqtt.username'] = connectForm.mqttUser;
      if (connectForm.mqttPass) changes['frigate.mqtt.password'] = connectForm.mqttPass;
      if (connectForm.mqttPrefix && connectForm.mqttPrefix !== f.mqtt_topic_prefix) changes['frigate.mqtt.topic_prefix'] = connectForm.mqttPrefix;
      if (connectForm.mqttServer && !f.mqtt_enabled) changes['frigate.mqtt.enabled'] = true;
    }
    for (const k of Object.keys(changes)) if (envFor(k)) delete changes[k];
    const changed = Object.keys(changes).length > 0;
    if (changed) await patch(changes, onlyMissing.filter((k) => k in changes));
    probe = null;
    initForms();
    return changed;
  }
  async function saveObjects(): Promise<boolean> {
    if (snap(objectSel) === snapshots0.objects) return false;
    if (envFor('alerts.labels.allow')) { initForms(); return false; }
    await patch({ 'alerts.labels.allow': [...objectSel] });
    initForms();
    return true;
  }
  function requestSaveObjects() {
    if (blockedSelected.length && snap(objectSel) !== snapshots0.objects) {
      confirmAction = { text: t('blockedSaveConfirm'), run: () => guardSave(saveObjects) };
      return;
    }
    guardSave(saveObjects);
  }
  function channelChanges(provider: string, form: Record<string, any>, enabled: boolean) {
    const p = profileOf(provider);
    const changes: Record<string, unknown> = {};
    if (!!p?.enabled !== enabled) changes[`alerts.${provider}[0].enabled`] = enabled;
    for (const fd of CHANNEL_FIELDS[provider] ?? []) {
      const v = form[fd.key];
      const old = p?.fields?.[fd.key];
      const maskedSet = !!(old && typeof old === 'object' && old.set);
      // Password and masked fields: empty means keep the saved value.
      if (fd.type === 'password' || fd.masked) {
        if (v !== '' && v !== undefined && v !== null) {
          changes[`alerts.${provider}[0].${fd.key}`] = fd.type === 'number' ? Number(v) : v;
        }
        continue;
      }
      if (fd.type === 'number') {
        if (v !== '' && v !== null && Number(v) !== Number(old ?? NaN)
          && !(old === undefined && Number(v) === Number(fd.defaultValue ?? NaN))) {
          changes[`alerts.${provider}[0].${fd.key}`] = Number(v);
        }
        continue;
      }
      const oldVal = (old && typeof old === 'object') ? '' : (old ?? (fd.type === 'checkbox' ? false : ''));
      if (v !== oldVal && !(old === undefined && v === fd.defaultValue)) {
        changes[`alerts.${provider}[0].${fd.key}`] = v;
      }
      void maskedSet;
    }
    for (const k of Object.keys(changes)) if (envFor(k)) delete changes[k];
    return changes;
  }
  function channelReferenced(provider: string): boolean {
    const rules = cfg?.config?.alerts?.routing?.rules ?? [];
    const inTargets = (targets: any[]) => (targets ?? []).some(
      (x: any) => x?.provider === provider && (x?.index === 0 || x?.index === -1));
    if (rules.some((r: any) => inTargets(r?.targets))) return true;
    if (profiles.some((x) => x.fallback?.provider === provider
      && (x.fallback?.index === 0 || x.fallback?.index === -1))) return true;
    return false;
  }
  async function saveChannel(): Promise<boolean> {
    const changes = channelChanges(chanSel, chanForm, chanEnabled);
    const changed = Object.keys(changes).length > 0;
    if (changed) await patch(changes);
    if (chanEnabled) ls.del('fnp_channel_later_v1');
    initForms();
    return changed;
  }
  function requestSaveChannel() {
    const p = profileOf(chanSel);
    if (p?.enabled && !chanEnabled && channelReferenced(chanSel)) {
      confirmAction = { text: t('confirmDisableReferenced'), run: () => guardSave(saveChannel) };
      return;
    }
    guardSave(saveChannel);
  }
  async function savePush(): Promise<boolean> {
    const raw: any[] = cfg?.config?.alerts?.general?.scheduled_summaries ?? [];
    const existingRaw = raw.find((x) => x.simple_managed);
    const existing = simpleTask;
    const changes: Record<string, unknown> = {};
    if (pushForm.attach !== (typed.general.attach_snapshot !== false)
      && !envFor('alerts.general.attach_snapshot')) {
      changes['alerts.general.attach_snapshot'] = pushForm.attach;
    }
    const formTask = {
      enabled: pushForm.enabled,
      times: [...new Set(pushForm.times.filter(Boolean))].sort(),
      repeat_type: pushForm.repeat,
      weekdays: pushForm.repeat === 'custom' ? [...pushForm.weekdays].sort() : [],
      content_counts: pushForm.counts,
      content_snapshots: pushForm.snapshots,
      content_heartbeat: pushForm.heartbeat,
    };
    const taskDiffers = !existing
      || existing.enabled !== formTask.enabled
      || snap([...(existing.times ?? [])].sort()) !== snap(formTask.times)
      || (existing.repeat_type || 'daily') !== formTask.repeat_type
      || snap(existing.weekdays ?? []) !== snap(formTask.weekdays)
      || (existing.content_counts !== false) !== formTask.content_counts
      || !!existing.content_snapshots !== formTask.content_snapshots
      || (existing.content_heartbeat !== false) !== formTask.content_heartbeat;
    // No task yet and the form is still the untouched prefill:
    // saving must not create a task (MAPPING §2.6).
    const isPrefill = !pushForm.enabled
      && snap(formTask.times) === snap(['08:00'])
      && formTask.repeat_type === 'daily'
      && formTask.content_counts && !formTask.content_snapshots && formTask.content_heartbeat;
    if (taskDiffers && !(!existing && isPrefill) && !envFor('alerts.general.scheduled_summaries')) {
      const task = {
        ...(existingRaw ?? {}),
        id: existing?.id ?? 'simple-digest',
        enabled: formTask.enabled,
        times: formTask.times,
        repeat: { type: formTask.repeat_type, weekdays: formTask.weekdays },
        content: {
          counts: formTask.content_counts,
          snapshots: formTask.content_snapshots,
          heartbeat: formTask.content_heartbeat,
        },
        targets: existingRaw?.targets ?? existing?.targets ?? [],
        simple_managed: true,
      };
      const arr = existingRaw
        ? raw.map((x) => (x.simple_managed ? task : x))
        : [...raw, task];
      changes['alerts.general.scheduled_summaries'] = arr;
    }
    const changed = Object.keys(changes).length > 0;
    if (changed) {
      await patch(changes);
      summaries = (await api.summaries()).summaries ?? [];
    }
    initForms();
    return changed;
  }
  const savers: Record<string, () => Promise<boolean>> = {
    connect: saveConnect, cameras: saveObjects, channels: saveChannel, push: savePush,
  };
  async function saveCurrent(): Promise<boolean> {
    const d = dirtyPage;
    if (!d) return false;
    return savers[d]();
  }
  async function guardSave(fn: () => Promise<boolean>) {
    try {
      const changed = await fn();
      showToast(changed ? t('saved') : t('noChanges'));
    } catch (e) { await handleSaveError(e); }
  }

  // ---------- actions ----------
  async function toggleInstant(next: boolean) {
    try {
      const out = await api.setInstant(next);
      controls = { ...controls, instant: out.instant };
      status = await api.status();
      if (next && out.instant && !out.instant.enabled) showToast(t('instantOtherOff'), false);
    } catch (e) { showToast(errText(e), false); }
  }
  async function toggleCamera(cam: any, next: boolean) {
    // A missing slug is a contract bug, not a save: say so
    // instead of POSTing /switches/undefined and swallowing
    // the 404 into a fake "saved" (rc.1 field bug).
    if (!cam?.switch_slug) { showToast(t('cameraSwitchMissing'), false); return; }
    try {
      await api.setSwitch(cam.switch_slug, next);
      cams = await api.cameras();
      showToast(t('saved'));
    } catch (e) {
      if (e instanceof ApiError && e.status === 404) {
        // Dedicated row not created yet: reconcile creates it,
        // then retry the actual toggle before claiming saved.
        try {
          await api.reconcile();
          cams = await api.cameras();
          const fresh = (cams?.cameras ?? []).find((c: any) => c.id === cam.id);
          if (!fresh?.switch_slug) throw e;
          await api.setSwitch(fresh.switch_slug, next);
          cams = await api.cameras();
          showToast(t('saved'));
          return;
        } catch (e2) { showToast(errText(e2), false); return; }
      }
      showToast(errText(e), false);
    }
  }
  function signals() {
    try { return JSON.parse(ls.get('fnp_connect_signals_v1') ?? '{"attempts":0,"failures":0,"lastStep":""}'); }
    catch { return { attempts: 0, failures: 0, lastStep: '' }; }
  }
  async function runProbe() {
    probing = true; probe = null;
    const sig = signals(); sig.attempts += 1; sig.lastAt = new Date().toISOString();
    try {
      const body: Record<string, unknown> = { server: connectForm.server.trim() };
      if (connectForm.username) body.username = connectForm.username;
      if (connectForm.password) body.password = connectForm.password;
      probe = await api.probe(body);
      if (!probe.reachable) { sig.failures += 1; sig.lastStep = 'frigate'; }
      else if (probe.human_form_needed) { sig.lastStep = 'message-server'; connectForm.showMsg = true; }
      else sig.lastStep = '';
      if (probe.cameras?.length) cams = await api.cameras().catch(() => cams);
    } catch (e) {
      sig.failures += 1; sig.lastStep = 'frigate';
      probe = { reachable: false, message: '', human_form_needed: true, cameras: [], fill: {} };
      connectForm.showMsg = true;
    } finally {
      ls.set('fnp_connect_signals_v1', JSON.stringify(sig));
      probing = false;
    }
  }
  function outcomeText(out: any): string {
    const detail = String(out?.outcome?.detail ?? '');
    if (out?.status === 'skipped' && detail.startsWith('channel_switch_off')) {
      return t('errChannelSwitchOff');
    }
    if (out?.status === 'unsupported_m1') return t('errChannelUnsupported');
    return t('errChannelFailed');
  }
  async function testChannel(
    provider: string, form?: Record<string, any>, index = 0, silent = false,
  ): Promise<boolean> {
    const fields: Record<string, unknown> = {};
    const src = form ?? chanForm;
    for (const fd of CHANNEL_FIELDS[provider] ?? []) {
      const v = src[fd.key];
      if (v !== '' && v !== undefined && v !== null) fields[fd.key] = fd.type === 'number' ? Number(v) : v;
    }
    try {
      const out = await api.channelTest(provider, fields, index);
      status = await api.status().catch(() => status);
      if (!silent) {
        if (out.status === 'sent') showToast(t('testSent'));
        else showToast(`${t('testFailed')}${t('colon')}${outcomeText(out)}`, false);
      }
      return out.status === 'sent';
    } catch (e) {
      if (!silent) showToast(`${t('testFailed')}${t('colon')}${errText(e)}`, false);
      return false;
    }
  }
  async function tryOne() {
    if (!enabledSupported.length) { showToast(t('testNoChannel'), false); return; }
    const failed: string[] = [];
    let okCount = 0;
    for (const p of enabledSupported) {
      // Each enabled profile is tested at its own index; saved
      // credentials are used server-side, form values only fill gaps.
      const ok = await testChannel(p.provider, {}, p.index, true);
      if (ok) okCount += 1;
      else failed.push(profileLabel(p));
    }
    if (!failed.length) showToast(t('testResultAllOk', { n: okCount }));
    else if (okCount) {
      showToast(t('testResultSome', {
        ok: okCount, bad: failed.length, names: failed.join(t('listJoin')),
      }), false);
    } else {
      showToast(t('testResultNone', { names: failed.join(t('listJoin')) }), false);
    }
  }
  function quickToggleChannel(provider: string, next: boolean) {
    requestGuarded(() => quickToggleRaw(provider, next));
  }
  async function quickToggleRaw(provider: string, next: boolean) {
    const p = profileOf(provider);
    if (next) {
      const missing = (CHANNEL_FIELDS[provider] ?? []).filter((fd) => {
        if (!fd.required) return false;
        const v = p?.fields?.[fd.key];
        return v === undefined || v === '' || (v && typeof v === 'object' && !v.set);
      });
      if (missing.length) { selectChannelRaw(provider); showToast(t('fillFirst'), false); return; }
    }
    if (!next && p?.enabled && channelReferenced(provider)) {
      confirmAction = {
        text: t('confirmDisableReferenced'),
        run: () => doQuickToggle(provider, next),
      };
      return;
    }
    await doQuickToggle(provider, next);
  }
  async function doQuickToggle(provider: string, next: boolean) {
    try {
      await patch({ [`alerts.${provider}[0].enabled`]: next });
      if (provider === chanSel) chanEnabled = next;
      initForms();
      showToast(t('saved'));
    } catch (e) { await handleSaveError(e); }
  }
  async function sendSummaryNow() {
    if (!enabledSupported.length) { showToast(t('sendNowNoChannel'), false); return; }
    const content = {
      counts: pushForm.counts, snapshots: pushForm.snapshots, heartbeat: pushForm.heartbeat,
    };
    try {
      const out = simpleTask
        ? await api.runSummary(simpleTask.id, { content })
        : await api.runSummary('simple-digest', { ephemeral: { content } });
      if (out?.status === 'sent') showToast(t('sendNowOk'));
      else if (out?.status === 'partial') showToast(t('sendNowPartial'), false);
      else if (out?.status === 'suppressed') showToast(t('sendNowSuppressed'), false);
      else showToast(t('sendNowFailed'), false);
      summaries = (await api.summaries()).summaries ?? [];
    } catch (e) { showToast(errText(e), false); }
  }

  // ---------- mode switch / navigation guard ----------
  // One dirty guard for every path that would discard edits:
  // navigation, channel switch, quick toggle, language, mode,
  // refresh, popstate. Mode localStorage is written only after
  // the user confirms and navigation actually happens.
  let pendingAction = $state<{ run: () => void | Promise<void> } | null>(null);
  let confirmAction = $state<{ text: string; run: () => void | Promise<void> } | null>(null);
  let showSwitchConfirm = $state(false);
  let dontRemind = $state(false);
  function requestGuarded(run: () => void | Promise<void>) {
    if (anyDirty) { pendingAction = { run }; return; }
    void run();
  }
  function go(path: string) {
    if (path === route) return;
    requestGuarded(() => navigate(path));
  }
  function switchMode(target: 'simple' | 'advanced', cat?: string) {
    const dest = target === 'advanced' ? advPathForCategory(cat) : '/simple/home';
    if (target === mode && !cat) return;
    if (anyDirty) { pendingAction = { run: () => switchMode(target, cat) }; return; }
    if (target === 'simple' && mode === 'advanced' && !ls.get('fnp_no_switch_remind_v1')) {
      showSwitchConfirm = true;
      return;
    }
    ls.set('fnp_mode_v1', target);
    navigate(dest);
  }
  function goAdvanced(cat?: string) {
    switchMode('advanced', cat);
  }
  function confirmSwitchSimple() {
    if (dontRemind) ls.set('fnp_no_switch_remind_v1', '1');
    showSwitchConfirm = false;
    ls.set('fnp_mode_v1', 'simple');
    navigate('/simple/home');
  }
  async function pendingSave() {
    const action = pendingAction; pendingAction = null;
    try {
      if (mode === 'advanced' && advDirty && advSave) await advSave();
      else await saveCurrent();
    } catch (e) { await handleSaveError(e); return; }
    if (action) await action.run();
  }
  async function pendingDiscard() {
    const action = pendingAction; pendingAction = null;
    initForms();
    if (advDiscard) advDiscard();
    if (action) await action.run();
  }

  // ---------- derived view helpers ----------
  const camRows = $derived<any[]>(cams?.cameras ?? []);
  const camOn = $derived(camRows.filter((c) => c.switch_enabled).length);
  const trackUnion = $derived.by(() => {
    const s = new Set<string>();
    for (const c of camRows) {
      if (c.switch_enabled && c.enabled_in_frigate !== false) {
        for (const l of c.track_labels ?? []) s.add(l);
      }
    }
    return s;
  });
  const chips = [
    { key: 'person', labels: ['person'] }, { key: 'car', labels: ['car'] },
    { key: 'animal', labels: ['cat', 'dog'] }, { key: 'package', labels: ['package'] },
  ] as const;
  function chipState(labels: readonly string[]) {
    const sel = labels.filter((l) => objectSel.includes(l)).length;
    return sel === labels.length ? 'on' : sel === 0 ? 'off' : 'half';
  }
  function chipSupport(labels: readonly string[]) {
    if (!camRows.length || cams?.source === 'unavailable') return 'unknown';
    const hit = labels.filter((l) => trackUnion.has(l)).length;
    return hit === 0 ? 'none' : hit < labels.length ? 'partial' : 'full';
  }
  function toggleChip(labels: readonly string[]) {
    const on = chipState(labels) === 'on';
    if (on) {
      const next = objectSel.filter((l) => !labels.includes(l));
      if (next.length) objectSel = next;
    } else {
      objectSel = [...new Set([...objectSel, ...labels])];
    }
  }
  const allChipsOn = $derived(['person', 'car', 'cat', 'dog', 'package'].every((l) => objectSel.includes(l)));
  const blockedSelected = $derived(objectSel.filter((l) => (typed?.labels_block ?? []).includes(l)));
  const simpleTask = $derived((typed?.general?.scheduled_summaries ?? []).find(
    (x: any) => x.simple_managed || x.legacy_derived) ?? null);
  const otherTasks = $derived((typed?.general?.scheduled_summaries ?? [])
    .filter((x: any) => x !== simpleTask).length);
  const repeatLabel = (r: string) => r === 'weekday' ? t('weekday') : r === 'weekend' ? t('weekend') : r === 'custom' ? t('customDays') : t('daily');
  const chanName = (p: string) => p === 'smtp' ? t('smtpName') : (CHANNEL_NAMES[p] ?? p);
  function profileLabel(p: any) {
    const same = profiles.filter((x) => x.provider === p.provider && x.enabled);
    return chanName(p.provider) + (same.length > 1 ? ` #${p.index + 1}` : '') + (p.title ? ` · ${p.title}` : '');
  }
  function chanHealth(provider: string) {
    return (status?.channels ?? []).find((c: any) => c.provider === provider && c.index === 0);
  }
  function fmtTime(ts: number) {
    if (!ts) return '';
    const d = new Date(ts * 1000);
    const today = new Date(); const yday = new Date(Date.now() - 864e5);
    const hm = d.toLocaleTimeString(lang === 'zh' ? 'zh-CN' : 'en-US', { hour: '2-digit', minute: '2-digit', hour12: false });
    if (d.toDateString() === today.toDateString()) return hm;
    if (d.toDateString() === yday.toDateString()) return t('yesterday') + ' ' + hm;
    return d.toLocaleDateString(lang === 'zh' ? 'zh-CN' : 'en-US') + ' ' + hm;
  }
  function durationText(secs: number) {
    if (secs < 90) return t('seconds', { n: Math.max(1, Math.round(secs)) });
    if (secs < 5400) return t('minutes', { n: Math.round(secs / 60) });
    return t('hours', { n: Math.round(secs / 360) / 10 });
  }
  const statusSentence = $derived.by(() => {
    if (!serverConfigured) return { title: t('statusNoServer'), sub: t('statusNoServerSub'), tone: 'warn' };
    if (!healthy) {
      const secs = status?.connection?.mqtt?.disconnected_for_secs;
      return { title: t('statusDisconnected'), sub: t('statusDisconnectedSub') + (secs ? ` · ${t('disconnectedFor', { time: durationText(secs) })}` : ''), tone: 'bad' };
    }
    if (cams?.source === 'unavailable' && cams?.configured !== false) {
      return { title: t('statusCameraListBad'), sub: t('statusCameraListBadSub'), tone: 'bad' };
    }
    if (!enabledSupported.length) return { title: t('statusNoChannel'), sub: t('statusNoChannelSub'), tone: 'warn' };
    if (channelBad) return { title: t('statusChannelBad'), sub: t('statusChannelBadSub'), tone: 'bad' };
    // Global first: opening the simple switch cannot recover from
    // a global/other-instant off, so the sub-line must not promise it.
    if (!globalOn) return { title: t('statusGlobalOff'), sub: t('statusGlobalOffSub'), tone: 'warn' };
    if (instant?.other_instant_off?.length) {
      return { title: t('statusOtherInstantOff'), sub: t('statusOtherInstantOffSub'), tone: 'warn' };
    }
    if (instant && !instant.enabled) return { title: t('statusInstantOff'), sub: t('statusInstantOffSub'), tone: 'warn' };
    return { title: t('allGood'), sub: t('allGoodSub'), tone: 'ok' };
  });
  let thumbBad = $state<Record<string, boolean>>({});
  let detail = $state<any>(null);
  let showSettings = $state(false);
  let loginPass = $state('');
  let pwForm = $state({ current: '', next: '', confirm: '' });
  let migration = $state<any>(null);
  let showMigration = $state(false);
  async function toggleMigration() {
    showMigration = !showMigration;
    if (showMigration && !migration) {
      try { migration = await api.migration(); } catch (e) { showToast(errText(e), false); }
    }
  }
  async function doLogin() {
    try { await api.login(loginPass); loginPass = ''; await loadAll(); boot(); }
    catch { showToast(t('loginFailed'), false); }
  }
  function changeLang(next: Lang) {
    if (next === lang) return;
    requestGuarded(async () => {
      try {
        await patch({ 'alerts.general.language': next });
        lang = next; ls.set('fnp_lang_v1', next); document.documentElement.lang = next;
        initForms(); showToast(t('saved'));
      } catch (e) { await handleSaveError(e); }
    });
  }
  async function savePassword() {
    if (!pwForm.next) return;
    if (pwForm.next !== pwForm.confirm) { showToast(t('passwordMismatch'), false); return; }
    try {
      await api.setPassword(caps?.auth?.enabled ? pwForm.current : null, pwForm.next);
      pwForm = { current: '', next: '', confirm: '' };
      caps = await api.capabilities();
      showToast(t('passwordSaved'));
    } catch (e) { showToast(errText(e), false); }
  }
  function requestClearPassword() {
    confirmAction = {
      text: t('clearPasswordConfirm'),
      run: async () => {
        try {
          await api.disablePassword(pwForm.current);
          pwForm = { current: '', next: '', confirm: '' };
          caps = await api.capabilities();
          showToast(t('passwordCleared'));
        } catch (e) { showToast(errText(e), false); }
      },
    };
  }
  // Single source: backend advanced_details (banner, placeholder
  // and read-only notes all read the same inventory).
  const advDetails = $derived<any[]>(status?.advanced_details
    ?? (status?.advanced_categories ?? []).map((c: string) => ({ category: c, count: 1, names: [] })));
  const advCategories = $derived<string[]>(advDetails.map((d) => d.category));
  const advPresent = $derived(advDetails.length > 0 || !!status?.advanced_rules_present);
  function migrationRows(m: any): string[] {
    if (!m) return [];
    const rows: string[] = [];
    const unknown = m.unknown_keys?.length ?? 0;
    if (unknown) rows.push(t('migrationUnknown', { n: unknown }));
    const unsupported: string[] = m.unsupported_enabled_profiles?.length
      ? m.unsupported_enabled_profiles
      : (m.unsupported_channels ?? []);
    if (unsupported.length) {
      rows.push(t('migrationUnsupported', {
        names: unsupported.map((x: string) => chanName(String(x).split('#')[0])).join(t('listJoin')),
      }));
    }
    for (const hit of m.cut_face_hits ?? []) {
      const key = `cut_${hit.code}` as SimpleKey;
      rows.push(key in dict[lang].simple ? t(key) : t('cut_other'));
    }
    if (m.env_managed?.length) rows.push(t('migrationEnv', { n: m.env_managed.length }));
    if (m.validation_errors?.length) rows.push(t('migrationValidation', { n: m.validation_errors.length }));
    if (!rows.length) rows.push(t('migrationOk'));
    return rows;
  }
  function channelConfigured(provider: string): boolean {
    const p = profileOf(provider);
    if (!p) return false;
    return Object.values(p.fields ?? {}).some(
      (v: any) => (v && typeof v === 'object' ? !!v.set : v !== '' && v !== undefined && v !== null && v !== false));
  }
  // Wizard completion is earned, not by step number: a step shows
  // done only when its real condition holds.
  const wizDone = $derived([
    serverConfigured && (healthy || !!probe?.reachable),
    camRows.length > 0,
    enabledSupported.length > 0,
    false,
  ]);
  let wizProbeFailed = $state(false);
  async function wizardStep1Next(force = false) {
    if (!connectForm.server.trim()) return;
    if (!force && !probe?.reachable) {
      await runProbe();
      if (!probe?.reachable) {
        wizProbeFailed = true;
        return;
      }
    }
    try {
      await saveConnect();
      wizProbeFailed = false;
      navigate('/wizard/2');
    } catch (e) { await handleSaveError(e); }
  }
  async function wizardStep2Next() {
    try {
      if (snap(objectSel) !== snapshots0.objects) await saveObjects();
      navigate('/wizard/3');
    } catch (e) { await handleSaveError(e); }
  }
  async function wizardStep3Next() {
    const requiredMissing = (CHANNEL_FIELDS[chanSel] ?? []).some((fd) => {
      if (!fd.required) return false;
      const v = chanForm[fd.key];
      const saved = profileOf(chanSel)?.fields?.[fd.key];
      const savedSet = saved && typeof saved === 'object' ? !!saved.set
        : saved !== undefined && saved !== '';
      return (v === '' || v === undefined || v === null) && !savedSet;
    });
    if (!enabledSupported.length && (!chanEnabled || requiredMissing)) {
      showToast(t('wizPickChannelFirst'), false);
      return;
    }
    try {
      if (dirtyPage === 'channels') await saveChannel();
      navigate('/wizard/4');
    } catch (e) { await handleSaveError(e); }
  }
  async function wizardFinish() {
    try {
      if (dirtyPage === 'push') await savePush();
      // Objects only when the user actually changed chips; never
      // narrow a stock empty allow, never swallow a failure.
      if (snap(objectSel) !== snapshots0.objects) await saveObjects();
      ls.set('fnp_wizard_done_v1', '1');
      ls.set('fnp_mode_v1', 'simple');
      navigate('/simple/home');
    } catch (e) { await handleSaveError(e); }
  }
  const navItems = [
    { page: 'home', icon: 'home', key: 'home' as SimpleKey, path: '/simple/home' },
    { page: 'connect', icon: 'wifi', key: 'connect' as SimpleKey, path: '/simple/connect' },
    { page: 'cameras', icon: 'video', key: 'cameras' as SimpleKey, path: '/simple/cameras' },
    { page: 'channels', icon: 'send', key: 'channels' as SimpleKey, path: '/simple/channels' },
    { page: 'push', icon: 'clock', key: 'push' as SimpleKey, path: '/simple/push' },
  ];
</script>

{#snippet sw(checked: boolean, label: string, onchange: (v: boolean) => void, disabled = false)}
  <button type="button" class="switch" role="switch" aria-checked={checked} aria-label={label}
    {disabled} onclick={() => onchange(!checked)}></button>
{/snippet}
{#snippet advLink(cat: string)}
  <button class="btn small" onclick={() => goAdvanced(cat)}>{t('advViewCategory')}</button>
{/snippet}
{#snippet envNote(path: string)}
  {const v = $derived(envFor(path))}
  {#if v}<div class="note info"><Icon name="lock" size={16} /><span>{t('envManagedBy', { var: v })}</span></div>{/if}
{/snippet}
{#snippet instantNotes()}
  {#if !globalOn}<div class="note"><Icon name="alert" size={18} /><span style="flex:1">{t('globalOff')}</span>{@render advLink('switches')}</div>{/if}
  {#if instant?.legacy_kind_conflict}<div class="note bad"><Icon name="alert" size={18} /><span style="flex:1">{t('instantConflict')}</span>{@render advLink('switches')}</div>
  {:else if instant?.other_instant_off?.length}<div class="note"><Icon name="alert" size={18} /><span style="flex:1">{t('instantOtherOff')}</span>{@render advLink('switches')}</div>{/if}
{/snippet}
{#snippet objectChips(editable: boolean)}
  <div class="chips">
    {#each chips as chip}
      {const st = $derived(chipState(chip.labels))}
      {const sup = $derived(chipSupport(chip.labels))}
      {#if editable}
        <button type="button" class={["chip", (st === 'on') && "on", (st === 'half') && "half"]}
          disabled={sup === 'none'}
          title={sup === 'none' ? t('objectUnsupported') : sup === 'partial' ? t('objectPartial') : ''}
          onclick={() => toggleChip(chip.labels)}>
          {#if st === 'on'}<Icon name="check" size={14} />{/if}{t(chip.key)}
        </button>
      {:else}
        <span class={["chip", (st === 'on') && "on", (st === 'half') && "half"]}>
          {#if st === 'on'}<Icon name="check" size={14} />{/if}{t(chip.key)}
        </span>
      {/if}
    {/each}
    {#if editable}
      <button type="button" class={["chip", (allChipsOn) && "on"]}
        onclick={() => (objectSel = ['person', 'car', 'cat', 'dog', 'package'])}>{t('allObjects')}</button>
    {:else}
      <span class={["chip", (allChipsOn) && "on"]}>{t('allObjects')}</span>
    {/if}
  </div>
{/snippet}
{#snippet cameraList()}
  {#if cams?.stale && camRows.length}<div class="note"><Icon name="alert" size={18} /><span>{t('cameraStale')}</span></div>{/if}
  {#if !camRows.length}
    <div class="empty">
      <Icon name="video" size={36} />
      <h3>{cams?.source === 'unconfigured' ? t('cameraUnconfigured')
        : cams?.source === 'unavailable' ? t('cameraUnavailable') : t('cameraZero')}</h3>
      <p>{cams?.source === 'unconfigured' ? t('cameraUnconfiguredSub')
        : cams?.source === 'unavailable'
        ? (healthy ? t('cameraListBadButConnected') : t('cameraUnavailableSub'))
        : t('cameraZeroSub')}</p>
      {#if cams?.source === 'unconfigured'}
        <button class="btn primary" onclick={() => go('/simple/connect')}>{t('goConnect')}</button>
      {:else}
        <button class="btn" onclick={async () => { cams = await api.cameras().catch(() => cams); }}><Icon name="refresh" size={16} />{t('redetect')}</button>
      {/if}
    </div>
  {:else}
    {#each camRows as cam}
      <div class="rowline">
        <div class="tile blue" style="width:42px;height:42px"><Icon name="video" size={20} /></div>
        <div class="v">
          <b>{cam.id}</b>
          {#if cam.excluded}<div style="color:var(--warn);font-size:13px">{t('cameraExcluded')}
            <button class="btn small" onclick={() => goAdvanced('exclude')}>{t('advViewCategory')}</button></div>
          {:else if cam.enabled_in_frigate === false}<div style="color:var(--small);font-size:13px">{t('notifyOff')}</div>{/if}
        </div>
        <span style="color:var(--sub);font-size:13px">{cam.switch_enabled ? t('notifyOn') : t('notifyOff')}</span>
        {@render sw(!!cam.switch_enabled, cam.id, (v) => toggleCamera(cam, v))}
      </div>
    {/each}
  {/if}
{/snippet}
{#snippet channelForm()}
  {const p = $derived(profileOf(chanSel))}
  {const health = $derived(chanHealth(chanSel))}
  <div class="card-head">
    <div class="grow"><h2>{chanName(chanSel)}</h2>
      <p>{health?.last_status === 'sent' ? t('lastOk') : health?.last_status === 'failed' ? t('lastFail') : t('channelNamesHint')}</p></div>
    <span style="color:var(--sub);font-size:13px">{chanEnabled ? t('channelOn') : t('channelOff')}</span>
    {@render sw(chanEnabled, chanName(chanSel), (v) => (chanEnabled = v),
      !!envFor(`alerts.${chanSel}[0].enabled`) || !channelSupported(chanSel))}
  </div>
  {@render envNote(`alerts.${chanSel}[0].enabled`)}
  {#each CHANNEL_FIELDS[chanSel] ?? [] as fd}
    {const maskedSet = $derived(!!p?.fields?.[fd.key]?.set)}
    {const env = $derived(envFor(`alerts.${chanSel}[0].${fd.key}`))}
    {#if fd.type === 'checkbox'}
      <label class="check" style="margin:0">
        <input type="checkbox" bind:checked={chanForm[fd.key]} disabled={!!env} />
        <span><b>{fieldLabel(chanSel, fd.key)}</b></span>
      </label>
    {:else}
      <label for={`f-${fd.key}`}>{fieldLabel(chanSel, fd.key)}{fd.required ? ` · ${t('required')}` : ''}</label>
      <input id={`f-${fd.key}`} type={fd.type === 'password' ? 'password' : fd.type === 'number' ? 'number' : 'text'}
        bind:value={chanForm[fd.key]} disabled={!!env}
        placeholder={maskedSet ? t('secretSetPlaceholder') : (fd.hint ?? '')} autocomplete="off" />
    {/if}
    {@render envNote(`alerts.${chanSel}[0].${fd.key}`)}
  {/each}
  <p style="color:var(--sub);font-size:14px"><b>{t('whereToGet')}{t('colon')}</b>{fieldHelp(chanSel)}</p>
  {#if chanSel === 'matrix'}
    <div class="note"><Icon name="alert" size={18} /><span>{t('matrixEncrypted')}</span></div>
  {/if}
  {#if !channelSupported(chanSel)}
    <div class="note info"><Icon name="alert" size={18} /><span>{t('laterVersionSub')}</span></div>
  {/if}
  {#if profiles.filter((x) => x.provider === chanSel && x.index > 0).length}
    <div class="note info"><Icon name="layers" size={18} /><span style="flex:1">
      {t('extraProfiles', { n: profiles.filter((x) => x.provider === chanSel && x.index > 0).length })}
      {#if profiles.some((x) => x.provider === chanSel && x.index > 0 && x.enabled)}· {t('extraProfilesOn')}{/if}
    </span>{@render advLink('channels')}</div>
  {/if}
  {#if p?.has_filters || p?.fallback}
    <div class="note info"><Icon name="layers" size={18} /><span style="flex:1">{t('channelAdvNote')}</span>{@render advLink('channels')}</div>
  {/if}
  {#if (chanSel === 'bark' || chanSel === 'gotify') && chanEnabled && !typed?.frigate?.public_url}
    <div class="note"><Icon name="alert" size={18} /><span>{t('publicUrlNote')}</span></div>
  {/if}
  <div style="display:flex;gap:10px;margin-top:16px;flex-wrap:wrap">
    <button class="btn primary" onclick={requestSaveChannel}>{t('save')}</button>
    <button class="btn" disabled={!channelSupported(chanSel)}
      onclick={() => testChannel(chanSel)}>{t('sendTest')}</button>
  </div>
{/snippet}
{#snippet connectFormView()}
  {#if typed?.frigate?.webapi_enabled}<div class="note bad"><Icon name="alert" size={18} /><span>{t('webapiRetired')}</span></div>{/if}
  <label for="frigate-server">{t('frigateAddress')} · {t('required')}</label>
  <input id="frigate-server" bind:value={connectForm.server} disabled={!!envFor('frigate.server')}
    placeholder="http://192.168.1.10:5000" autocomplete="off" />
  {@render envNote('frigate.server')}
  <p style="color:var(--small);font-size:13px;margin:6px 0 0">{t('addressHint')}</p>
  <div class="grid2" style="gap:14px">
    <div><label for="frigate-user">{t('username')} · {t('optional')}</label>
      <input id="frigate-user" bind:value={connectForm.username} disabled={!!envFor('frigate.username')} autocomplete="off" />
      {@render envNote('frigate.username')}</div>
    <div><label for="frigate-pass">{t('password')} · {t('optional')}</label>
      <input id="frigate-pass" type="password" bind:value={connectForm.password} disabled={!!envFor('frigate.password')}
        placeholder={typed?.frigate?.password_set ? t('passwordSet') : ''} autocomplete="off" />
      {@render envNote('frigate.password')}</div>
  </div>
  <p style="color:var(--small);font-size:13px">{t('accountHint')}</p>
  {#if probe}
    {#if probe.reachable && !probe.human_form_needed}
      <div class="note ok"><Icon name="check" size={18} /><span>
        <b>{t('detectResult')}{t('colon')}</b>
        {Object.keys(probe.fill ?? {}).length ? t('detectOkFill') : t('detectOk', { n: probe.cameras?.length ?? 0 })}
        {t('probeOkNotSaved')}
      </span></div>
    {:else if probe.reachable}
      <div class="note"><Icon name="alert" size={18} /><span>
        <b>{t('detectResult')}{t('colon')}</b>{probe.mqtt_trial_ok === false ? t('detectTrialFail') : t('detectNeedForm')}
      </span></div>
    {:else}
      <div class="note bad"><Icon name="alert" size={18} /><span>
        <b>{t('detectResult')}{t('colon')}{t('detectFail')}</b> · {t('detectFailHint')} {t('certHint')}
        {#if healthy}<br />{t('probeFailButConnected')}{/if}
      </span></div>
    {/if}
  {/if}
  {#if connectForm.showMsg}
    <h3 style="margin:20px 0 4px">{t('msgServer')}</h3>
    <p style="color:var(--sub);font-size:14px;margin:0">{t('msgServerHint')}</p>
    <div class="grid2" style="gap:14px">
      <div><label for="msg-server">{t('msgAddress')}</label>
        <input id="msg-server" bind:value={connectForm.mqttServer} disabled={!!envFor('frigate.mqtt.server')}
          placeholder="192.168.1.10" autocomplete="off" />{@render envNote('frigate.mqtt.server')}</div>
      <div><label for="msg-port">{t('port')}</label>
        <input id="msg-port" type="number" min="1" max="65535" bind:value={connectForm.mqttPort}
          disabled={!!envFor('frigate.mqtt.port')} />{@render envNote('frigate.mqtt.port')}</div>
      <div><label for="msg-user">{t('username')} · {t('optional')}</label>
        <input id="msg-user" bind:value={connectForm.mqttUser} disabled={!!envFor('frigate.mqtt.username')} autocomplete="off" />
        {@render envNote('frigate.mqtt.username')}</div>
      <div><label for="msg-pass">{t('password')} · {t('optional')}</label>
        <input id="msg-pass" type="password" bind:value={connectForm.mqttPass} disabled={!!envFor('frigate.mqtt.password')}
          placeholder={typed?.frigate?.mqtt_password_set ? t('passwordSet') : ''} autocomplete="off" />
        {@render envNote('frigate.mqtt.password')}</div>
    </div>
  {:else}
    <button class="btn small" style="margin-top:14px" onclick={() => (connectForm.showMsg = true)}>{t('msgServer')}</button>
  {/if}
  <div style="display:flex;gap:10px;margin-top:20px;flex-wrap:wrap">
    <button class="btn" disabled={probing || !connectForm.server.trim()} onclick={runProbe}>
      <Icon name="refresh" size={16} />{probing ? t('detecting') : t('detect')}</button>
    <button class="btn primary" onclick={() => guardSave(saveConnect)}>{t('saveAddress')}</button>
  </div>
{/snippet}
{#snippet pushFormView()}
  <div class="card">
    <div class="card-head">
      <div class="tile blue"><Icon name="bell" /></div>
      <div class="grow"><h2>{t('instant')}</h2><p>{t('instantSub')}</p></div>
      {@render sw(!!instant?.enabled, t('instant'), toggleInstant, !!instant?.legacy_kind_conflict)}
    </div>
    {@render instantNotes()}
    <div class="rowline"><span class="k">{t('objects')}</span><div class="v">{@render objectChips(false)}</div>
      <button class="btn small" onclick={() => go(page === 'wizard' ? '/wizard/2' : '/simple/cameras')}>{t('change')}</button></div>
    <div class="rowline"><span class="k">{t('attachSnapshot')}</span><div class="v"></div>
      {@render sw(pushForm.attach, t('attachSnapshot'), (v) => (pushForm.attach = v),
        !!envFor('alerts.general.attach_snapshot'))}</div>
    {@render envNote('alerts.general.attach_snapshot')}
  </div>
  <div class="card">
    <div class="card-head">
      <div class="tile violet"><Icon name="clock" /></div>
      <div class="grow"><h2>{t('scheduled')}</h2><p>{pushForm.enabled ? t('scheduledOnSub') : t('scheduledOff')}</p></div>
      {@render sw(pushForm.enabled, t('scheduled'), (v) => (pushForm.enabled = v),
        !!envFor('alerts.general.scheduled_summaries'))}
    </div>
    {@render envNote('alerts.general.scheduled_summaries')}
    {#if !scheduledGateOn}<div class="note"><Icon name="alert" size={18} /><span style="flex:1">{t('scheduledGateOff')}</span>{@render advLink('switches')}</div>{/if}
    {#if otherTasks}<div class="note info"><Icon name="layers" size={18} /><span style="flex:1">{t('scheduledOther', { n: otherTasks })}</span>{@render advLink('schedules')}</div>{/if}
    {#if (typed?.general?.genai_schedules_enabled ?? 0) > 0}<div class="note info"><Icon name="layers" size={18} /><span style="flex:1">{t('scheduledGenai')}</span>{@render advLink('genai')}</div>{/if}
    {#if simpleTask?.targets?.length}<div class="note info"><Icon name="layers" size={18} /><span style="flex:1">{t('scheduledTargets')}</span>{@render advLink('channels')}</div>{/if}
    {#if pushForm.enabled}
      <div class="rowline"><span class="k">{t('pushTimes')}</span><div class="v">
        <div class="chips">
          {#each pushForm.times as time, i}
            <span class="time-chip">{time}
              <button type="button" aria-label={t('removeTime')} onclick={() => (pushForm.times = pushForm.times.filter((_: string, j: number) => j !== i))}>×</button></span>
          {/each}
        </div>
        <div style="display:flex;gap:8px;margin-top:10px;max-width:300px">
          <input type="text" id="new-time" value="08:00" inputmode="numeric"
            pattern="[0-9]{2}:[0-9]{2}" aria-label={t('pushTimes')} />
          <button class="btn small" style="white-space:nowrap" onclick={() => {
            const el = document.getElementById('new-time') as HTMLInputElement;
            const v = el?.value?.trim() ?? '';
            if (!/^([01]\d|2[0-3]):[0-5]\d$/.test(v)) { showToast(t('invalidTime'), false); return; }
            if (!pushForm.times.includes(v)) pushForm.times = [...pushForm.times, v].sort();
          }}>+ {t('addTime')}</button>
        </div>
      </div></div>
      <div class="rowline"><span class="k">{t('repeat')}</span><div class="v">
        <div class="chips">
          {#each [{v:'daily',label:t('daily')},{v:'weekday',label:t('weekday')},{v:'weekend',label:t('weekend')},{v:'custom',label:t('customDays')}] as {v, label}}
            <button type="button" class={["chip", (pushForm.repeat === v) && "on"]} onclick={() => (pushForm.repeat = v)}>{label}</button>
          {/each}
        </div>
        {#if pushForm.repeat === 'custom'}
          <div class="chips" style="margin-top:10px">
            {#each [{d:1,label:t('mon')},{d:2,label:t('tue')},{d:3,label:t('wed')},{d:4,label:t('thu')},{d:5,label:t('fri')},{d:6,label:t('sat')},{d:7,label:t('sun')}] as {d, label}}
              <button type="button" class={["chip", (pushForm.weekdays.includes(d)) && "on"]}
                onclick={() => (pushForm.weekdays = pushForm.weekdays.includes(d) ? pushForm.weekdays.filter((x: number) => x !== d) : [...pushForm.weekdays, d])}>{label}</button>
            {/each}
          </div>
        {/if}
      </div></div>
      <h3 style="margin:16px 0 0">{t('pushContent')}</h3>
      <label class="check"><input type="checkbox" bind:checked={pushForm.counts} />
        <span><b>{t('contentCounts')}</b><small>{t('contentCountsSub')}</small></span></label>
      <label class="check"><input type="checkbox" bind:checked={pushForm.snapshots} />
        <span><b>{t('contentShots')}</b><small>{t('contentShotsSub')}</small></span></label>
      {#if pushForm.snapshots && enabledSupported.some((p) => ['discord', 'telegram'].includes(p.provider))}
        <div class="note"><Icon name="alert" size={18} /><span>{t('groupPrivacy')}</span></div>
      {/if}
      <label class="check"><input type="checkbox" bind:checked={pushForm.heartbeat} />
        <span><b>{t('contentHeartbeat')}</b><small>{t('contentHeartbeatSub')}</small></span></label>
      <p style="color:var(--small);font-size:13px">{t('timezoneNote', {
        tz: status?.server_timezone?.label ?? t('serverTimezoneUnknown') })}</p>
    {/if}
    {#if !simpleTask}<p style="color:var(--small);font-size:13px">{t('sendNowEphemeral')}</p>{/if}
    <div style="display:flex;gap:10px;margin-top:16px;flex-wrap:wrap">
      <button class="btn primary" onclick={() => guardSave(savePush)}>{t('save')}</button>
      <button class="btn" onclick={sendSummaryNow}>{t('sendNow')}</button>
    </div>
  </div>
{/snippet}

{#if !booted}
  <div class="empty" style="padding-top:18vh"><Icon name="shield" size={44} /><h3>{t('loading')}</h3></div>
{:else if loadError}
  <div class="empty" style="padding-top:16vh">
    <Icon name="alert" size={44} /><h3>{t('loadFailed')}</h3><p>{loadError}</p>
    <button class="btn primary" onclick={() => location.reload()}>{t('retry')}</button>
  </div>
{:else if caps?.auth?.enabled && !caps.auth.authenticated}
  <div style="max-width:420px;margin:14vh auto;padding:0 18px">
    <div class="card">
      <div class="logo"><Icon name="shield" /></div>
      <h1 style="font-size:24px">{t('loginTitle')}</h1>
      <label for="login-pass">{t('password')}</label>
      <input id="login-pass" type="password" bind:value={loginPass}
        onkeydown={(e) => e.key === 'Enter' && doLogin()} autocomplete="current-password" />
      <button class="btn primary" style="width:100%;margin-top:18px" onclick={doLogin}>{t('login')}</button>
    </div>
  </div>
{:else}
<div class="shell">
  {#if page !== 'wizard'}
    <nav class={['rail', mode === 'advanced' && 'adv']} aria-label="main">
      <div class="logo"><Icon name="shield" /></div>
      {#if mode === 'simple'}
        {#each navItems as item}
          <a href={item.path} class={[page === item.page && 'active']}
            onclick={(e) => { e.preventDefault(); go(item.path); }}>
            <Icon name={item.icon} size={21} />{t(item.key)}</a>
        {/each}
      {:else}
        {#each ADV_GROUPS as g}
          {#if g.pages.length > 1}<div class="rail-group">{ta(g.key)}</div>{/if}
          {#each g.pages as p}
            <a href={advPath(p.id)} class={[advPage === p.id && 'active']}
              onclick={(e) => { e.preventDefault(); go(advPath(p.id)); }}>
              <Icon name={p.icon} size={19} />{ta(p.key)}</a>
          {/each}
        {/each}
      {/if}
    </nav>
  {/if}
  <main class="main">
    <div class="topbar">
      {#if page !== 'wizard'}
        <div class="seg" role="tablist" aria-label="mode">
          <button class={[mode === 'simple' && 'on']} onclick={() => switchMode('simple')}>{t('simpleMode')}</button>
          <button class={[mode === 'advanced' && 'on']} onclick={() => switchMode('advanced')}>{t('advancedMode')}</button>
        </div>
      {/if}
      <span class="pill"><span class={["dot", (healthy) && "ok", (serverConfigured && !healthy) && "bad", (!serverConfigured) && "warn"]}></span>
        {!serverConfigured ? t('notSetUp') : healthy ? `Frigate ${t('connectedRealtime')}` : `Frigate ${t('disconnected')}`}</span>
      <div class="menu-wrap">
        <button class="icon-btn" aria-label={t('settings')} onclick={() => (showSettings = !showSettings)}><Icon name="gear" size={19} /></button>
        {#if showSettings}
          <div class="menu">
            <h3 style="margin:0 0 6px">{t('settings')}</h3>
            <div id="set-mode-label" style="font-size:13px;color:var(--sub);margin:12px 0 6px">{t('modeSetting')}</div>
            <div class="seg" style="width:100%" role="group" aria-labelledby="set-mode-label">
              <button class={[mode === 'simple' && 'on']} style="flex:1"
                onclick={() => { showSettings = false; switchMode('simple'); }}>{t('simpleMode')}</button>
              <button class={[mode === 'advanced' && 'on']} style="flex:1"
                onclick={() => { showSettings = false; switchMode('advanced'); }}>{t('advancedMode')}</button>
            </div>
            <div id="set-lang-label" style="font-size:13px;color:var(--sub);margin:12px 0 6px">{t('language')}</div>
            <div class="seg" style="width:100%" role="group" aria-labelledby="set-lang-label">
              <button class={[lang === 'zh' && 'on']} style="flex:1" disabled={!!envFor('alerts.general.language')}
                onclick={() => changeLang('zh')}>中文</button>
              <button class={[lang === 'en' && 'on']} style="flex:1" disabled={!!envFor('alerts.general.language')}
                onclick={() => changeLang('en')}>English</button>
            </div>
            {@render envNote('alerts.general.language')}
            <label for="set-theme">{t('theme')}</label>
            <select id="set-theme" bind:value={theme} onchange={() => applyTheme()}>
              <option value="light">{t('themeLight')}</option>
              <option value="dark">{t('themeDark')}</option>
              <option value="system">{t('themeSystem')}</option>
            </select>
            <label for="set-pw">{caps?.auth?.enabled ? t('changePassword') : t('consolePassword')}</label>
            {#if caps?.auth?.enabled}
              <input id="set-pw-cur" type="password" bind:value={pwForm.current} placeholder={t('currentPassword')} autocomplete="current-password" style="margin-bottom:8px" />
            {/if}
            <input id="set-pw" type="password" bind:value={pwForm.next} placeholder={t('newPassword')} autocomplete="new-password" />
            <input id="set-pw-confirm" type="password" bind:value={pwForm.confirm} placeholder={t('confirmPassword')}
              autocomplete="new-password" style="margin-top:8px" />
            {#if pwForm.next && pwForm.confirm && pwForm.next !== pwForm.confirm}
              <p style="color:var(--bad);font-size:13px;margin:6px 0 0">{t('passwordMismatch')}</p>
            {/if}
            <button class="btn small" style="margin-top:10px"
              disabled={!pwForm.next || pwForm.next !== pwForm.confirm} onclick={savePassword}>
              {caps?.auth?.enabled ? t('changePassword') : t('setPassword')}</button>
            {#if caps?.auth?.enabled}
              <button class="btn small" style="margin-top:10px" disabled={!pwForm.current}
                onclick={requestClearPassword}>{t('clearPassword')}</button>
              <button class="btn small" style="margin-top:10px" onclick={async () => { await api.logout(); location.reload(); }}>{t('logout')}</button>
            {/if}
            <div style="text-align:right;margin-top:12px">
              <button class="btn small" onclick={() => (showSettings = false)}>{t('close')}</button>
            </div>
          </div>
        {/if}
      </div>
    </div>

    {#if page === 'home'}
      <div class="head-row">
        <div><h1>{statusSentence.title}</h1><p class="sub">{statusSentence.sub}</p></div>
        {#if todaySent !== null}<div class="head-stat">{t('todaySent')} <b>{todaySent}</b> {t('sentUnit')}</div>{/if}
      </div>
      {#if advPresent}
        <div class="banner"><Icon name="layers" size={19} /><span class="grow">{t('advBanner')}</span>
          <button class="btn small" onclick={() => goAdvanced(advDetails[0]?.category)}>{t('view')}</button></div>
      {/if}
      {#if !enabledSupported.length && serverConfigured}
        <div class="note"><Icon name="alert" size={18} /><span class="grow" style="flex:1">{t('incompleteChannel')}</span>
          <button class="btn small" onclick={() => go('/simple/channels')}>{t('goPick')}</button></div>
      {/if}
      <div class="grid2">
        <div class="card">
          <div class="card-head">
            <div class="tile blue"><Icon name="bell" /></div>
            <div class="grow"><h2>{t('instant')}</h2><p>{t('instantSub')}</p></div>
            {@render sw(!!instant?.enabled, t('instant'), toggleInstant, !!instant?.legacy_kind_conflict)}
          </div>
          {@render instantNotes()}
          <button class="rowline" style="width:100%;background:none;border-left:0;border-right:0;border-bottom:0;color:var(--text);text-align:left"
            onclick={() => go('/simple/cameras')}>
            <span class="k">{t('watchWhich')}</span>
            <span class="v">{!camRows.length ? t('camerasNone') : camOn === camRows.length
              ? t('camerasAllOn', { n: camRows.length }) : t('camerasSomeOn', { on: camOn, n: camRows.length })}</span>
            <Icon name="chev" size={17} />
          </button>
          <div class="rowline"><span class="k">{t('objects')}</span><div class="v">{@render objectChips(false)}</div></div>
          <div class="rowline"><span class="k">{t('attachSnapshot')}</span><div class="v"></div>
            {@render sw(typed?.general?.attach_snapshot !== false, t('attachSnapshot'), async (v) => {
              try { await patch({ 'alerts.general.attach_snapshot': v }); initForms(); }
              catch (e) { await handleSaveError(e); }
            }, !!envFor('alerts.general.attach_snapshot'))}</div>
        </div>
        <div class="card">
          <div class="card-head">
            <div class="tile violet"><Icon name="clock" /></div>
            <div class="grow"><h2>{t('scheduled')}</h2>
              <p>{simpleTask?.enabled ? t('scheduledOnSub') : `${t('scheduledSub')} · ${t('scheduledOff')}`}</p></div>
            <button class="btn small" onclick={() => go('/simple/push')}>{t('change')}</button>
          </div>
          {#if !scheduledGateOn}<div class="note"><Icon name="alert" size={18} /><span>{t('scheduledGateOff')}</span></div>{/if}
          {#if !simpleTask?.enabled}
            <div class="rowline"><span class="k">{t('pushTimes')}</span><span class="v">{simpleTask?.times?.[0] ?? '08:00'}</span></div>
            <div class="rowline"><span class="k">{t('pushContent')}</span><span class="v">{t('summaryCounts')} + {t('summaryHeartbeat')}</span></div>
          {/if}
          {#if simpleTask?.enabled}
            <div class="rowline"><span class="k">{t('pushTimes')}</span><span class="v">
              {t('homeScheduledSummary', { repeat: repeatLabel(simpleTask.repeat_type), times: (simpleTask.times ?? []).join(t('listJoin')) })}</span></div>
            <div class="rowline"><span class="k">{t('pushContent')}</span><span class="v">
              {[simpleTask.content_counts && t('summaryCounts'), simpleTask.content_snapshots && t('summaryShots'),
                simpleTask.content_heartbeat && t('summaryHeartbeat')].filter(Boolean).join(' + ')}</span></div>
          {/if}
        </div>
      </div>
      <div class="grid2">
        <div class="card">
          <div class="card-head">
            <div class="tile teal"><Icon name="send" /></div>
            <div class="grow"><h2>{t('sendTo')}{t('colon')}{enabledSupported.length ? enabledSupported.map(profileLabel).join(' · ') : t('sendToNone')}</h2>
              <p>{t('sendToSub')}</p>
              {#if enabledLater.length}<p>{t('sendToLater', { names: enabledLater.map(profileLabel).join(t('listJoin')) })}</p>{/if}</div>
            <button class="btn small" onclick={() => go('/simple/channels')}>{t('change')}</button>
          </div>
        </div>
        <div class="card">
          <div class="card-head">
            <div class="tile orange"><Icon name="bell" /></div>
            <div class="grow"><h2>{t('tryOne')}</h2><p>{t('tryOneSub')}</p></div>
            <button class="btn" onclick={tryOne}>{t('sendTest')}</button>
          </div>
        </div>
      </div>
      <div class="card">
        <div class="card-head"><div class="grow"><h2>{t('recent')}</h2></div>
          <button class="btn small" onclick={refresh}><Icon name="refresh" size={15} />{t('refresh')}</button></div>
        {#if !recent.length}
          <div class="empty"><Icon name="eye" size={34} /><h3>{t('recentEmpty')}</h3><p>{t('recentEmptySub')}</p></div>
        {:else}
          {#each recent as row}
            <button class="recent-row" onclick={() => (detail = row)}>
              {#if typed?.general?.attach_snapshot === false}
                <span class="thumb-ph">{t('thumbPrivacy')}</span>
              {:else if row.thumbnail_available && !thumbBad[row.id]}
                <img class="thumb" src={row.thumbnail_url} alt="" loading="lazy"
                  onerror={() => (thumbBad = { ...thumbBad, [row.id]: true })} />
              {:else}
                <span class="thumb-ph">{thumbBad[row.id] ? t('thumbFailed') : t('thumbNone')}</span>
              {/if}
              <span class="grow"><b>{row.camera || ''}</b>{row.title ? ` · ${row.title}` : ''}
                <span class="when"> {fmtTime(row.ts)}</span>
                {#if row.why_not_pushed}<div style="color:var(--violet);font-size:13px">{lang === 'zh' ? row.why_not_pushed.zh : row.why_not_pushed.en}</div>{/if}
              </span>
              {#if row.decision === 'sent'}<span class="tag ok"><span class="dot ok"></span>{t('sent')}</span>
              {:else if row.decision === 'failed'}<span class="tag bad"><span class="dot bad"></span>{t('failed')}</span>
              {:else}<span class="tag violet"><span class="dot warn"></span>{t('notSent')}</span>{/if}
            </button>
          {/each}
        {/if}
      </div>
      {#if !caps?.auth?.enabled}
        <div class="note" style="margin-top:0"><Icon name="lock" size={18} /><span style="flex:1">{t('passwordRisk')}</span>
          <button class="btn small" onclick={() => (showSettings = true)}>{t('goSettings')}</button></div>
      {/if}

    {:else if page === 'connect'}
      <h1>{t('connectTitle')}</h1><p class="sub">{t('connectSub')}</p>
      <div class="card">
        <div class="card-head">
          <div class="tile blue"><Icon name="wifi" /></div>
          <div class="grow"><h2>Frigate</h2><p>{t('currentConnection')}{t('colon')}{healthy ? t('connStateOk') : t('connStateBad')}</p></div>
          <span class="pill"><span class={["dot", (healthy) && "ok", (serverConfigured && !healthy) && "bad"]}></span>
            {healthy ? t('connectedRealtime') : t('disconnected')}</span>
        </div>
        {@render connectFormView()}
      </div>

    {:else if page === 'cameras'}
      <div class="head-row"><div><h1>{t('camerasTitle')}</h1><p class="sub">{t('camerasSub')}</p></div>
        {#if camRows.length}<div class="head-stat"><b>{camOn}</b> / {camRows.length}</div>{/if}</div>
      <div class="grid2">
        <div class="card">
          {@render cameraList()}
          {#if camRows.length}
            <button class="btn small" style="margin-top:12px" onclick={async () => {
              try { await api.reconcile(); cams = await api.cameras(); showToast(t('saved')); }
              catch (e) { showToast(errText(e), false); }
            }}>{t('reconcile')}</button>
          {/if}
        </div>
        <div class="card">
          <h2>{t('objectsTitle')}</h2><p class="sub" style="margin-bottom:14px">{t('objectsSub')}</p>
          {@render objectChips(true)}
          {#each chips as chip}
            {const sup = $derived(chipSupport(chip.labels))}
            {#if sup === 'none'}<p style="color:var(--small);font-size:13px">{t(chip.key)} · {t('objectUnsupported')}</p>
            {:else if sup === 'partial'}<p style="color:var(--warn);font-size:13px">{t(chip.key)} · {t('objectPartial')}</p>{/if}
            {#if chipState(chip.labels) === 'half'}<p style="color:var(--warn);font-size:13px">{t(chip.key)} · {t('objectHalf')}</p>{/if}
          {/each}
          {#if chipSupport(['package']) === 'unknown'}<div class="note"><Icon name="alert" size={18} /><span>{t('objectUnknown')}</span></div>{/if}
          {#if blockedSelected.length}<div class="note bad"><Icon name="alert" size={18} /><span style="flex:1">{t('objectBlocked')}</span>{@render advLink('labels')}</div>{/if}
          {#if advCategories.includes('labels') || profiles.some((p) => p.has_filters)}
            <div class="note info"><Icon name="layers" size={18} /><span style="flex:1">{t('objectPerCamera')}</span>{@render advLink('labels')}</div>{/if}
          {#if typed?.general?.nosnap === 'drop'}<div class="note info"><Icon name="layers" size={18} /><span style="flex:1">{t('nosnapDrop')}</span>{@render advLink('nosnap')}</div>{/if}
          {@render envNote('alerts.labels.allow')}
          <button class="btn primary" style="margin-top:16px" onclick={requestSaveObjects}>{t('save')}</button>
        </div>
      </div>

    {:else if page === 'channels'}
      <div class="head-row"><div><h1>{t('channelsTitle')}</h1><p class="sub">{t('channelsSub')}</p></div>
        <div class="head-stat">{t('enabledCount', { n: enabledSupported.length })}
          {#if enabledLater.length}<div style="font-size:13px">{t('enabledLaterCount', { n: enabledLater.length })}</div>{/if}
        </div></div>
      <div class="grid2">
        <div class="card">
          <h2 style="margin-bottom:6px">{t('commonChannels')}</h2>
          {#each COMMON as provider}
            {const p = $derived(profileOf(provider))}
            {const health = $derived(chanHealth(provider))}
            <div class={["chan-row", (chanSel === provider) && "sel"]}>
              <button type="button" style="display:flex;gap:14px;align-items:center;background:none;border:0;color:inherit;flex:1;text-align:left;padding:0;min-width:0"
                onclick={() => selectChannel(provider)}>
                <span class={["tile", (p?.enabled) && "teal", (!p?.enabled) && "grey"]} style="width:42px;height:42px"><Icon name="send" size={19} /></span>
                <span class="grow"><b>{chanName(provider)}</b>
                  <small>{p?.enabled ? t('channelOn') : channelConfigured(provider) ? t('channelConfiguredOff') : t('channelNotSet')}
                    {#if health?.last_status === 'sent'}· {t('lastOk')}{:else if health?.last_status === 'failed'}· {t('lastFail')}{/if}</small></span>
              </button>
              {@render sw(!!p?.enabled, chanName(provider), (v) => quickToggleChannel(provider, v))}
            </div>
          {/each}
        </div>
        <div>
          <div class="card">{@render channelForm()}</div>
          <div class="card">
            <h2>{t('moreChannels')}</h2><p class="sub" style="margin-bottom:8px">{t('moreChannelsSub')}</p>
            {#each MORE as provider}
              {const p = $derived(profileOf(provider))}
              {const health = $derived(chanHealth(provider))}
              {const sup = $derived(channelSupported(provider))}
              <div class={["chan-row", (chanSel === provider) && "sel"]}>
                <button type="button" style="display:flex;gap:14px;align-items:center;background:none;border:0;color:inherit;flex:1;text-align:left;padding:0;min-width:0"
                  onclick={() => selectChannel(provider)}>
                  <span class={["tile", (p?.enabled && sup) && "teal", (!p?.enabled || !sup) && "grey"]} style="width:42px;height:42px"><Icon name="send" size={19} /></span>
                  <span class="grow"><b>{chanName(provider)}</b>
                    <small>{!sup ? (p?.enabled ? t('laterEnabled') : t('laterVersionSub'))
                      : p?.enabled ? t('channelOn')
                      : channelConfigured(provider) ? t('channelConfiguredOff') : t('channelNotSet')}
                      {#if provider === 'matrix'}· {t('matrixEncrypted')}{/if}
                      {#if health?.last_status === 'sent'}· {t('lastOk')}{:else if health?.last_status === 'failed'}· {t('lastFail')}{/if}</small></span>
                </button>
                {#if sup}
                  {@render sw(!!p?.enabled, chanName(provider), (v) => quickToggleChannel(provider, v))}
                {:else}
                  {#if p?.enabled}<span class="tag warn">{t('channelOn')}</span>{/if}
                  <span class="tag grey">{t('laterVersion')}</span>
                {/if}
              </div>
            {/each}
          </div>
        </div>
      </div>

    {:else if page === 'push'}
      <h1>{t('pushTitle')}</h1><p class="sub">{t('pushSub')}</p>
      <div class="grid2">
        <div>{@render pushFormView()}</div>
        <div>
          <div class="card">
            <h2>{t('nextPush')}</h2>
            <p class="sub" style="margin:8px 0 0">{simpleTask?.enabled
              ? t('homeScheduledSummary', { repeat: repeatLabel(simpleTask.repeat_type), times: (simpleTask.times ?? []).join(t('listJoin')) })
              : t('scheduledOff')}</p>
            <div class="kv"><span class="k">{t('lastPush')}</span><span>
              {summaries.find((s) => s.id === simpleTask?.id)?.last_summary_at
                ? fmtTime(summaries.find((s) => s.id === simpleTask?.id).last_summary_at) : t('neverPushed')}</span></div>
            <div class="kv"><span class="k">{t('sendTo')}</span><span>
              {enabledSupported.length ? enabledSupported.map(profileLabel).join(' · ') : t('sendToNone')}
              {#if enabledLater.length}<br />{t('sendToLater', { names: enabledLater.map(profileLabel).join(t('listJoin')) })}{/if}
            </span></div>
          </div>
          {#if pushForm.enabled}
            <div class="card">
              <h2>{t('previewTitle', { time: pushForm.times[0] ?? '08:00' })}</h2>
              <p class="sub" style="margin:8px 0 0">{t('previewBody')}{t('colon')}{enabledSupported.map(profileLabel).join(' · ') || t('sendToNone')}</p>
              <p style="color:var(--sub)">{[pushForm.counts && t('summaryCounts'), pushForm.snapshots && t('summaryShots'),
                pushForm.heartbeat && t('summaryHeartbeat')].filter(Boolean).join(' + ')}</p>
            </div>
          {/if}
        </div>
      </div>

    {:else if page === 'wizard'}
      <div style="max-width:860px;margin:0 auto">
        <h1>{t('wizardTitle')}</h1>
        <div class="steps">
          {#each [{n:1,label:t('wiz1')},{n:2,label:t('wiz2')},{n:3,label:t('wiz3')},{n:4,label:t('wiz4')}] as {n, label}}
            <span class={["step", (wizardStep === n) && "on", (wizDone[n - 1]) && "done"]}
              aria-label={`${label} ${wizDone[n - 1] ? t('wizStepDone') : t('wizStepPending')}`}>
              <span class="n">{wizDone[n - 1] ? '✓' : n}</span>{label}</span>
          {/each}
        </div>
        <p class="sub">{t('stepOf', { n: wizardStep })}</p>
        {#if wizardStep === 1}
          <div class="card" style="border-color:var(--accent)">
            <div class="card-head"><div class="tile violet"><Icon name="layers" /></div>
              <div class="grow"><h2>{t('wizImport')}</h2><p>{t('wizImportSub')}</p></div></div>
            <div style="display:flex;gap:10px;margin-top:14px;flex-wrap:wrap">
              <button class="btn" onclick={refresh}>{t('wizImportCheck')}</button>
              <button class="btn" onclick={toggleMigration}>{t('wizImportReport')}</button>
            </div>
            {#if showMigration && migration}
              <h3 style="margin:16px 0 4px">{t('migrationHumanTitle')}</h3>
              {#each migrationRows(migration) as row}<div class="kv"><span>{row}</span></div>{/each}
            {/if}
          </div>
          {#if wizProbeFailed}
            <div class="note"><Icon name="alert" size={18} /><span style="flex:1">{t('wizNeedDetect')}</span>
              <button class="btn small" onclick={() => wizardStep1Next(true)}>{t('wizContinueAnyway')}</button></div>
          {/if}
          <div class="card"><h2>{t('wiz1')}</h2>{@render connectFormView()}</div>
          <div style="display:flex;justify-content:flex-end;gap:10px;flex-wrap:wrap">
            <button class="btn primary" disabled={!connectForm.server.trim() || probing}
              onclick={() => wizardStep1Next()}>{t('next')}</button>
          </div>
        {:else if wizardStep === 2}
          <div class="card"><h2>{t('wiz2')}</h2><p class="sub">{t('wizCamerasSub')}</p>{@render cameraList()}
            {#if !camRows.length}<div class="note"><Icon name="alert" size={18} /><span>{t('wizZeroCamNote')}</span></div>{/if}
            <h3 style="margin:18px 0 10px">{t('objectsTitle')}</h3>
            {@render objectChips(true)}
            {#if chipSupport(['package']) === 'unknown'}
              <div class="note"><Icon name="alert" size={18} /><span>{t('objectUnknown')}</span></div>
            {/if}
          </div>
          <div style="display:flex;justify-content:space-between;gap:10px">
            <button class="btn" onclick={() => go('/wizard/1')}>{t('back')}</button>
            <button class="btn primary" onclick={wizardStep2Next}>{t('next')}</button>
          </div>
        {:else if wizardStep === 3}
          <p class="sub">{t('wizChannelsSub')}</p>
          <div class="grid2">
            <div class="card">
              <h2 style="margin-bottom:6px">{t('commonChannels')}</h2>
              {#each COMMON as provider}
                {const p = $derived(profileOf(provider))}
                <div class={["chan-row", (chanSel === provider) && "sel"]}>
                  <button type="button" style="display:flex;gap:14px;align-items:center;background:none;border:0;color:inherit;flex:1;text-align:left;padding:0;min-width:0"
                    onclick={() => selectChannel(provider)}>
                    <span class={["tile", (p?.enabled) && "teal", (!p?.enabled) && "grey"]} style="width:42px;height:42px"><Icon name="send" size={19} /></span>
                    <span class="grow"><b>{chanName(provider)}</b><small>{p?.enabled ? t('channelOn') : channelConfigured(provider) ? t('channelConfiguredOff') : t('channelNotSet')}</small></span>
                  </button>
                </div>
              {/each}
            </div>
            <div class="card">{@render channelForm()}</div>
          </div>
          <div class="note"><Icon name="alert" size={18} /><span>{t('wizLaterNote')}</span></div>
          <div style="display:flex;justify-content:space-between;gap:10px;flex-wrap:wrap">
            <button class="btn" onclick={() => go('/wizard/2')}>{t('back')}</button>
            <span style="display:flex;gap:10px">
              <button class="btn" onclick={() => requestGuarded(() => {
                ls.set('fnp_channel_later_v1', '1'); navigate('/wizard/4');
              })}>{t('wizLater')}</button>
              <button class="btn primary" onclick={wizardStep3Next}>{t('next')}</button>
            </span>
          </div>
        {:else}
          <p class="sub">{t('wizPushSub')}</p>
          {@render pushFormView()}
          {#if !caps?.auth?.enabled}
            <div class="card">
              <div class="card-head"><div class="tile orange"><Icon name="lock" /></div>
                <div class="grow"><h2>{t('wizPassword')}</h2><p>{t('wizPasswordSub')}</p></div></div>
              <label for="wiz-pw">{t('newPassword')}</label>
              <input id="wiz-pw" type="password" bind:value={pwForm.next} autocomplete="new-password" />
              <label for="wiz-pw-confirm">{t('confirmPassword')}</label>
              <input id="wiz-pw-confirm" type="password" bind:value={pwForm.confirm} autocomplete="new-password" />
              {#if pwForm.next && pwForm.confirm && pwForm.next !== pwForm.confirm}
                <p style="color:var(--bad);font-size:13px">{t('passwordMismatch')}</p>
              {/if}
              <button class="btn" style="margin-top:12px"
                disabled={!pwForm.next || pwForm.next !== pwForm.confirm}
                onclick={savePassword}>{t('setPassword')}</button>
            </div>
          {/if}
          <div style="display:flex;justify-content:space-between;gap:10px">
            <button class="btn" onclick={() => go('/wizard/3')}>{t('back')}</button>
            <button class="btn primary" onclick={wizardFinish}>{t('wizDone')}</button>
          </div>
        {/if}
      </div>

    {:else if page === 'advanced'}
      <Advanced page={advPage} {lang} {cfg} {status} {controls} {cams} {caps}
        {go} reload={loadAll} toast={showToast}
        openSettings={() => { window.scrollTo(0, 0); showSettings = true; }}
        {theme} setTheme={(v) => { theme = v; applyTheme(); }}
        {changeLang} switchSimple={() => switchMode('simple')} {signals}
        onDirty={(d) => { if (advDirty !== d) advDirty = d; }}
        onRegister={(h) => { advSave = h.save; advDiscard = h.discard; }} />
    {/if}
  </main>
  {#if page !== 'wizard' && mode === 'simple'}
    <nav class="bottom-nav" aria-label="simple-mobile">
      {#each navItems as item}
        <a href={item.path} class={[page === item.page && 'active']}
          onclick={(e) => { e.preventDefault(); go(item.path); }}>
          <Icon name={item.icon} size={21} />{t(item.key)}</a>
      {/each}
    </nav>
  {:else if page !== 'wizard' && mode === 'advanced'}
    <nav class="bottom-nav" aria-label="advanced-mobile">
      {#each ADV_GROUPS as g}
        <a href={advPath(g.pages[0].id)}
          class={[advGroupOf(advPage).id === g.id && 'active']}
          onclick={(e) => { e.preventDefault(); go(advPath(g.pages[0].id)); }}>
          <Icon name={g.icon} size={21} />{ta(g.key)}</a>
      {/each}
    </nav>
  {/if}
</div>

{#if showSwitchConfirm}
  <div class="modal-bg" role="dialog" aria-modal="true" aria-label={t('switchToSimpleTitle')}>
    <div class="modal">
      <h2>{t('switchToSimpleTitle')}</h2>
      <div class="kv"><span>{t('switchLine1')}</span></div>
      <div class="kv"><span>{t('switchLine2')}</span></div>
      <div class="kv"><span>{t('switchLine3')}</span></div>
      <label class="check"><input type="checkbox" bind:checked={dontRemind} /><span>{t('dontRemind')}</span></label>
      <div class="actions">
        <button class="btn" onclick={() => (showSwitchConfirm = false)}>{t('cancel')}</button>
        <button class="btn primary" onclick={confirmSwitchSimple}>{t('switchConfirm')}</button>
      </div>
    </div>
  </div>
{/if}
{#if pendingAction}
  <div class="modal-bg" role="dialog" aria-modal="true" aria-label={t('unsavedTitle')}>
    <div class="modal">
      <h2>{t('unsavedTitle')}</h2><p class="sub">{t('unsavedSub')}</p>
      <div class="actions">
        <button class="btn" onclick={() => (pendingAction = null)}>{t('stayHere')}</button>
        <button class="btn" onclick={pendingDiscard}>{t('discardAndGo')}</button>
        <button class="btn primary" onclick={pendingSave}>{t('saveAndGo')}</button>
      </div>
    </div>
  </div>
{/if}
{#if confirmAction}
  <div class="modal-bg" role="dialog" aria-modal="true" aria-label={t('confirmTitle')}>
    <div class="modal">
      <h2>{t('confirmTitle')}</h2><p class="sub">{confirmAction.text}</p>
      <div class="actions">
        <button class="btn" onclick={() => (confirmAction = null)}>{t('cancel')}</button>
        <button class="btn primary" onclick={async () => {
          const a = confirmAction; confirmAction = null; if (a) await a.run();
        }}>{t('confirmProceed')}</button>
      </div>
    </div>
  </div>
{/if}
{#if conflict}
  <div class="modal-bg" role="dialog" aria-modal="true" aria-label={t('conflictTitle')}>
    <div class="modal">
      <h2>{t('conflictTitle')}</h2><p class="sub">{t('conflictSub')}</p>
      {#each Object.entries(conflict.attempt?.changes ?? {}) as [path, mine]}
        <div class="kv"><span class="k">{path}</span>
          <span>{t('conflictMine')}{t('colon')}{displayValue(mine)}<br />
          {t('conflictTheirs')}{t('colon')}{displayValue(getPath(conflict.latest?.config, path))}</span></div>
      {/each}
      <div class="actions">
        <button class="btn" onclick={conflictStay}>{t('conflictStay')}</button>
        <button class="btn" onclick={conflictDiscard}>{t('conflictDiscard')}</button>
        <button class="btn primary" onclick={conflictRetry}>{t('conflictRetry')}</button>
      </div>
    </div>
  </div>
{/if}
{#if detail}
  <div class="modal-bg" role="dialog" aria-modal="true">
    <div class="modal">
      <h2>{detail.camera || t('recent')}</h2>
      {#if typed?.general?.attach_snapshot !== false && detail.thumbnail_available && !thumbBad[detail.id]}
        <img src={detail.thumbnail_url} alt="" style="width:100%;border-radius:14px"
          onerror={() => (thumbBad = { ...thumbBad, [detail.id]: true })} />
      {:else}
        <div class="thumb-ph" style="width:100%;height:140px">{typed?.general?.attach_snapshot === false ? t('thumbPrivacy') : t('thumbNone')}</div>
      {/if}
      <div class="kv"><span class="k">{t('detailWhen')}</span><span>{fmtTime(detail.ts)}</span></div>
      <div class="kv"><span class="k">{t('detailStatus')}</span><span>{
        detail.decision === 'sent' ? t('sent')
        : detail.decision === 'failed' ? t('failed') : t('notSent')}</span></div>
      {#if detail.title}<div class="kv"><span class="k">{t('detailObject')}</span><span>{detail.title}</span></div>{/if}
      {#if detail.why_not_pushed}
        <div class="note info"><Icon name="layers" size={18} /><span>
          <b>{t('detailWhy')}{t('colon')}</b>{lang === 'zh' ? detail.why_not_pushed.zh : detail.why_not_pushed.en}</span></div>
      {/if}
      <div class="actions"><button class="btn primary" onclick={() => (detail = null)}>{t('close')}</button></div>
    </div>
  </div>
{/if}
{#if toast}
  <div class="toast" role="status"><span class={["dot", (toast.ok) && "ok", (!toast.ok) && "bad"]}></span>{toast.text}</div>
{/if}
{/if}
