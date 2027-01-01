<script lang="ts">
  import Icon from './lib/Icon.svelte';
  import { api, ApiError, COMMON, MORE, CHANNEL_NAMES, CHANNEL_FIELDS, CHANNEL_HELP } from './lib/api';
  import { dict, fmt, type Lang, type SimpleKey, type AdvKey } from './lib/i18n';

  const ls = {
    get(k: string) { try { return localStorage.getItem(k); } catch { return null; } },
    set(k: string, v: string) { try { localStorage.setItem(k, v); } catch { /* private mode */ } },
    del(k: string) { try { localStorage.removeItem(k); } catch { /* ignore */ } },
  };

  let lang = $state<Lang>(ls.get('fnp_lang_v1') === 'en' ? 'en' : 'zh');
  const t = (k: SimpleKey, vars: Record<string, string | number> = {}) => fmt(dict[lang].simple[k], vars);
  const ta = (k: AdvKey) => dict[lang].adv[k];
  let theme = $state(ls.get('fnp_theme_v1') ?? 'system');
  function applyTheme() {
    if (theme === 'light' || theme === 'dark') document.documentElement.dataset.theme = theme;
    else delete document.documentElement.dataset.theme;
    ls.set('fnp_theme_v1', theme);
  }
  applyTheme();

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
  const enabledSupported = $derived(enabledProfiles.filter((p) => COMMON.includes(p.provider)));
  const healthy = $derived(!!status?.connection?.healthy);
  const serverConfigured = $derived(!!typed?.frigate?.server);
  const channelBad = $derived((status?.channels ?? []).some((c: any) => c.enabled && c.supported_m1 && c.last_status === 'failed'));
  const mode = $derived(route.startsWith('/advanced') ? 'advanced' : 'simple');
  const page = $derived.by(() => {
    const p = route.split('#')[0];
    if (p.startsWith('/advanced')) return 'advanced';
    if (p.startsWith('/wizard')) return 'wizard';
    const seg = p.replace('/simple/', '').replace('/simple', '') || 'home';
    return ['home', 'connect', 'cameras', 'channels', 'push'].includes(seg) ? seg : 'home';
  });
  const wizardStep = $derived(Math.min(4, Math.max(1, parseInt(route.split('/')[2] ?? '1') || 1)));

  function navigate(path: string) {
    history.pushState(null, '', path);
    route = path;
    window.scrollTo(0, 0);
  }
  addEventListener('popstate', () => (route = location.pathname + location.hash));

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
      if (wizardStep === 3 && snap({ f: chanForm, e: chanEnabled, s: chanSel }) !== snapshots0.channel) return 'channels';
      if (wizardStep === 4 && snap(pushForm) !== snapshots0.push) return 'push';
    }
    return '';
  });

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
    const task = (typed?.general?.scheduled_summaries ?? []).find((x: any) => x.simple_managed)
      ?? (typed?.general?.scheduled_summaries ?? [])[0];
    pushForm = task ? {
      enabled: !!task.enabled, times: task.times?.length ? [...task.times] : ['08:00'],
      repeat: task.repeat_type || 'daily', weekdays: task.weekdays?.length ? [...task.weekdays] : [1],
      counts: task.content_counts !== false, snapshots: !!task.content_snapshots,
      heartbeat: task.content_heartbeat !== false, attach: typed?.general?.attach_snapshot !== false,
    } : { enabled: false, times: ['08:00'], repeat: 'daily', weekdays: [1], counts: true, snapshots: false, heartbeat: true, attach: typed?.general?.attach_snapshot !== false };
    selectChannel(chanSel, true);
    markClean();
  }
  function profileOf(provider: string, index = 0) {
    return profiles.find((p) => p.provider === provider && p.index === index);
  }
  function selectChannel(provider: string, keepSnap = false) {
    chanSel = provider;
    const p = profileOf(provider);
    chanEnabled = !!p?.enabled;
    const form: Record<string, any> = {};
    for (const fd of CHANNEL_FIELDS[provider] ?? []) {
      const v = p?.fields?.[fd.key];
      if (v && typeof v === 'object') form[fd.key] = ''; // secret marker {set}
      else if (v !== undefined && v !== null) form[fd.key] = v;
      else form[fd.key] = fd.type === 'checkbox' ? false : '';
    }
    chanForm = form;
    if (!keepSnap) snapshots0 = { ...snapshots0, channel: snap({ f: chanForm, e: chanEnabled, s: chanSel }) };
  }

  async function loadAll() {
    caps = await api.capabilities();
    if (caps.auth?.enabled && !caps.auth?.authenticated) { booted = true; return; }
    const [c, s, ct, cm, rc, sm] = await Promise.all([
      api.config(), api.status(), api.controls(), api.cameras(), api.recent(8), api.summaries(),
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
      loadError = e instanceof Error ? e.message : String(e);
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

  async function refresh() {
    try { await loadAll(); showToast(t('saved')); } catch (e) { showToast(errText(e), false); }
  }
  function errText(e: unknown): string {
    if (e instanceof ApiError) {
      if (e.status === 409) return t('versionConflict');
      return e.message || t('genericError');
    }
    return t('genericError');
  }
  async function patch(changes: Record<string, unknown>, onlyIfMissing: string[] = []) {
    const out = await api.patchSimple(cfg.version, changes, onlyIfMissing);
    cfg = { ...cfg, version: out.version };
    const [c, s] = await Promise.all([api.config(), api.status()]);
    cfg = c; status = s;
    return out;
  }

  // ---------- save handlers ----------
  async function saveConnect() {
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
    if (Object.keys(changes).length) await patch(changes, onlyMissing);
    probe = null;
    initForms();
  }
  async function saveObjects() {
    await patch({ 'alerts.labels.allow': [...objectSel] });
    initForms();
  }
  function channelChanges(provider: string, form: Record<string, any>, enabled: boolean) {
    const p = profileOf(provider);
    const changes: Record<string, unknown> = {};
    if (!!p?.enabled !== enabled) changes[`alerts.${provider}[0].enabled`] = enabled;
    for (const fd of CHANNEL_FIELDS[provider] ?? []) {
      const v = form[fd.key];
      const old = p?.fields?.[fd.key];
      if (fd.type === 'password') { if (v) changes[`alerts.${provider}[0].${fd.key}`] = v; continue; }
      if (fd.type === 'number') {
        if (v !== '' && v !== null && Number(v) !== Number(old ?? NaN)) changes[`alerts.${provider}[0].${fd.key}`] = Number(v);
        continue;
      }
      if (v !== (old ?? (fd.type === 'checkbox' ? false : ''))) changes[`alerts.${provider}[0].${fd.key}`] = v;
    }
    return changes;
  }
  async function saveChannel() {
    const changes = channelChanges(chanSel, chanForm, chanEnabled);
    if (Object.keys(changes).length) await patch(changes);
    if (chanEnabled) ls.del('fnp_channel_later_v1');
    initForms();
  }
  async function savePush() {
    const raw: any[] = cfg?.config?.alerts?.general?.scheduled_summaries ?? [];
    const existing = raw.find((x) => x.simple_managed);
    const task = {
      ...(existing ?? {}),
      id: existing?.id ?? 'simple-digest',
      enabled: pushForm.enabled,
      times: [...new Set(pushForm.times.filter(Boolean))].sort(),
      repeat: { type: pushForm.repeat, weekdays: pushForm.repeat === 'custom' ? [...pushForm.weekdays].sort() : [] },
      content: { counts: pushForm.counts, snapshots: pushForm.snapshots, heartbeat: pushForm.heartbeat },
      targets: existing?.targets ?? [],
      simple_managed: true,
    };
    const arr = existing ? raw.map((x) => (x.simple_managed ? task : x)) : [...raw, task];
    const changes: Record<string, unknown> = { 'alerts.general.scheduled_summaries': arr };
    if (pushForm.attach !== (typed.general.attach_snapshot !== false)) changes['alerts.general.attach_snapshot'] = pushForm.attach;
    await patch(changes);
    summaries = (await api.summaries()).summaries ?? [];
    initForms();
  }
  const savers: Record<string, () => Promise<void>> = {
    connect: saveConnect, cameras: saveObjects, channels: saveChannel, push: savePush,
  };
  async function saveCurrent() {
    const d = dirtyPage;
    if (!d) return;
    await savers[d]();
    showToast(t('saved'));
  }
  async function guardSave(fn: () => Promise<void>) {
    try { await fn(); showToast(t('saved')); }
    catch (e) { showToast(`${t('saveFailed')}：${errText(e)}`, false); if (e instanceof ApiError && e.status === 409) loadAll().catch(() => {}); }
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
    try {
      await api.setSwitch(cam.switch_slug, next);
      cams = await api.cameras();
    } catch (e) {
      if (e instanceof ApiError && e.status === 404) {
        try { await api.reconcile(); cams = await api.cameras(); showToast(t('saved')); return; }
        catch (e2) { showToast(errText(e2), false); return; }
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
      probe = { reachable: false, message: errText(e), human_form_needed: true, cameras: [], fill: {} };
      connectForm.showMsg = true;
    } finally {
      ls.set('fnp_connect_signals_v1', JSON.stringify(sig));
      probing = false;
    }
  }
  async function testChannel(provider: string, form?: Record<string, any>) {
    const fields: Record<string, unknown> = {};
    const src = form ?? chanForm;
    for (const fd of CHANNEL_FIELDS[provider] ?? []) {
      const v = src[fd.key];
      if (v !== '' && v !== undefined && v !== null) fields[fd.key] = fd.type === 'number' ? Number(v) : v;
    }
    try {
      const out = await api.channelTest(provider, fields);
      status = await api.status().catch(() => status);
      if (out.status === 'sent') showToast(t('testSent'));
      else showToast(`${t('testFailed')}：${out.outcome?.detail ?? out.status}`, false);
      return out.status === 'sent';
    } catch (e) { showToast(`${t('testFailed')}：${errText(e)}`, false); return false; }
  }
  async function tryOne() {
    if (!enabledSupported.length) { showToast(t('testNoChannel'), false); return; }
    let okCount = 0;
    for (const p of enabledSupported) {
      const form: Record<string, any> = {};
      for (const fd of CHANNEL_FIELDS[p.provider] ?? []) {
        const v = p.fields?.[fd.key];
        if (v !== undefined && !(v && typeof v === 'object')) form[fd.key] = v;
      }
      if (await testChannel(p.provider, form)) okCount += 1;
    }
    if (okCount) showToast(t('testSent'));
  }
  async function quickToggleChannel(provider: string, next: boolean) {
    const p = profileOf(provider);
    if (next) {
      const missing = (CHANNEL_FIELDS[provider] ?? []).filter((fd) => {
        if (!fd.required) return false;
        const v = p?.fields?.[fd.key];
        return v === undefined || v === '' || (v && typeof v === 'object' && !v.set);
      });
      if (missing.length) { selectChannel(provider); showToast(t('fillFirst'), false); return; }
    }
    try {
      await patch({ [`alerts.${provider}[0].enabled`]: next });
      if (provider === chanSel) chanEnabled = next;
      initForms();
      showToast(t('saved'));
    } catch (e) { showToast(errText(e), false); }
  }
  async function sendSummaryNow() {
    const task = (typed?.general?.scheduled_summaries ?? []).find((x: any) => x.simple_managed)
      ?? (typed?.general?.scheduled_summaries ?? [])[0];
    if (!enabledSupported.length) { showToast(t('sendNowNoChannel'), false); return; }
    try {
      if (!task) { await savePush(); }
      const id = task?.id ?? 'simple-digest';
      const out = await api.runSummary(id);
      showToast(out?.status === 'sent' || out?.sent ? t('sendNowOk') : `${t('sendNowOk')}（${out?.status ?? ''}）`);
      summaries = (await api.summaries()).summaries ?? [];
    } catch (e) { showToast(errText(e), false); }
  }

  // ---------- mode switch / navigation guard ----------
  let pendingNav = $state<string | null>(null);
  let showSwitchConfirm = $state(false);
  let dontRemind = $state(false);
  function go(path: string) {
    if (dirtyPage && path !== route) { pendingNav = path; return; }
    navigate(path);
  }
  function switchMode(target: 'simple' | 'advanced') {
    if (target === mode) return;
    const dest = target === 'advanced' ? '/advanced' : '/simple/home';
    if (target === 'simple' && !ls.get('fnp_no_switch_remind_v1')) {
      if (dirtyPage) { pendingNav = dest; return; }
      showSwitchConfirm = true; return;
    }
    ls.set('fnp_mode_v1', target);
    go(dest);
  }
  function confirmSwitchSimple() {
    if (dontRemind) ls.set('fnp_no_switch_remind_v1', '1');
    showSwitchConfirm = false;
    ls.set('fnp_mode_v1', 'simple');
    navigate('/simple/home');
  }
  async function pendingSave() {
    const dest = pendingNav; pendingNav = null;
    try { await saveCurrent(); } catch (e) { showToast(errText(e), false); return; }
    if (dest) {
      if (dest.startsWith('/advanced')) ls.set('fnp_mode_v1', 'advanced');
      if (dest.startsWith('/simple')) {
        ls.set('fnp_mode_v1', 'simple');
        if (mode === 'advanced' && !ls.get('fnp_no_switch_remind_v1')) { showSwitchConfirm = true; return; }
      }
      navigate(dest);
    }
  }
  function pendingDiscard() {
    const dest = pendingNav; pendingNav = null;
    initForms();
    if (dest) {
      if (dest.startsWith('/advanced')) ls.set('fnp_mode_v1', 'advanced');
      if (dest.startsWith('/simple')) {
        ls.set('fnp_mode_v1', 'simple');
        if (mode === 'advanced' && !ls.get('fnp_no_switch_remind_v1')) { showSwitchConfirm = true; return; }
      }
      navigate(dest);
    }
  }

  // ---------- derived view helpers ----------
  const camRows = $derived<any[]>(cams?.cameras ?? []);
  const camOn = $derived(camRows.filter((c) => c.switch_enabled).length);
  const trackUnion = $derived.by(() => {
    const s = new Set<string>();
    for (const c of camRows) if (c.enabled_in_frigate !== false) for (const l of c.track_labels ?? []) s.add(l);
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
  const simpleTask = $derived((typed?.general?.scheduled_summaries ?? []).find((x: any) => x.simple_managed)
    ?? (typed?.general?.scheduled_summaries ?? [])[0] ?? null);
  const otherTasks = $derived((typed?.general?.scheduled_summaries ?? []).filter((x: any) => x !== simpleTask).length);
  const repeatLabel = (r: string) => r === 'weekday' ? t('weekday') : r === 'weekend' ? t('weekend') : r === 'custom' ? t('customDays') : t('daily');
  const chanName = (p: string) => p === 'smtp' ? (lang === 'zh' ? 'SMTP 邮件' : 'SMTP email') : (CHANNEL_NAMES[p] ?? p);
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
    if (d.toDateString() === yday.toDateString()) return (lang === 'zh' ? '昨天 ' : 'Yesterday ') + hm;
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
    if (!enabledSupported.length) return { title: t('statusNoChannel'), sub: t('statusNoChannelSub'), tone: 'warn' };
    if (channelBad) return { title: t('statusChannelBad'), sub: t('statusChannelBadSub'), tone: 'bad' };
    if (instant && !instant.enabled) return { title: t('statusInstantOff'), sub: t('statusInstantOffSub'), tone: 'warn' };
    if (!globalOn) return { title: t('statusInstantOff'), sub: t('globalOff'), tone: 'warn' };
    return { title: t('allGood'), sub: t('allGoodSub'), tone: 'ok' };
  });
  let thumbBad = $state<Record<string, boolean>>({});
  let detail = $state<any>(null);
  let showSettings = $state(false);
  let loginPass = $state('');
  let pwForm = $state({ current: '', next: '' });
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
  async function changeLang(next: Lang) {
    try {
      await patch({ 'alerts.general.language': next });
      lang = next; ls.set('fnp_lang_v1', next); document.documentElement.lang = next;
      initForms(); showToast(t('saved'));
    } catch (e) { showToast(errText(e), false); }
  }
  async function savePassword() {
    try {
      await api.setPassword(caps?.auth?.enabled ? pwForm.current : null, pwForm.next);
      pwForm = { current: '', next: '' };
      caps = await api.capabilities();
      showToast(t('passwordSaved'));
    } catch (e) { showToast(errText(e), false); }
  }
  const advCategories = $derived.by(() => {
    const cats: string[] = [...(status?.advanced_categories ?? [])];
    const rows: any[] = status?.switches?.rows ?? [];
    if (rows.some((r) => r.kind && !r.enabled)) cats.push('switches');
    if (profiles.some((p) => p.index > 0 && p.enabled)) cats.push('channels');
    if ((typed?.general?.genai_schedules_enabled ?? 0) > 0 && !cats.includes('schedules')) cats.push('schedules');
    return [...new Set(cats)];
  });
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
{#snippet instantNotes()}
  {#if !globalOn}<div class="note"><Icon name="alert" size={18} /><span>{t('globalOff')}</span></div>{/if}
  {#if instant?.legacy_kind_conflict}<div class="note bad"><Icon name="alert" size={18} /><span>{t('instantConflict')}</span></div>
  {:else if instant?.other_instant_off?.length}<div class="note"><Icon name="alert" size={18} /><span>{t('instantOtherOff')}</span></div>{/if}
{/snippet}
{#snippet objectChips(editable: boolean)}
  <div class="chips">
    {#each chips as chip}
      {const st = $derived(chipState(chip.labels))}
      {const sup = $derived(chipSupport(chip.labels))}
      <button type="button" class={["chip", (st === 'on') && "on", (st === 'half') && "half"]}
        disabled={sup === 'none'} aria-disabled={!editable}
        title={sup === 'none' ? t('objectUnsupported') : sup === 'partial' ? t('objectPartial') : ''}
        onclick={() => editable && toggleChip(chip.labels)}>
        {#if st === 'on'}<Icon name="check" size={14} />{/if}{t(chip.key)}
      </button>
    {/each}
    <button type="button" class={["chip", (allChipsOn) && "on"]} aria-disabled={!editable}
      onclick={() => editable && (objectSel = ['person', 'car', 'cat', 'dog', 'package'])}>{t('allObjects')}</button>
  </div>
{/snippet}
{#snippet cameraList()}
  {#if cams?.stale && camRows.length}<div class="note"><Icon name="alert" size={18} /><span>{t('cameraStale')}</span></div>{/if}
  {#if !camRows.length}
    <div class="empty">
      <Icon name="video" size={36} />
      <h3>{cams?.source === 'unavailable' ? t('cameraUnavailable') : t('cameraZero')}</h3>
      <p>{cams?.source === 'unavailable' ? t('cameraUnavailableSub') : t('cameraZeroSub')}</p>
      <button class="btn" onclick={async () => { cams = await api.cameras().catch(() => cams); }}><Icon name="refresh" size={16} />{t('redetect')}</button>
    </div>
  {:else}
    {#each camRows as cam}
      <div class="rowline">
        <div class="tile blue" style="width:42px;height:42px"><Icon name="video" size={20} /></div>
        <div class="v">
          <b>{cam.id}</b>
          {#if cam.excluded}<div style="color:var(--warn);font-size:13px">{t('cameraExcluded')}</div>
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
    {@render sw(chanEnabled, chanName(chanSel), (v) => (chanEnabled = v))}
  </div>
  {#each CHANNEL_FIELDS[chanSel] ?? [] as fd}
    {const secretSet = $derived(fd.type === 'password' && p?.fields?.[fd.key]?.set)}
    {#if fd.type === 'checkbox'}
      <label class="check" style="margin:0">
        <input type="checkbox" bind:checked={chanForm[fd.key]} />
        <span><b>{lang === 'zh' ? (fd.labelZh ?? fd.label) : fd.label}</b></span>
      </label>
    {:else}
      <label for={`f-${fd.key}`}>{lang === 'zh' ? (fd.labelZh ?? fd.label) : fd.label}{fd.required ? ` · ${t('required')}` : ''}</label>
      <input id={`f-${fd.key}`} type={fd.type === 'password' ? 'password' : fd.type === 'number' ? 'number' : 'text'}
        bind:value={chanForm[fd.key]} placeholder={secretSet ? t('passwordSet') : (fd.hint ?? '')} autocomplete="off" />
    {/if}
  {/each}
  {#if CHANNEL_HELP[chanSel]}
    <p style="color:var(--sub);font-size:14px"><b>{t('whereToGet')}：</b>{CHANNEL_HELP[chanSel][lang]}</p>
  {/if}
  {#if profiles.filter((x) => x.provider === chanSel && x.index > 0).length}
    <div class="note info"><Icon name="layers" size={18} /><span>
      {t('extraProfiles', { n: profiles.filter((x) => x.provider === chanSel && x.index > 0).length })}
      {#if profiles.some((x) => x.provider === chanSel && x.index > 0 && x.enabled)}· {t('extraProfilesOn')}{/if}
    </span></div>
  {/if}
  {#if p?.has_filters || p?.fallback}<div class="note info"><Icon name="layers" size={18} /><span>{t('channelAdvNote')}</span></div>{/if}
  {#if chanSel === 'bark' && chanEnabled && !typed?.frigate?.public_url}
    <div class="note"><Icon name="alert" size={18} /><span>{t('publicUrlNote')}</span></div>
  {/if}
  <div style="display:flex;gap:10px;margin-top:16px;flex-wrap:wrap">
    <button class="btn primary" onclick={() => guardSave(saveChannel)}>{t('save')}</button>
    <button class="btn" onclick={() => testChannel(chanSel)}>{t('sendTest')}</button>
  </div>
{/snippet}
{#snippet connectFormView()}
  {#if typed?.frigate?.webapi_enabled}<div class="note bad"><Icon name="alert" size={18} /><span>{t('webapiRetired')}</span></div>{/if}
  <label for="frigate-server">{t('frigateAddress')} · {t('required')}</label>
  <input id="frigate-server" bind:value={connectForm.server} placeholder="http://192.168.1.10:5000" autocomplete="off" />
  <p style="color:var(--small);font-size:13px;margin:6px 0 0">{t('addressHint')}</p>
  <div class="grid2" style="gap:14px">
    <div><label for="frigate-user">{t('username')} · {t('optional')}</label>
      <input id="frigate-user" bind:value={connectForm.username} autocomplete="off" /></div>
    <div><label for="frigate-pass">{t('password')} · {t('optional')}</label>
      <input id="frigate-pass" type="password" bind:value={connectForm.password}
        placeholder={typed?.frigate?.password_set ? t('passwordSet') : ''} autocomplete="off" /></div>
  </div>
  <p style="color:var(--small);font-size:13px">{t('accountHint')}</p>
  {#if probe}
    {#if probe.reachable && !probe.human_form_needed}
      <div class="note ok"><Icon name="check" size={18} /><span>
        {Object.keys(probe.fill ?? {}).length ? t('detectOkFill') : t('detectOk', { n: probe.cameras?.length ?? 0 })}
      </span></div>
    {:else if probe.reachable}
      <div class="note"><Icon name="alert" size={18} /><span>{probe.mqtt_trial_ok === false ? t('detectTrialFail') : t('detectNeedForm')}</span></div>
    {:else}
      <div class="note bad"><Icon name="alert" size={18} /><span><b>{t('detectFail')}</b> · {t('detectFailHint')} {t('certHint')}</span></div>
    {/if}
  {/if}
  {#if connectForm.showMsg}
    <h3 style="margin:20px 0 4px">{t('msgServer')}</h3>
    <p style="color:var(--sub);font-size:14px;margin:0">{t('msgServerHint')}</p>
    <div class="grid2" style="gap:14px">
      <div><label for="msg-server">{t('msgAddress')}</label>
        <input id="msg-server" bind:value={connectForm.mqttServer} placeholder="192.168.1.10" autocomplete="off" /></div>
      <div><label for="msg-port">{t('port')}</label>
        <input id="msg-port" type="number" min="1" max="65535" bind:value={connectForm.mqttPort} /></div>
      <div><label for="msg-user">{t('username')} · {t('optional')}</label>
        <input id="msg-user" bind:value={connectForm.mqttUser} autocomplete="off" /></div>
      <div><label for="msg-pass">{t('password')} · {t('optional')}</label>
        <input id="msg-pass" type="password" bind:value={connectForm.mqttPass}
          placeholder={typed?.frigate?.mqtt_password_set ? t('passwordSet') : ''} autocomplete="off" /></div>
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
      <button class="btn small" onclick={() => go('/simple/cameras')}>{t('change')}</button></div>
    <div class="rowline"><span class="k">{t('attachSnapshot')}</span><div class="v"></div>
      {@render sw(pushForm.attach, t('attachSnapshot'), (v) => (pushForm.attach = v))}</div>
  </div>
  <div class="card">
    <div class="card-head">
      <div class="tile violet"><Icon name="clock" /></div>
      <div class="grow"><h2>{t('scheduled')}</h2><p>{pushForm.enabled ? t('scheduledOnSub') : t('scheduledOff')}</p></div>
      {@render sw(pushForm.enabled, t('scheduled'), (v) => (pushForm.enabled = v))}
    </div>
    {#if !scheduledGateOn}<div class="note"><Icon name="alert" size={18} /><span>{t('scheduledGateOff')}</span></div>{/if}
    {#if otherTasks}<div class="note info"><Icon name="layers" size={18} /><span>{t('scheduledOther', { n: otherTasks })}</span></div>{/if}
    {#if (typed?.general?.genai_schedules_enabled ?? 0) > 0}<div class="note info"><Icon name="layers" size={18} /><span>{t('scheduledGenai')}</span></div>{/if}
    {#if simpleTask?.targets?.length}<div class="note info"><Icon name="layers" size={18} /><span>{t('scheduledTargets')}</span></div>{/if}
    {#if pushForm.enabled}
      <div class="rowline"><span class="k">{t('pushTimes')}</span><div class="v">
        <div class="chips">
          {#each pushForm.times as time, i}
            <span class="time-chip">{time}
              <button type="button" aria-label="remove" onclick={() => (pushForm.times = pushForm.times.filter((_: string, j: number) => j !== i))}>×</button></span>
          {/each}
        </div>
        <div style="display:flex;gap:8px;margin-top:10px;max-width:300px">
          <input type="time" id="new-time" value="08:00" />
          <button class="btn small" style="white-space:nowrap" onclick={() => {
            const el = document.getElementById('new-time') as HTMLInputElement;
            if (el?.value && !pushForm.times.includes(el.value)) pushForm.times = [...pushForm.times, el.value].sort();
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
      {#if pushForm.snapshots && enabledProfiles.some((p) => ['discord', 'telegram'].includes(p.provider))}
        <div class="note"><Icon name="alert" size={18} /><span>{t('groupPrivacy')}</span></div>
      {/if}
      <label class="check"><input type="checkbox" bind:checked={pushForm.heartbeat} />
        <span><b>{t('contentHeartbeat')}</b><small>{t('contentHeartbeatSub')}</small></span></label>
      <p style="color:var(--small);font-size:13px">{t('timezoneNote', { tz: Intl.DateTimeFormat().resolvedOptions().timeZone })}</p>
    {/if}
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
    <nav class="rail" aria-label="simple">
      <div class="logo"><Icon name="shield" /></div>
      {#if mode === 'simple'}
        {#each navItems as item}
          <a href={item.path} class={[page === item.page && 'active']}
            onclick={(e) => { e.preventDefault(); go(item.path); }}>
            <Icon name={item.icon} size={21} />{t(item.key)}</a>
        {/each}
      {:else}
        <a href="/advanced" class="active" onclick={(e) => { e.preventDefault(); go('/advanced'); }}>
          <Icon name="layers" size={21} />{t('advanced')}</a>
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
            <label for="set-lang">{t('language')}</label>
            <select id="set-lang" value={lang} onchange={(e) => changeLang((e.target as HTMLSelectElement).value as Lang)}>
              <option value="zh">中文</option><option value="en">English</option>
            </select>
            <label for="set-theme">{t('theme')}</label>
            <select id="set-theme" bind:value={theme} onchange={applyTheme}>
              <option value="system">{t('themeSystem')}</option>
              <option value="light">{t('themeLight')}</option>
              <option value="dark">{t('themeDark')}</option>
            </select>
            <label for="set-pw">{caps?.auth?.enabled ? t('changePassword') : t('consolePassword')}</label>
            {#if caps?.auth?.enabled}
              <input id="set-pw-cur" type="password" bind:value={pwForm.current} placeholder={t('currentPassword')} autocomplete="current-password" style="margin-bottom:8px" />
            {/if}
            <input id="set-pw" type="password" bind:value={pwForm.next} placeholder={t('newPassword')} autocomplete="new-password" />
            <button class="btn small" style="margin-top:10px" disabled={!pwForm.next} onclick={savePassword}>
              {caps?.auth?.enabled ? t('changePassword') : t('setPassword')}</button>
            {#if caps?.auth?.enabled}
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
      {#if status?.advanced_rules_present}
        <div class="banner"><Icon name="layers" size={19} /><span class="grow">{t('advBanner')}</span>
          <button class="btn small" onclick={() => switchMode('advanced')}>{t('view')}</button></div>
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
              try { await patch({ 'alerts.general.attach_snapshot': v }); initForms(); } catch (e) { showToast(errText(e), false); }
            })}</div>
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
              {t('homeScheduledSummary', { repeat: repeatLabel(simpleTask.repeat_type), times: (simpleTask.times ?? []).join('、') })}</span></div>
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
            <div class="grow"><h2>{t('sendTo')}{lang === 'zh' ? '：' : ': '}{enabledProfiles.length ? enabledProfiles.map(profileLabel).join(' · ') : t('sendToNone')}</h2>
              <p>{t('sendToSub')}</p></div>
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
          <div class="grow"><h2>Frigate</h2><p>{healthy ? t('connStateOk') : t('connStateBad')}</p></div>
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
          {#if cams?.source === 'unavailable'}<div class="note"><Icon name="alert" size={18} /><span>{t('objectUnknown')}</span></div>{/if}
          {#if blockedSelected.length}<div class="note bad"><Icon name="alert" size={18} /><span>{t('objectBlocked')}</span></div>{/if}
          {#if advCategories.includes('labels') || profiles.some((p) => p.has_filters)}
            <div class="note info"><Icon name="layers" size={18} /><span>{t('objectPerCamera')}</span></div>{/if}
          {#if typed?.general?.nosnap === 'drop'}<div class="note info"><Icon name="layers" size={18} /><span>{t('nosnapDrop')}</span></div>{/if}
          <button class="btn primary" style="margin-top:16px" onclick={() => guardSave(saveObjects)}>{t('save')}</button>
        </div>
      </div>

    {:else if page === 'channels'}
      <div class="head-row"><div><h1>{t('channelsTitle')}</h1><p class="sub">{t('channelsSub')}</p></div>
        <div class="head-stat">{t('enabledCount', { n: enabledProfiles.length })}</div></div>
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
                  <small>{p?.enabled ? t('channelOn') : t('channelNotSet')}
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
              <div class="chan-row">
                <span class="tile grey" style="width:42px;height:42px"><Icon name="send" size={19} /></span>
                <span class="grow"><b>{chanName(provider)}</b>
                  <small>{p?.enabled ? t('laterEnabled') : t('laterVersionSub')}
                    {#if provider === 'matrix'}· {t('matrixEncrypted')}{/if}</small></span>
                <span class="tag grey">{t('laterVersion')}</span>
                {@render sw(false, chanName(provider), () => {}, true)}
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
              ? t('homeScheduledSummary', { repeat: repeatLabel(simpleTask.repeat_type), times: (simpleTask.times ?? []).join('、') })
              : t('scheduledOff')}</p>
            <div class="kv"><span class="k">{t('lastPush')}</span><span>
              {summaries.find((s) => s.id === simpleTask?.id)?.last_summary_at
                ? fmtTime(summaries.find((s) => s.id === simpleTask?.id).last_summary_at) : t('neverPushed')}</span></div>
            <div class="kv"><span class="k">{t('sendTo')}</span><span>
              {enabledProfiles.length ? enabledProfiles.map(profileLabel).join(' · ') : t('sendToNone')}</span></div>
          </div>
          {#if pushForm.enabled}
            <div class="card">
              <h2>{t('previewTitle', { time: pushForm.times[0] ?? '08:00' })}</h2>
              <p class="sub" style="margin:8px 0 0">{t('previewBody')}：{enabledProfiles.map(profileLabel).join(' · ') || t('sendToNone')}</p>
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
            <span class={["step", (wizardStep === n) && "on", (wizardStep > n) && "done"]}>
              <span class="n">{wizardStep > n ? '✓' : n}</span>{label}</span>
          {/each}
        </div>
        <p class="sub">{t('stepOf', { n: wizardStep })}</p>
        {#if wizardStep === 1}
          <div class="card" style="border-color:var(--accent)">
            <div class="card-head"><div class="tile violet"><Icon name="layers" /></div>
              <div class="grow"><h2>{t('wizImport')}</h2><p>{t('wizImportSub')}</p></div></div>
            <div style="display:flex;gap:10px;margin-top:14px;flex-wrap:wrap">
              <button class="btn" onclick={async () => { await loadAll(); showToast(t('saved')); }}>{t('wizImportCheck')}</button>
              <button class="btn" onclick={toggleMigration}>{t('wizImportReport')}</button>
            </div>
            {#if showMigration && migration}<pre class="report">{JSON.stringify(migration, null, 2)}</pre>{/if}
          </div>
          <div class="card"><h2>{t('wiz1')}</h2>{@render connectFormView()}</div>
          <div style="display:flex;justify-content:flex-end;gap:10px">
            <button class="btn primary" disabled={!connectForm.server.trim()} onclick={async () => {
              try { await saveConnect(); navigate('/wizard/2'); } catch (e) { showToast(errText(e), false); }
            }}>{t('next')}</button>
          </div>
        {:else if wizardStep === 2}
          <div class="card"><h2>{t('wiz2')}</h2><p class="sub">{t('wizCamerasSub')}</p>{@render cameraList()}</div>
          <div style="display:flex;justify-content:space-between;gap:10px">
            <button class="btn" onclick={() => navigate('/wizard/1')}>{t('back')}</button>
            <button class="btn primary" onclick={() => navigate('/wizard/3')}>{t('next')}</button>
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
                    <span class="grow"><b>{chanName(provider)}</b><small>{p?.enabled ? t('channelOn') : t('channelNotSet')}</small></span>
                  </button>
                </div>
              {/each}
            </div>
            <div class="card">{@render channelForm()}</div>
          </div>
          <div class="note"><Icon name="alert" size={18} /><span>{t('wizLaterNote')}</span></div>
          <div style="display:flex;justify-content:space-between;gap:10px;flex-wrap:wrap">
            <button class="btn" onclick={() => navigate('/wizard/2')}>{t('back')}</button>
            <span style="display:flex;gap:10px">
              <button class="btn" onclick={() => { ls.set('fnp_channel_later_v1', '1'); navigate('/wizard/4'); }}>{t('wizLater')}</button>
              <button class="btn primary" onclick={async () => {
                try { await saveChannel(); navigate('/wizard/4'); } catch (e) { showToast(errText(e), false); }
              }}>{t('next')}</button>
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
              <button class="btn" style="margin-top:12px" disabled={!pwForm.next} onclick={savePassword}>{t('setPassword')}</button>
            </div>
          {/if}
          <div style="display:flex;justify-content:space-between;gap:10px">
            <button class="btn" onclick={() => navigate('/wizard/3')}>{t('back')}</button>
            <button class="btn primary" onclick={async () => {
              try {
                if (dirtyPage === 'push') await savePush();
                if (objectSel.length) await saveObjects().catch(() => {});
                ls.set('fnp_wizard_done_v1', '1');
                ls.set('fnp_mode_v1', 'simple');
                navigate('/simple/home');
              } catch (e) { showToast(errText(e), false); }
            }}>{t('wizDone')}</button>
          </div>
        {/if}
      </div>

    {:else if page === 'advanced'}
      <h1>{ta('title')}</h1><p class="sub">{ta('readonly')}</p>
      <div class="card">
        <div class="card-head"><div class="tile violet"><Icon name="layers" /></div>
          <div class="grow"><h2>{ta('later')}</h2><p>{ta('laterSub')}</p></div></div>
        <p style="color:var(--sub)">{ta('homekit')}</p>
        <button class="btn primary" onclick={() => switchMode('simple')}>{t('simpleMode')}</button>
      </div>
      <div class="card" id="rules">
        <h2>{ta('enabledRules')}</h2>
        {#if !advCategories.length}
          <p class="sub" style="margin:10px 0 0">{ta('noRules')}</p>
        {:else}
          {#each advCategories as cat}
            <div class="kv" id={`cat-${cat}`}><span>{ta((`cat_${cat}` in dict[lang].adv ? `cat_${cat}` : 'cat_other') as AdvKey)}</span>
              <span class="tag violet"><span class="dot ok"></span>{t('advBanner')}</span></div>
          {/each}
        {/if}
        {#if enabledProfiles.some((p) => !COMMON.includes(p.provider))}
          <div class="kv"><span>{enabledProfiles.filter((p) => !COMMON.includes(p.provider)).map(profileLabel).join(' · ')}</span>
            <span class="tag grey">{t('laterVersion')}</span></div>
        {/if}
      </div>
      <div class="card">
        <div class="card-head"><div class="grow"><h2>{ta('migration')}</h2><p>{ta('migrationSub')}</p></div>
          <button class="btn" onclick={toggleMigration}>{t('view')}</button></div>
        {#if showMigration && migration}<pre class="report">{JSON.stringify(migration, null, 2)}</pre>{/if}
      </div>
      <div class="card">
        <h2>{ta('connectSignals')}</h2>
        <div class="kv"><span class="k">{ta('attempts')}</span><span>{signals().attempts ?? 0}</span></div>
        <div class="kv"><span class="k">{ta('failures')}</span><span>{signals().failures ?? 0}</span></div>
        <div class="kv"><span class="k">{ta('lastStep')}</span><span>{signals().lastStep || '—'}</span></div>
      </div>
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
{#if pendingNav}
  <div class="modal-bg" role="dialog" aria-modal="true" aria-label={t('unsavedTitle')}>
    <div class="modal">
      <h2>{t('unsavedTitle')}</h2><p class="sub">{t('unsavedSub')}</p>
      <div class="actions">
        <button class="btn" onclick={() => (pendingNav = null)}>{t('stayHere')}</button>
        <button class="btn" onclick={pendingDiscard}>{t('discardAndGo')}</button>
        <button class="btn primary" onclick={pendingSave}>{t('saveAndGo')}</button>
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
      {#if detail.title}<div class="kv"><span class="k">{t('detailObject')}</span><span>{detail.title}</span></div>{/if}
      {#if detail.why_not_pushed}
        <div class="note info"><Icon name="layers" size={18} /><span>
          <b>{t('detailWhy')}：</b>{lang === 'zh' ? detail.why_not_pushed.zh : detail.why_not_pushed.en}</span></div>
      {/if}
      <div class="actions"><button class="btn primary" onclick={() => (detail = null)}>{t('close')}</button></div>
    </div>
  </div>
{/if}
{#if toast}
  <div class="toast" role="status"><span class={["dot", (toast.ok) && "ok", (!toast.ok) && "bad"]}></span>{toast.text}</div>
{/if}
{/if}
