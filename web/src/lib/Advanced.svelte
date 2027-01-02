<script lang="ts">
  // Advanced mode: 5 groups / 11 pages (SPEC §2.2). Overview and the
  // three rule pages are wired to real data (status / config /
  // controls / records + config/advanced patch + switch toggles);
  // the rest are honest skeletons over existing capability entries
  // with milestone labels. No fake controls, no fake data: where an
  // API does not exist yet the page says so instead of showing 0.
  import Icon from './Icon.svelte';
  import { api, ApiError, CHANNEL_NAMES, CHANNEL_ADV_FIELDS,
    CHANNEL_IGNORESSL, COMMON, MORE, download } from './api';
  import { dict, fmt, type Lang, type AdvKey, type SimpleKey } from './i18n';
  import { advPageOf, advGroupOf, advPath } from './advanced';
  import { qrSvgPath } from './qr';

  let { page, lang, cfg, status, controls, cams, caps, go, reload, toast,
    openSettings, theme, setTheme, changeLang, switchSimple, signals,
    onDirty, onRegister }:
    { page: string; lang: Lang; cfg: any; status: any; controls: any; cams: any;
      caps: any; go: (p: string) => void; reload: () => Promise<void>;
      toast: (text: string, ok?: boolean) => void; openSettings: () => void;
      theme: string; setTheme: (v: string) => void; changeLang: (v: Lang) => void;
      switchSimple: () => void; signals: () => any;
      onDirty: (d: boolean) => void;
      onRegister: (h: { save: () => Promise<void>; discard: () => void }) => void } = $props();

  const ta = (k: AdvKey, vars: Record<string, string | number> = {}) => fmt(dict[lang].adv[k], vars);
  const ts = (k: SimpleKey, vars: Record<string, string | number> = {}) => fmt(dict[lang].simple[k], vars);
  const meta = $derived(advPageOf(page));
  const group = $derived(advGroupOf(page));

  const raw = $derived<any>(cfg?.config ?? {});
  const typed = $derived<any>(cfg?.typed ?? {});
  const alerts = $derived<any>(raw.alerts ?? {});
  const general = $derived<any>(alerts.general ?? {});
  const profiles = $derived<any[]>(typed.profiles ?? []);
  const healthy = $derived(!!status?.connection?.healthy);
  const serverSet = $derived(!!typed.frigate?.server);
  const mqttSet = $derived(!!status?.connection?.mqtt_configured);

  function envFor(path: string): string | null {
    for (const e of cfg?.env_managed ?? []) {
      const p = String(e.path ?? '');
      if (path === p || path.startsWith(p + '.') || path.startsWith(p + '[')
        || p.startsWith(path + '.') || p.startsWith(path + '[')) return String(e.var ?? '');
    }
    return null;
  }
  const asList = (v: any): string[] =>
    Array.isArray(v) ? v.map((x) => String(x)) : v === undefined || v === null || v === '' ? [] : [String(v)];
  const listText = (v: any) => asList(v).join('\n');
  const parseList = (s: string) =>
    [...new Set(s.split(/[\n,]/).map((x) => x.trim()).filter(Boolean))];
  const chanName = (p: string) => (p === 'smtp' ? ts('smtpName') : (CHANNEL_NAMES[p] ?? p));
  const profileKey = (p: any) => `${p.provider}#${p.index}`;
  function fmtTime(tsv: number | string) {
    if (!tsv) return ta('dash');
    // Epoch seconds (queue/ledger) or RFC3339 (backup/update).
    const d = typeof tsv === 'string' ? new Date(tsv) : new Date(tsv * 1000);
    if (Number.isNaN(d.getTime())) return ta('dash');
    const hm = d.toLocaleTimeString(lang === 'zh' ? 'zh-CN' : 'en-US',
      { hour: '2-digit', minute: '2-digit', hour12: false });
    if (d.toDateString() === new Date().toDateString()) return hm;
    return d.toLocaleDateString(lang === 'zh' ? 'zh-CN' : 'en-US') + ' ' + hm;
  }
  function durationText(secs: number) {
    if (secs < 90) return ts('seconds', { n: Math.max(1, Math.round(secs)) });
    if (secs < 5400) return ts('minutes', { n: Math.round(secs / 60) });
    return ts('hours', { n: Math.round(secs / 360) / 10 });
  }
  const errCode = (e: unknown) => (e instanceof ApiError ? e.code : 'error');

  // ---------- saving (config/advanced patch, version token) ----------
  let saving = $state(false);
  let conflict = $state(false);
  async function save(changes: Record<string, unknown>, clear: string[] = []) {
    if (!Object.keys(changes).length && !clear.length) { toast(ts('noChanges')); return; }
    saving = true;
    try {
      await api.patchAdvanced(cfg.version, changes, clear);
      conflict = false;
      await reload();
      toast(ta('saved'));
    } catch (e) {
      if (e instanceof ApiError && (e.code === 'version_conflict' || e.code === 'external_change')) {
        conflict = true;
      } else {
        toast(ta('saveFailed', { code: errCode(e) }), false);
      }
    } finally { saving = false; }
  }
  async function reloadAll() {
    conflict = false;
    try { await reload(); } catch (e) { toast(ta('saveFailed', { code: errCode(e) }), false); }
  }

  // ---------- drafts for the editable rule pages ----------
  let draft = $state<any>({});
  let draftKey = '';
  function initDraft() {
    const a = alerts, g = general;
    draft = {
      zonesAllow: listText(a.zones?.allow), zonesBlock: listText(a.zones?.block),
      unzoned: a.zones?.unzoned ?? 'allow',
      labelsAllow: listText(a.labels?.allow), labelsBlock: listText(a.labels?.block),
      minScore: a.labels?.min_score ?? 0,
      subAllow: listText(a.sublabels?.allow), subBlock: listText(a.sublabels?.block),
      plateEnabled: !!a.license_plate?.enabled,
      plateAllow: listText(a.license_plate?.allow), plateBlock: listText(a.license_plate?.block),
      nosnap: g.nosnap ?? 'allow', audioOnly: g.audio_only ?? 'allow',
      genaiEnabled: g.genai?.enabled !== false, genaiUpdate: g.genai?.update_notif !== false,
      noMatch: a.routing?.no_match ?? 'all',
      quietStart: a.quiet?.start ?? '', quietEnd: a.quiet?.end ?? '',
      muteEnabled: !!a.mute?.enabled, muteCameras: listText(a.mute?.cameras),
      cooldown: g.cooldown ?? 0, hourlyCap: g.max_notifications_per_hour ?? 0,
      visitMerge: g.visit_merge ?? '',
      incidentEnabled: !!g.incident_grouping?.enabled,
      incidentWindow: g.incident_grouping?.window_seconds ?? 180,
      incidentLabels: listText(g.incident_grouping?.labels),
      recapEnabled: !!g.silence_recap?.enabled,
      reremindEnabled: !!g.threat_reremind?.enabled,
      reremindInterval: g.threat_reremind?.interval_minutes ?? 10,
      reremindMax: g.threat_reremind?.max_reminders ?? 2,
      genaiIdle: g.genai?.summary_idle_time ?? 300,
    };
  }
  let draftSnap = '';
  $effect(() => {
    const key = `${page}|${cfg?.version ?? ''}`;
    if (key !== draftKey) {
      draftKey = key;
      initDraft();
      draftSnap = JSON.stringify(draft);
    }
  });
  // Unsaved-edit guard registration (SPEC §1.1): navigation and
  // mode switches ask save/discard instead of dropping drafts.
  $effect(() => {
    const editable = ['rules', 'silence', 'grouping'].includes(page);
    const tplDirty = page === 'rules' && tplProfile
      && tplText !== (typeof tplProfile.fields?.template === 'string'
        ? tplProfile.fields.template : '');
    onDirty((editable && (JSON.stringify(draft) !== draftSnap || !!tplDirty))
      || (page === 'channels' && !!chanForm
        && JSON.stringify(chanForm) !== chanFormSnap));
  });
  $effect(() => {
    const p = page;
    onRegister({
      save: async () => {
        if (p === 'rules') await saveRules();
        else if (p === 'silence') await saveSilence();
        else if (p === 'grouping') await saveGrouping();
        else if (p === 'channels') await saveChanForm();
      },
      discard: () => {
        initDraft(); draftSnap = JSON.stringify(draft); tplLoadedFor = '';
        chanForm = null; chanEditKey = '';
      },
    });
  });

  function rulesChanges(): Record<string, unknown> {
    const a = alerts, g = general;
    const ch: Record<string, unknown> = {};
    const putList = (path: string, text: string, old: any) => {
      const next = parseList(text);
      if (JSON.stringify(next) !== JSON.stringify(asList(old))) ch[path] = next;
    };
    putList('alerts.zones.allow', draft.zonesAllow, a.zones?.allow);
    putList('alerts.zones.block', draft.zonesBlock, a.zones?.block);
    if (draft.unzoned !== (a.zones?.unzoned ?? 'allow')) ch['alerts.zones.unzoned'] = draft.unzoned;
    putList('alerts.labels.allow', draft.labelsAllow, a.labels?.allow);
    putList('alerts.labels.block', draft.labelsBlock, a.labels?.block);
    if (Number(draft.minScore) !== Number(a.labels?.min_score ?? 0)) {
      ch['alerts.labels.min_score'] = Number(draft.minScore);
    }
    putList('alerts.sublabels.allow', draft.subAllow, a.sublabels?.allow);
    putList('alerts.sublabels.block', draft.subBlock, a.sublabels?.block);
    if (draft.plateEnabled !== !!a.license_plate?.enabled) {
      ch['alerts.license_plate.enabled'] = draft.plateEnabled;
    }
    putList('alerts.license_plate.allow', draft.plateAllow, a.license_plate?.allow);
    putList('alerts.license_plate.block', draft.plateBlock, a.license_plate?.block);
    if (draft.nosnap !== (g.nosnap ?? 'allow')) ch['alerts.general.nosnap'] = draft.nosnap;
    if (draft.audioOnly !== (g.audio_only ?? 'allow')) ch['alerts.general.audio_only'] = draft.audioOnly;
    if (draft.genaiEnabled !== (g.genai?.enabled !== false)) ch['alerts.general.genai.enabled'] = draft.genaiEnabled;
    if (draft.genaiUpdate !== (g.genai?.update_notif !== false)) ch['alerts.general.genai.update_notif'] = draft.genaiUpdate;
    if (draft.noMatch !== (a.routing?.no_match ?? 'all')) ch['alerts.routing.no_match'] = draft.noMatch;
    for (const k of Object.keys(ch)) if (envFor(k)) delete ch[k];
    return ch;
  }
  function saveRules() { return save(rulesChanges()); }
  function saveSilence() {
    const a = alerts;
    const ch: Record<string, unknown> = {};
    const clear: string[] = [];
    const qs = String(draft.quietStart ?? '').trim(), qe = String(draft.quietEnd ?? '').trim();
    if (qs !== (a.quiet?.start ?? '')) { if (qs) ch['alerts.quiet.start'] = qs; else clear.push('alerts.quiet.start'); }
    if (qe !== (a.quiet?.end ?? '')) { if (qe) ch['alerts.quiet.end'] = qe; else clear.push('alerts.quiet.end'); }
    if (draft.muteEnabled !== !!a.mute?.enabled) ch['alerts.mute.enabled'] = draft.muteEnabled;
    const muteCams = parseList(draft.muteCameras);
    if (JSON.stringify(muteCams) !== JSON.stringify(asList(a.mute?.cameras))) {
      ch['alerts.mute.cameras'] = muteCams;
    }
    for (const k of Object.keys(ch)) if (envFor(k)) delete ch[k];
    return save(ch, clear.filter((k) => !envFor(k)));
  }
  function saveGrouping() {
    const g = general;
    const ch: Record<string, unknown> = {};
    const num = (path: string, v: any, old: any) => {
      if (Number(v) !== Number(old ?? 0)) ch[path] = Number(v);
    };
    num('alerts.general.cooldown', draft.cooldown, g.cooldown);
    num('alerts.general.max_notifications_per_hour', draft.hourlyCap, g.max_notifications_per_hour);
    if (draft.visitMerge !== (g.visit_merge ?? '')) ch['alerts.general.visit_merge'] = draft.visitMerge;
    if (draft.incidentEnabled !== !!g.incident_grouping?.enabled) {
      ch['alerts.general.incident_grouping.enabled'] = draft.incidentEnabled;
    }
    num('alerts.general.incident_grouping.window_seconds', draft.incidentWindow,
      g.incident_grouping?.window_seconds ?? 180);
    const il = parseList(draft.incidentLabels);
    if (JSON.stringify(il) !== JSON.stringify(asList(g.incident_grouping?.labels))) {
      ch['alerts.general.incident_grouping.labels'] = il;
    }
    if (draft.recapEnabled !== !!g.silence_recap?.enabled) {
      ch['alerts.general.silence_recap.enabled'] = draft.recapEnabled;
    }
    if (draft.reremindEnabled !== !!g.threat_reremind?.enabled) {
      ch['alerts.general.threat_reremind.enabled'] = draft.reremindEnabled;
    }
    num('alerts.general.threat_reremind.interval_minutes', draft.reremindInterval,
      g.threat_reremind?.interval_minutes ?? 10);
    num('alerts.general.threat_reremind.max_reminders', draft.reremindMax,
      g.threat_reremind?.max_reminders ?? 2);
    num('alerts.general.genai.summary_idle_time', draft.genaiIdle,
      g.genai?.summary_idle_time ?? 300);
    for (const k of Object.keys(ch)) if (envFor(k)) delete ch[k];
    return save(ch);
  }

  // ---------- template editing ----------
  let tplKey = $state('');
  let tplText = $state('');
  let tplLoadedFor = '';
  const tplProfile = $derived(profiles.find((p) => profileKey(p) === tplKey) ?? profiles[0] ?? null);
  $effect(() => {
    if (page !== 'rules') return;
    const p = tplProfile;
    const key = p ? `${profileKey(p)}|${cfg?.version ?? ''}` : '';
    if (key && key !== tplLoadedFor) {
      tplLoadedFor = key;
      tplKey = profileKey(p);
      tplText = typeof p.fields?.template === 'string' ? p.fields.template : '';
    }
  });
  function saveTemplate() {
    const p = tplProfile;
    if (!p) return;
    const path = `alerts.${p.provider}[${p.index}].template`;
    if (envFor(path)) { toast(ta('envNote', { var: envFor(path) ?? '' }), false); return; }
    return save({ [path]: tplText });
  }

  // ---------- change preview (replay) ----------
  let replayWindow = $state(24 * 7);
  let replayBusy = $state(false);
  let replayResult = $state<any>(null);
  let replayError = $state('');
  async function runReplay() {
    replayBusy = true;
    replayError = '';
    try {
      replayResult = await api.replayPreview({
        patch: rulesChanges(),
        window_hours: replayWindow,
        limit: 200,
      });
    } catch (e) {
      replayResult = null;
      replayError = errCode(e);
    } finally { replayBusy = false; }
  }
  const replayCounts = $derived(replayResult?.counts ?? {});

  // ---------- feedback mark (ledger detail) ----------
  async function markFeedback(verdict: string) {
    if (!recDetail?.id) return;
    try {
      await api.feedback(recDetail.id, verdict);
      recDetail = { ...recDetail, feedback: verdict || undefined };
      toast(ta('feedbackSaved'));
    } catch (e) { toast(ta('feedbackFailed', { code: errCode(e) }), false); }
  }

  // ---------- switches ----------
  const switchRows = $derived.by(() => {
    const root = controls?.switches ?? {};
    const rows = Object.entries<any>(root.switches ?? {}).map(([slug, r]) => ({
      slug, name: r.name || slug, type: r.type || 'custom',
      kind: r.target?.kind || '', targetId: r.target?.id || '',
      enabled: r.enabled !== false, aid: r.aid,
    }));
    const order = ['global', 'camera', 'custom'];
    return rows.sort((x, y) =>
      (order.indexOf(x.type) - order.indexOf(y.type)) || x.slug.localeCompare(y.slug));
  });
  const scenes = $derived(Object.entries<any>(controls?.switches?.scenes ?? {}));
  const sensors = $derived(Object.entries<any>(controls?.switches?.sensors ?? {}));
  function kindLabel(kind: string, type: string) {
    const k = type === 'global' ? 'kindGlobal'
      : kind === 'instant' ? 'kindInstant' : kind === 'scheduled' ? 'kindScheduled'
      : kind === 'camera' ? 'kindCamera' : kind === 'channel' ? 'kindChannel'
      : kind === 'all' ? 'kindAll' : 'kindCustom';
    return ta(k as AdvKey);
  }
  async function toggleSwitch(slug: string, next: boolean) {
    try {
      await api.setSwitch(slug, next);
      await reload();
      toast(ta('saved'));
    } catch (e) { toast(ta('switchToggleFailed', { code: errCode(e) }), false); }
  }
  async function toggleRoutingRule(i: number, next: boolean) {
    await save({ [`alerts.routing.rules[${i}].enabled`]: next });
  }

  // ---------- overview records sample ----------
  let sample = $state<any[] | null>(null);
  let sampleTotal = $state(0);
  let sampleError = $state('');
  let sampleFor = '';
  async function loadSample() {
    sampleError = '';
    try {
      const r = await api.records('limit=500');
      sample = r.records ?? [];
      sampleTotal = r.total ?? (sample?.length ?? 0);
    } catch (e) { sample = null; sampleError = errCode(e); }
  }
  $effect(() => {
    if (page === 'overview' && sampleFor !== 'overview') {
      sampleFor = 'overview';
      void loadSample();
      void loadAgg();
    }
    if (page !== 'overview') sampleFor = '';
  });
  const todayStart = () => { const d = new Date(); d.setHours(0, 0, 0, 0); return d.getTime() / 1000; };
  // Server-side aggregate (/ledger/summary over the full ledger);
  // the 500-row sample below only feeds recent rows + the 7d
  // per-channel success rate, and is labelled as a sample there.
  let agg = $state<any>(null);
  let aggTrend = $state<{ label: string; n: number }[] | null>(null);
  let aggError = $state('');
  async function loadAgg() {
    aggError = '';
    try {
      const lo = todayStart();
      agg = await api.ledgerSummary(`from_ts=${lo}&to_ts=${lo + 86400}`);
      const days: { label: string; n: number }[] = [];
      for (let i = 6; i >= 0; i--) {
        const d = new Date(); d.setHours(0, 0, 0, 0); d.setDate(d.getDate() - i);
        const dlo = d.getTime() / 1000;
        const sum = await api.ledgerSummary(`from_ts=${dlo}&to_ts=${dlo + 86400}`);
        const byDec = Object.fromEntries((sum.by_decision ?? []).map((x: any) => [x.key, x.count]));
        days.push({ label: `${d.getMonth() + 1}/${d.getDate()}`,
          n: (byDec.sent ?? 0) + (byDec.suppressed ?? 0) + (byDec.failed ?? 0) + (byDec.partial ?? 0) });
      }
      aggTrend = days;
    } catch (e) { agg = null; aggTrend = null; aggError = errCode(e); }
  }
  const today = $derived.by(() => {
    const byDec = Object.fromEntries((agg?.by_decision ?? []).map((x: any) => [x.key, x.count]));
    const byKind = Object.fromEntries((agg?.by_kind ?? []).map((x: any) => [x.key, x.count]));
    return {
      events: byKind.alert ?? 0,
      entries: agg?.total ?? 0,
      sent: byDec.sent ?? 0, suppressed: byDec.suppressed ?? 0,
      failed: byDec.failed ?? 0, partial: byDec.partial ?? 0,
    };
  });
  const trend = $derived(aggTrend ?? []);
  const trendMax = $derived(Math.max(1, ...trend.map((d) => d.n)));
  const success7d = $derived.by(() => {
    const lo = Date.now() / 1000 - 7 * 86400;
    const per = new Map<string, { sent: number; failed: number }>();
    for (const r of sample ?? []) {
      if ((r.ts ?? 0) < lo) continue;
      for (const d of r.deliveries ?? []) {
        if (d.status !== 'sent' && d.status !== 'failed') continue;
        const key = `${d.provider}#${d.index ?? 0}`;
        const cur = per.get(key) ?? { sent: 0, failed: 0 };
        cur[d.status as 'sent' | 'failed'] += 1;
        per.set(key, cur);
      }
    }
    return [...per.entries()].map(([key, v]) => ({
      key, ...v, rate: Math.round((v.sent / (v.sent + v.failed)) * 100),
    })).sort((a, b) => a.key.localeCompare(b.key));
  });
  const inQuietNow = $derived.by(() => {
    const s = alerts.quiet?.start, e = alerts.quiet?.end;
    if (!s || !e) return null;
    const mins = (v: string) => {
      const m = /^(\d{1,2}):(\d{2})$/.exec(String(v).trim());
      return m ? Number(m[1]) * 60 + Number(m[2]) : null;
    };
    const a = mins(s), b = mins(e);
    if (a === null || b === null) return null;
    const now = new Date().getHours() * 60 + new Date().getMinutes();
    const inside = a <= b ? now >= a && now < b : now >= a || now < b;
    return inside ? `${s}–${e}` : null;
  });
  const offSwitches = $derived(switchRows.filter((r) => !r.enabled).map((r) => r.slug));

  // ---------- ledger page ----------
  let fDecision = $state('');
  let fKind = $state('');
  let fCamera = $state('');
  let fQ = $state('');
  let recRows = $state<any[] | null>(null);
  let recTotal = $state(0);
  let recOffset = $state(0);
  let recError = $state('');
  let recDetail = $state<any>(null);
  const PAGE_SIZE = 20;
  async function loadRecords(offset = 0) {
    recError = '';
    recOffset = offset;
    const qs = new URLSearchParams({ limit: String(PAGE_SIZE), offset: String(offset) });
    if (fDecision) qs.set('decision', fDecision);
    if (fKind.trim()) qs.set('kind', fKind.trim());
    if (fCamera.trim()) qs.set('camera', fCamera.trim());
    if (fQ.trim()) qs.set('q', fQ.trim());
    try {
      const r = await api.records(qs.toString());
      recRows = r.records ?? [];
      recTotal = r.total ?? (recRows?.length ?? 0);
    } catch (e) { recRows = null; recError = errCode(e); }
  }
  let recFor = '';
  $effect(() => {
    if (page === 'records' && recFor !== 'records') { recFor = 'records'; void loadRecords(0); }
    if (page !== 'records') recFor = '';
  });
  async function openDetail(row: any) {
    recDetail = row;
    try {
      const d = await api.recordDetail(row.id);
      if (d && typeof d === 'object') recDetail = { ...row, ...(d.record ?? d) };
    } catch { /* list row already carries gates/deliveries */ }
  }
  function exportPage() {
    const blob = new Blob([JSON.stringify(recRows ?? [], null, 2)],
      { type: 'application/json' });
    const a = document.createElement('a');
    a.href = URL.createObjectURL(blob);
    a.download = 'ledger-page.json';
    a.click();
    URL.revokeObjectURL(a.href);
  }
  const decLabel = (d: string) => ta(({
    sent: 'decSent', suppressed: 'decSuppressed', failed: 'decFailed',
    partial: 'decPartial', held: 'decHeld',
  } as Record<string, AdvKey>)[d] ?? 'dash');
  const decTag = (d: string) =>
    d === 'sent' ? 'ok' : d === 'failed' ? 'bad' : d === 'partial' || d === 'held' ? 'warn' : 'grey';

  // ---------- channels page ----------
  async function testProfile(p: any) {
    try {
      const out = await api.channelTest(p.provider, {}, p.index);
      if (out?.status === 'sent') toast(ta('testOk'));
      else toast(ta('testBad', { code: out?.status ?? 'failed' }), false);
      await reload();
    } catch (e) { toast(ta('testBad', { code: errCode(e) }), false); }
  }
  async function toggleProfile(p: any, next: boolean) {
    await save({ [`alerts.${p.provider}[${p.index}].enabled`]: next });
  }
  function fieldRows(p: any): [string, string][] {
    return Object.entries<any>(p.fields ?? {})
      .filter(([k]) => !['template', 'filters', 'fallback', 'title'].includes(k))
      .map(([k, v]) => [k,
        v && typeof v === 'object' && !Array.isArray(v)
          ? (v.set ? ta('secretSet') : ta('secretUnset'))
        : Array.isArray(v) ? (v.length ? v.join(ts('listJoin')) : ta('dash'))
        : typeof v === 'boolean' ? (v ? ta('switchOn') : ta('switchOff'))
        : v === '' || v === null || v === undefined ? ta('dash') : String(v)]);
  }

  // ---------- M3-E shared helpers ----------
  const ALL_PROVIDERS = [...COMMON, ...MORE];
  // Supported = can actually send in this build. Source order:
  // /channels contract metadata, capabilities catalogue, profile
  // flag. Unknown stays unsupported (never fake-green).
  let chanMeta = $state<any>(null);
  const supportedOf = (provider: string): boolean => {
    const fromMeta = (chanMeta?.channels ?? []).find((c: any) => c.provider === provider);
    if (fromMeta && typeof fromMeta.supported === 'boolean') return fromMeta.supported;
    const fromCaps = (caps?.channels ?? []).find((c: any) => c.provider === provider);
    if (fromCaps && typeof fromCaps.supported === 'boolean') return fromCaps.supported;
    const p = profiles.find((x) => x.provider === provider);
    if (p && typeof p.supported === 'boolean') return p.supported;
    // Metadata unavailable: unknown stays unsupported.
    return false;
  };
  const is404 = (e: unknown) => e instanceof ApiError && e.status === 404;
  function fmtBytes(n: number) {
    if (!n && n !== 0) return ta('dash');
    if (n < 1024) return `${n} B`;
    if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
    return `${(n / 1024 / 1024).toFixed(1)} MB`;
  }
  const pct = (v: any) => v === null || v === undefined ? ta('dash')
    : `${Math.round(Number(v) * 100)}%`;

  // ---------- update check + banner (M3 contract) ----------
  let update = $state<any>(null);
  let updateError = $state('');
  let updateBusy = $state(false);
  let updateDismissed = $state('');
  try { updateDismissed = localStorage.getItem('fnp_update_dismissed_v1') ?? ''; } catch { /* private mode */ }
  async function loadUpdate() {
    updateBusy = true;
    try {
      update = await api.updateCheck();
      updateError = update?.error ? String(update.error) : '';
    } catch (e) { update = null; updateError = errCode(e); }
    finally { updateBusy = false; }
  }
  let updateFor = '';
  $effect(() => {
    if (!updateFor) { updateFor = 'once'; void loadUpdate(); }
  });
  const showUpdateBanner = $derived(!!update?.update_available
    && updateDismissed !== String(update?.latest ?? ''));
  function dismissUpdate() {
    updateDismissed = String(update?.latest ?? '');
    try { localStorage.setItem('fnp_update_dismissed_v1', updateDismissed); } catch { /* ignore */ }
  }

  // ---------- retry queue (M3 contract) ----------
  let queue = $state<any>(null);
  let queueError = $state('');
  let queueBusyId = $state('');
  async function loadQueue() {
    try { queue = await api.retryQueue(); queueError = ''; }
    catch (e) { queue = null; queueError = errCode(e); }
  }
  let queueFor = '';
  $effect(() => {
    const want = ['overview', 'reroute', 'link'].includes(page);
    if (want && queueFor !== page) { queueFor = page; void loadQueue(); }
    if (!want) queueFor = '';
  });
  const queueEntries = $derived<any[]>(queue?.entries ?? []);
  let confirmBox = $state<{ text: string; run: () => Promise<void> } | null>(null);
  async function queueRetry(id: string) {
    queueBusyId = id;
    try {
      await api.retryQueueRetry(id);
      toast(ta('queueRetried'));
      await loadQueue(); await reload();
    } catch (e) { toast(ta('actionFailed', { code: errCode(e) }), false); }
    finally { queueBusyId = ''; }
  }
  function queueCancel(entry: any) {
    confirmBox = { text: ta('queueCancelConfirm'), run: async () => {
      queueBusyId = entry.id;
      try {
        await api.retryQueueCancel(entry.id);
        toast(ta('queueCancelled'));
        await loadQueue();
      } catch (e) { toast(ta('actionFailed', { code: errCode(e) }), false); }
      finally { queueBusyId = ''; }
    } };
  }

  // ---------- noise report + full export (records page) ----------
  let noiseDays = $state(14);
  let noise = $state<any>(null);
  let noiseError = $state('');
  async function loadNoise() {
    noiseError = '';
    try { noise = await api.feedbackNoise(noiseDays); }
    catch (e) { noise = null; noiseError = errCode(e); }
  }
  let noiseFor = '';
  $effect(() => {
    if (page === 'records' && noiseFor !== 'records') { noiseFor = 'records'; void loadNoise(); }
    if (page !== 'records') noiseFor = '';
  });
  let exportFormat = $state('jsonl');
  let exportBusy = $state(false);
  async function exportAll() {
    exportBusy = true;
    const qs = new URLSearchParams({ format: exportFormat });
    if (fDecision) qs.set('decision', fDecision);
    if (fKind.trim()) qs.set('kind', fKind.trim());
    if (fCamera.trim()) qs.set('camera', fCamera.trim());
    if (fQ.trim()) qs.set('q', fQ.trim());
    try {
      const name = await download(`/api/v1/history/export?${qs.toString()}`);
      toast(ta('exportOk', { name }));
    } catch (e) { toast(ta('exportFailed', { code: errCode(e) }), false); }
    finally { exportBusy = false; }
  }

  // ---------- scenes editor (silence page) ----------
  let sceneRows = $state<any[] | null>(null);
  let sceneError = $state('');
  async function loadScenes() {
    sceneError = '';
    try {
      const r = await api.scenes();
      sceneRows = (r.scenes ?? []).map((x: any) => ({
        slug: x.slug, name: x.scene?.name || x.slug, aid: x.scene?.aid,
        actions: x.scene?.actions ?? [], frigate_profile: x.scene?.frigate_profile ?? '',
        homekit_hidden: !!x.scene?.homekit_hidden, state: !!x.state,
      }));
    } catch (e) {
      // Fall back to the controls snapshot already on the page;
      // reflected state is recomputed from member switches.
      sceneError = errCode(e);
      sceneRows = scenes.map(([slug, r]) => ({
        slug, name: r.name || slug, aid: r.aid, actions: r.actions ?? [],
        frigate_profile: r.frigate_profile ?? '', homekit_hidden: !!r.homekit_hidden,
        state: (r.actions ?? []).length > 0 && (r.actions ?? []).every((a: any) =>
          switchRows.find((s) => s.slug === a.slug)?.enabled === (a.enabled !== false)),
      }));
    }
  }
  let sceneFor = '';
  $effect(() => {
    if (page === 'silence' && sceneFor !== 'silence') { sceneFor = 'silence'; void loadScenes(); }
    if (page !== 'silence') sceneFor = '';
  });
  let sceneEdit = $state<any>(null);
  function openSceneEdit(row: any | null) {
    const members: Record<string, string> = {};
    for (const a of row?.actions ?? []) members[a.slug] = a.enabled === false ? 'off' : 'on';
    sceneEdit = {
      isNew: !row, slug: row?.slug ?? '', name: row?.name ?? '',
      frigate_profile: row?.frigate_profile ?? '',
      homekit_hidden: !!row?.homekit_hidden, members,
    };
  }
  async function saveScene() {
    const s = sceneEdit;
    if (!s) return;
    if (s.isNew && !/^[a-z0-9_]{1,64}$/.test(s.slug.trim())) {
      toast(ta('sceneSlugBad'), false); return;
    }
    const actions = Object.entries(s.members)
      .filter(([, v]) => v !== 'none')
      .map(([slug, v]) => ({ slug, enabled: v === 'on' }));
    try {
      await api.saveScene(s.isNew ? null : s.slug, {
        slug: s.slug.trim(), name: s.name.trim() || s.slug.trim(),
        actions, frigate_profile: s.frigate_profile.trim() || null,
        homekit_hidden: s.homekit_hidden,
      });
      sceneEdit = null;
      toast(ta('sceneSaved'));
      await loadScenes(); await reload();
    } catch (e) { toast(ta('actionFailed', { code: errCode(e) }), false); }
  }
  function deleteScene(row: any) {
    confirmBox = { text: ta('sceneDeleteConfirm', { name: row.name }), run: async () => {
      try {
        await api.deleteScene(row.slug);
        toast(ta('sceneDeleted'));
        await loadScenes(); await reload();
      } catch (e) { toast(ta('actionFailed', { code: errCode(e) }), false); }
    } };
  }
  async function activateScene(row: any) {
    try {
      await api.activateScene(row.slug, true);
      toast(ta('sceneActivated'));
      await loadScenes(); await reload();
    } catch (e) { toast(ta('actionFailed', { code: errCode(e) }), false); }
  }

  // ---------- per-switch schedule editor ----------
  let schedEdit = $state<any>(null);
  async function openSchedule(row: any) {
    schedEdit = { slug: row.slug, name: row.name, entries: null, error: '' };
    try {
      const r = await api.switchSchedule(row.slug);
      schedEdit = { ...schedEdit, entries: (r.schedule ?? []).map((e: any) => ({
        days: [...(e.days ?? [])], time: e.time ?? '08:00',
        enabled: e.enabled !== false, active: e.active !== false,
      })) };
    } catch (e) {
      schedEdit = { ...schedEdit, entries: [], error: errCode(e) };
    }
  }
  async function saveSchedule() {
    const s = schedEdit;
    if (!s) return;
    for (const e of s.entries ?? []) {
      if (!/^([01]\d|2[0-3]):[0-5]\d$/.test(e.time)) {
        toast(ta('schedTimeBad'), false); return;
      }
    }
    try {
      await api.saveSwitchSchedule(s.slug, s.entries);
      schedEdit = null;
      toast(ta('schedSaved'));
      await reload();
    } catch (e) { toast(ta('actionFailed', { code: errCode(e) }), false); }
  }
  const scheduleCountOf = (slug: string) => {
    const row = controls?.switches?.switches?.[slug];
    return Array.isArray(row?.schedule) ? row.schedule.length : 0;
  };

  // ---------- channel full-field editor ----------
  let chanEditKey = $state('');
  let chanForm = $state<any>(null);
  let chanFormSnap = '';
  async function loadChanMeta() {
    try { chanMeta = await api.channelsMeta(); }
    catch { chanMeta = null; /* caps/config fallback in supportedOf */ }
  }
  let chanMetaFor = '';
  $effect(() => {
    const want = ['channels', 'overview', 'link'].includes(page);
    if (want && chanMetaFor !== 'done') { chanMetaFor = 'done'; void loadChanMeta(); }
  });
  function openChanEdit(p: any) {
    const f: Record<string, any> = {};
    for (const fd of CHANNEL_ADV_FIELDS[p.provider] ?? []) {
      const v = p.fields?.[fd.key];
      if (v && typeof v === 'object') f[fd.key] = '';
      else if (Array.isArray(v)) f[fd.key] = v.join('\n');
      else if (v !== undefined && v !== null && v !== '') f[fd.key] = v;
      else f[fd.key] = fd.defaultValue ?? (fd.type === 'checkbox' ? false : '');
    }
    const filt = p.fields?.filters ?? {};
    chanForm = {
      provider: p.provider, index: p.index, fields: f,
      title: typeof p.fields?.title === 'string' ? p.fields.title : (p.title ?? ''),
      send_after_genai: !!p.send_after_genai,
      ignoressl: !!p.fields?.ignoressl,
      proxy: '',
      filtCameras: listText(filt.cameras), filtLabels: listText(filt.labels),
      filtZones: listText(filt.zones), filtSublabels: listText(filt.sublabels),
      filtMinScore: filt.min_score ?? 0,
      filtQuiet: typeof filt.quiet === 'string' ? filt.quiet
        : filt.quiet?.start ? `${filt.quiet.start}-${filt.quiet.end ?? ''}` : '',
      fbProvider: p.fallback?.provider ?? '', fbIndex: p.fallback?.index ?? 0,
    };
    chanEditKey = profileKey(p);
    chanFormSnap = JSON.stringify(chanForm);
  }
  const chanDirty = $derived(page === 'channels' && !!chanForm
    && JSON.stringify(chanForm) !== chanFormSnap);
  function chanChanges(): Record<string, unknown> {
    const p = profiles.find((x) => profileKey(x) === chanEditKey);
    if (!p || !chanForm) return {};
    const base = `alerts.${p.provider}[${p.index}]`;
    const ch: Record<string, unknown> = {};
    for (const fd of CHANNEL_ADV_FIELDS[p.provider] ?? []) {
      const v = chanForm.fields[fd.key];
      const old = p.fields?.[fd.key];
      const masked = !!(old && typeof old === 'object');
      if (fd.type === 'password' || fd.masked || masked) {
        if (v !== '' && v !== undefined && v !== null) {
          ch[`${base}.${fd.key}`] = fd.key === 'recipients' || fd.key === 'urls'
            ? parseList(String(v)) : v;
        }
        continue;
      }
      if (fd.type === 'number') {
        if (v !== '' && v !== null && Number(v) !== Number(old ?? NaN)) {
          ch[`${base}.${fd.key}`] = Number(v);
        }
        continue;
      }
      if (fd.type === 'checkbox') {
        if (!!v !== !!old) ch[`${base}.${fd.key}`] = !!v;
        continue;
      }
      const oldVal = Array.isArray(old) ? old.join('\n') : (old ?? '');
      if (String(v ?? '') !== String(oldVal)) ch[`${base}.${fd.key}`] = v;
    }
    if (chanForm.title !== (typeof p.fields?.title === 'string' ? p.fields.title : (p.title ?? ''))) {
      ch[`${base}.title`] = chanForm.title;
    }
    if (chanForm.send_after_genai !== !!p.send_after_genai) {
      ch[`${base}.send_after_genai`] = chanForm.send_after_genai;
    }
    if (CHANNEL_IGNORESSL.includes(p.provider)
      && chanForm.ignoressl !== !!p.fields?.ignoressl) {
      ch[`${base}.ignoressl`] = chanForm.ignoressl;
    }
    if (chanForm.proxy) ch[`${base}.proxy`] = chanForm.proxy;
    const filt = p.fields?.filters ?? {};
    const putFilt = (key: string, text: string, old: any) => {
      const next = parseList(text);
      if (JSON.stringify(next) !== JSON.stringify(asList(old))) {
        ch[`${base}.filters.${key}`] = next;
      }
    };
    putFilt('cameras', chanForm.filtCameras, filt.cameras);
    putFilt('labels', chanForm.filtLabels, filt.labels);
    putFilt('zones', chanForm.filtZones, filt.zones);
    putFilt('sublabels', chanForm.filtSublabels, filt.sublabels);
    if (Number(chanForm.filtMinScore) !== Number(filt.min_score ?? 0)) {
      ch[`${base}.filters.min_score`] = Number(chanForm.filtMinScore);
    }
    const oldQuiet = typeof filt.quiet === 'string' ? filt.quiet
      : filt.quiet?.start ? `${filt.quiet.start}-${filt.quiet.end ?? ''}` : '';
    if (chanForm.filtQuiet !== oldQuiet) ch[`${base}.filters.quiet`] = chanForm.filtQuiet;
    const oldFb = p.fallback?.provider ?? '';
    if (chanForm.fbProvider !== oldFb
      || (chanForm.fbProvider && Number(chanForm.fbIndex) !== Number(p.fallback?.index ?? 0))) {
      if (chanForm.fbProvider) {
        ch[`${base}.fallback.provider`] = chanForm.fbProvider;
        ch[`${base}.fallback.index`] = Number(chanForm.fbIndex);
      } else {
        ch[`${base}.fallback`] = null;
      }
    }
    for (const k of Object.keys(ch)) if (envFor(k)) delete ch[k];
    return ch;
  }
  async function saveChanForm() {
    await save(chanChanges());
    chanFormSnap = JSON.stringify(chanForm);
  }
  async function addProfile(provider: string) {
    try {
      await api.createChannelProfile(provider);
      toast(ta('saved'));
      await reload(); await loadChanMeta();
    } catch (e) {
      toast(is404(e) ? ta('notReadyNote', { code: errCode(e) })
        : ta('actionFailed', { code: errCode(e) }), false);
    }
  }
  const missingProviders = $derived(ALL_PROVIDERS.filter(
    (pr) => !profiles.some((p) => p.provider === pr)));

  // ---------- backup / restore / encrypted export ----------
  let backups = $state<any>(null);
  let backupError = $state('');
  let backupBusy = $state(false);
  async function loadBackups() {
    try { backups = await api.backupList(); backupError = ''; }
    catch (e) { backups = null; backupError = errCode(e); }
  }
  let backupFor = '';
  $effect(() => {
    if (page === 'system' && backupFor !== 'system') { backupFor = 'system'; void loadBackups(); }
    if (page !== 'system') backupFor = '';
  });
  async function backupCreate() {
    backupBusy = true;
    try {
      await api.backupCreate();
      toast(ta('backupCreated'));
      await loadBackups();
    } catch (e) { toast(ta('actionFailed', { code: errCode(e) }), false); }
    finally { backupBusy = false; }
  }
  async function backupDownload(name: string) {
    try {
      const got = await download(`/api/v1/backup/${encodeURIComponent(name)}`);
      toast(ta('exportOk', { name: got }));
    } catch (e) { toast(ta('actionFailed', { code: errCode(e) }), false); }
  }
  function backupRestore(name: string) {
    confirmBox = { text: ta('backupRestoreConfirm', { name }), run: async () => {
      backupBusy = true;
      try {
        await api.backupRestore(name);
        toast(ta('backupRestored'));
        await reload(); await loadBackups();
      } catch (e) { toast(ta('actionFailed', { code: errCode(e) }), false); }
      finally { backupBusy = false; }
    } };
  }
  function backupDelete(name: string) {
    confirmBox = { text: ta('backupDeleteConfirm', { name }), run: async () => {
      try {
        await api.backupDelete(name);
        toast(ta('backupDeleted'));
        await loadBackups();
      } catch (e) { toast(ta('actionFailed', { code: errCode(e) }), false); }
    } };
  }
  async function backupUpload(ev: Event) {
    const input = ev.currentTarget as HTMLInputElement;
    const file = input.files?.[0];
    input.value = '';
    if (!file) return;
    confirmBox = { text: ta('backupRestoreConfirm', { name: file.name }), run: async () => {
      backupBusy = true;
      try {
        const form = new FormData();
        form.append('file', file);
        const res = await fetch('/api/v1/backup/restore',
          { method: 'POST', credentials: 'same-origin', body: form });
        if (!res.ok) throw new ApiError(res.status, 'http_error', res.statusText);
        toast(ta('backupRestored'));
        await reload(); await loadBackups();
      } catch (e) { toast(ta('actionFailed', { code: errCode(e) }), false); }
      finally { backupBusy = false; }
    } };
  }
  let encOpen = $state(false);
  let encPass = $state('');
  let encPass2 = $state('');
  let encAuth = $state(false);
  async function encExport() {
    if (encPass.length < 8) { toast(ta('encTooShort'), false); return; }
    if (encPass !== encPass2) { toast(ta('encMismatch'), false); return; }
    backupBusy = true;
    try {
      const name = await download('/api/v1/backup/export-encrypted', {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ password: encPass, include_auth: encAuth }),
      });
      encOpen = false; encPass = ''; encPass2 = '';
      toast(ta('encDone', { name }));
    } catch (e) { toast(ta('actionFailed', { code: errCode(e) }), false); }
    finally { backupBusy = false; }
  }


  // ---------- HomeKit (M4): bridge detail + pairing ops ----------
  let hk = $state<any>(null);
  let hkMqtt = $state<any>(null);
  let hkError = $state('');
  let hkBusy = $state(false);
  async function loadHomekit() {
    try { hk = await api.homekit(); hkError = ''; }
    catch (e) { hk = null; hkError = errCode(e); }
    try { hkMqtt = await api.controlsMqtt(); } catch { hkMqtt = null; }
  }
  let hkFor = '';
  $effect(() => {
    if (page === 'homekit' && hkFor !== 'homekit') { hkFor = 'homekit'; void loadHomekit(); }
    if (page !== 'homekit') hkFor = '';
  });
  const hkPublic = $derived<any>(status?.homekit ?? caps?.homekit ?? null);
  const hkState = $derived<string>(hk?.status ?? hkPublic?.status ?? 'unavailable');
  const hkQr = $derived(hk?.setup_uri ? qrSvgPath(String(hk.setup_uri)) : null);
  function hkStateLabel(state: string) {
    return state === 'paired' ? ta('hkPaired')
      : state === 'unpaired' ? ta('hkUnpaired')
      : state === 'disabled' ? ta('hkDisabled')
      : state === 'error' ? ta('hkErrorState')
      : state === 'starting' ? ta('hkStarting') : ta('hkUnavailable');
  }
  function hkStateTag(state: string) {
    return state === 'paired' ? 'ok'
      : state === 'unpaired' || state === 'starting' ? 'warn'
      : state === 'error' ? 'bad' : 'grey';
  }
  function hkKindLabel(kind: string) {
    return kind === 'bridge' ? ta('hkKindBridge')
      : kind === 'scene' ? ta('hkKindScene')
      : kind === 'motion_sensor' ? ta('hkKindSensor') : ta('hkKindSwitch');
  }
  function hkHeldLabel(reason: string) {
    return reason === 'hidden' ? ta('hkHeldHidden')
      : reason === 'sensor_disabled' ? ta('hkHeldSensorDisabled')
      : reason === 'duplicate_aid' ? ta('hkHeldDuplicateAid')
      : ta('hkHeldInvalidAid');
  }
  async function hkToggleEnabled(v: boolean) {
    await save({ 'alerts.controls.homekit_enabled': v });
    // Bridge start/stop is async on the server; re-read shortly.
    setTimeout(() => { void loadHomekit(); }, 900);
    void loadHomekit();
  }
  function hkForget() {
    confirmBox = { text: ta('hkForgetConfirm'), run: async () => {
      hkBusy = true;
      try {
        hk = await api.homekitForget();
        toast(ta('hkForgetDone'));
        await reload();
      } catch (e) { toast(ta('hkActionFailed', { code: errCode(e) }), false); }
      finally { hkBusy = false; }
    } };
  }
  function hkReset() {
    confirmBox = { text: ta('hkResetConfirm'), run: async () => {
      hkBusy = true;
      try {
        hk = await api.homekitReset();
        toast(ta('hkResetDone'));
        await reload();
      } catch (e) { toast(ta('hkActionFailed', { code: errCode(e) }), false); }
      finally { hkBusy = false; }
    } };
  }
  async function hkCopyUri() {
    try {
      await navigator.clipboard.writeText(String(hk?.setup_uri ?? ''));
      toast(ta('hkCopied'));
    } catch { toast(ta('hkCopyFailed'), false); }
  }
  // Topology HomeKit node reads the same public status the
  // capabilities/status endpoints publish (never setup material).
  const hkTopo = $derived.by(() => {
    const pub = hkPublic;
    if (!pub) return { state: 'unknown', text: ta('topoUnknown'), detail: ta('topoHomekitDetail', { status: ta('segUnknown') }) };
    const c = pub.config_number ?? '—';
    if (pub.status === 'paired') return { state: 'ok', text: ta('hkPaired'),
      detail: ta('topoHkPaired', { n: pub.pairings ?? 0, c }) };
    if (pub.status === 'unpaired' || pub.status === 'starting') return { state: 'warn',
      text: hkStateLabel(pub.status), detail: ta('topoHkUnpaired', { c }) };
    if (pub.status === 'error') return { state: 'bad', text: ta('hkErrorState'),
      detail: ta('topoHkError') };
    if (pub.status === 'disabled') return { state: 'unknown', text: ta('hkDisabled'),
      detail: ta('topoHkDisabled') };
    return { state: 'unknown', text: ta('topoUnknown'),
      detail: ta('topoHomekitDetail', { status: hkStateLabel(pub.status ?? '') }) };
  });

  // ---------- topology (link page, SPEC §2.2 graphical chain) ----------
  type SegState = 'ok' | 'warn' | 'bad' | 'unknown';
  const topo = $derived.by(() => {
    const camList: any[] = cams?.cameras ?? [];
    const excluded = camList.filter((c) => c.excluded).length;
    const camOff = camList.filter((c) => c.switch_enabled === false).length;
    const mqttState = status?.connection?.mqtt?.state;
    const subs = status?.connection?.mqtt?.subscriptions_confirmed;
    const globalOff = switchRows.some((r) => r.slug === 'global' && !r.enabled);
    const instantOff = switchRows.filter((r) => r.kind === 'instant' && !r.enabled)
      .map((r) => r.slug);
    const enabledChans = (status?.channels ?? []).filter((c: any) => c.enabled);
    const failingChans = enabledChans.filter((c: any) => c.last_status === 'failed');
    // No send record yet (last_status empty/unknown) is unknown,
    // never green: enabled-but-never-sent proves nothing.
    const sentChans = enabledChans.filter((c: any) => c.last_status === 'sent');
    const noRecordChans = enabledChans.filter(
      (c: any) => c.last_status !== 'sent' && c.last_status !== 'failed');
    const ledgerBad = status?.ledger?.healthy === false || !!status?.ledger?.last_error;
    const nodes: { id: string; title: string; state: SegState; stateText: string;
      detail: string; page: string; reason: string }[] = [
      { id: 'cameras', title: ta('topoCameras'),
        state: !camList.length ? 'unknown' : (excluded || camOff) ? 'warn' : 'ok',
        stateText: '', page: 'connection', reason: ta('topoReasonUnknown'),
        detail: camList.length
          ? ta('topoCamDetail', { n: camList.length, ex: excluded, off: camOff })
          : ta('topoCamNone') },
      { id: 'frigate', title: ta('chainFrigate'),
        state: !serverSet ? 'bad' : healthy ? 'ok' : 'bad',
        stateText: '', page: 'connection',
        reason: !serverSet ? ta('topoReasonNoServer') : ta('topoReasonFrigateDown'),
        detail: serverSet ? ta('topoFrigateDetail', { server: typed.frigate?.server ?? '' })
          : ta('connUnset') },
      { id: 'mqtt', title: ta('topoMqtt'),
        state: !mqttSet ? 'bad' : mqttState === 'connected' ? (subs ? 'ok' : 'warn') : 'bad',
        stateText: '', page: 'connection',
        reason: mqttState === 'connected' ? ta('topoReasonSubs') : ta('topoReasonMqttDown'),
        detail: !mqttSet ? ta('connUnset')
          : `${mqttState === 'connected' ? ta('connOk') : ta('connBad')}`
            + (status?.connection?.mqtt?.disconnected_for_secs
              ? ` · ${ta('discFor', { time: durationText(status.connection.mqtt.disconnected_for_secs) })}` : '')
            + ` · ${ta('topoMqttDetail', { subs: subs ? ta('subsOk') : ta('subsBad') })}` },
      { id: 'judge', title: ta('topoJudge'),
        state: globalOff || instantOff.length ? 'bad'
          : ledgerBad ? 'bad' : (inQuietNow || status?.mute?.global?.active) ? 'warn'
          : agg === null && !aggError ? 'unknown' : 'ok',
        stateText: '', page: 'silence', reason: ta('topoReasonJudgeOff'),
        detail: globalOff ? ta('topoGlobalOff')
          : instantOff.length ? ta('topoInstantOff', { names: instantOff.join(ts('listJoin')) })
          : ledgerBad ? ta('topoLedgerBad', { err: status?.ledger?.last_error ?? '' })
          : inQuietNow ? ta('topoQuietNow', { range: inQuietNow })
          : status?.mute?.global?.active ? ta('topoMuteNow')
          : agg ? ta('topoJudgeDetail', { n: today.suppressed, sent: today.sent })
          : ta('topoJudgeUnknown') },
      { id: 'channels', title: ta('topoChannels'),
        state: !enabledChans.length ? 'bad'
          : failingChans.length ? 'bad'
          : !sentChans.length ? 'unknown'
          : noRecordChans.length ? 'warn' : 'ok',
        stateText: '', page: 'channels',
        reason: !enabledChans.length ? ta('topoReasonNoChannel')
          : failingChans.length ? ta('topoReasonChanFail')
          : ta('topoReasonChanNoRecord'),
        detail: enabledChans.length
          ? ta('topoChanDetail', { n: enabledChans.length, bad: failingChans.length,
              none: noRecordChans.length })
          : ta('topoChanNone') },
    ];
    for (const n of nodes) {
      n.stateText = n.state === 'ok' ? ta('topoOk') : n.state === 'warn' ? ta('topoWarn')
        : n.state === 'bad' ? ta('topoBad') : ta('topoUnknown');
    }
    // Breakpoint = first bad segment; its incoming edge is the
    // broken one. Unknown never counts as a break or as healthy.
    const breakIdx = nodes.findIndex((n) => n.state === 'bad');
    return { nodes, breakIdx, enabledChans, failingChans };
  });
  // Link page also needs today's aggregate for the judge node.
  let linkAggFor = '';
  $effect(() => {
    if (page === 'link' && linkAggFor !== 'link') { linkAggFor = 'link'; void loadAgg(); }
    if (page !== 'link') linkAggFor = '';
  });

  // ---------- migration (system page) ----------
  let migration = $state<any>(null);
  let migError = $state('');
  let migFor = '';
  $effect(() => {
    if (page === 'system' && migFor !== 'system') {
      migFor = 'system';
      api.migration().then((m) => { migration = m; })
        .catch((e) => { migError = errCode(e); });
    }
    if (page !== 'system') migFor = '';
  });
</script>

{#snippet sw(checked: boolean, label: string, onchange: (v: boolean) => void, disabled = false)}
  <button type="button" class="switch" role="switch" aria-checked={checked} aria-label={label}
    {disabled} onclick={() => onchange(!checked)}></button>
{/snippet}
{#snippet envNote(path: string)}
  {#if envFor(path)}<p class="adv-env">{ta('envNote', { var: envFor(path) ?? '' })}</p>{/if}
{/snippet}
{#snippet mtag(k: AdvKey)}<span class="tag violet">{ta(k)}</span>{/snippet}
{#snippet saveBar(onclick: () => void)}
  <div class="adv-savebar">
    <button class="btn primary" disabled={saving} onclick={onclick}>{ta('save')}</button>
  </div>
{/snippet}
{#snippet listField(label: string, value: string, set: (v: string) => void, path: string)}
  <label>{label}<textarea rows="4" value={value} disabled={!!envFor(path)}
    oninput={(e) => set((e.currentTarget as HTMLTextAreaElement).value)}></textarea></label>
  {@render envNote(path)}
{/snippet}

<div class="head-row">
  <div>
    <h1>{ta(meta.key)}</h1>
    <p class="sub">{ta(meta.sub)}</p>
  </div>
</div>
{#if group.pages.length > 1}
  <nav class="adv-subnav" aria-label={ta(group.key)}>
    {#each group.pages as p}
      <button class={['chip', page === p.id && 'on']} onclick={() => go(advPath(p.id))}>
        <Icon name={p.icon} size={15} />{ta(p.key)}</button>
    {/each}
  </nav>
{/if}
<div class="banner"><Icon name="layers" size={19} /><span class="grow">{ta('modeNote')}</span>
  <button class="btn small" onclick={switchSimple}>{ts('simpleMode')}</button></div>
{#if showUpdateBanner}
  <div class="note info" role="status"><Icon name="refresh" size={18} />
    <span class="grow">{ta('updateBanner',
      { latest: update.latest, current: update.current ?? caps?.version ?? '' })}</span>
    {#if update.release_url}
      <a class="btn small" href={update.release_url} target="_blank" rel="noreferrer">
        {ta('updateViewRelease')}</a>
    {/if}
    <button class="btn small" onclick={dismissUpdate}>{ta('dismissBtn')}</button></div>
{/if}
{#if conflict}
  <div class="note bad"><Icon name="alert" size={18} /><span class="grow">{ta('conflictNote')}</span>
    <button class="btn small" onclick={reloadAll}>{ta('reload')}</button></div>
{/if}

{#if page === 'overview'}
  <div class="adv-kpis">
    <div class="card adv-kpi">
      <div class="card-head"><span class={['dot', healthy && 'ok', serverSet && !healthy && 'bad', !serverSet && 'warn']}></span>
        <div class="grow"><h2>{ta('connTitle')}</h2></div></div>
      <div class="kv"><span class="k">{ta('connFrigate')}</span>
        <span>{!serverSet ? ta('connUnset') : healthy ? ta('connOk') : ta('connBad')}</span></div>
      <div class="kv"><span class="k">{ta('connMqtt')}</span>
        <span>{!mqttSet ? ta('connUnset')
          : status?.connection?.mqtt?.state === 'connected' ? ta('connOk') : ta('connBad')}
          {#if status?.connection?.mqtt?.disconnected_for_secs}
            · {ta('discFor', { time: durationText(status.connection.mqtt.disconnected_for_secs) })}{/if}</span></div>
      <div class="kv"><span class="k">{ta('subsLabel')}</span>
        <span>{status?.connection?.mqtt?.subscriptions_confirmed ? ta('subsOk') : ta('subsBad')}</span></div>
      <div class="kv"><span class="k">{ta('camsTitle')}</span>
        <span>{ta('camsCount', { n: cams?.cameras?.length ?? 0 })}
          {#if typed.cameras_exclude?.length}· {ta('camsExcluded', { n: typed.cameras_exclude.length })}{/if}</span></div>
    </div>
    <div class="card adv-kpi">
      <h2>{ta('todayTitle')}</h2>
      {#if aggError}
        <div class="note bad"><span class="grow">{ta('countTruncated')}（{aggError}）</span>
          <button class="btn small" onclick={loadAgg}>{ta('retry')}</button></div>
      {:else if agg === null}
        <p class="sub">{ta('loading')}</p>
      {:else}
        <div class="adv-counts">
          <div><b>{today.events}</b><span>{ta('todayEvents')}</span></div>
          <div><b>{today.entries}</b><span>{ta('todayEntries')}</span></div>
          <div><b>{today.sent}</b><span>{ta('todaySent')}</span></div>
          <div><b>{today.suppressed}</b><span>{ta('todaySuppressed')}</span></div>
          <div><b>{today.failed}</b><span>{ta('todayFailed')}</span></div>
          <div><b>{today.partial}</b><span>{ta('todayPartial')}</span></div>
        </div>
      {/if}
      <p class="adv-note">{ta('countNote')}</p>
    </div>
    <div class="card adv-kpi">
      <h2>{ta('silenceNow')}</h2>
      {#if inQuietNow}<div class="kv"><span>{ta('silenceQuiet', { range: inQuietNow })}</span></div>{/if}
      {#if alerts.mute?.enabled}<div class="kv"><span>{ta('silenceMute')}</span></div>{/if}
      {#if alerts.mute?.cameras?.length}
        <div class="kv"><span>{ta('silenceMuteCams', { names: asList(alerts.mute.cameras).join(ts('listJoin')) })}</span></div>
      {/if}
      {#if status?.mute?.global?.active}
        <div class="kv"><span>{ta('silenceMuteTimed', { time: fmtTime(status.mute.global.until) })}</span></div>
      {/if}
      {#if offSwitches.length}
        <div class="kv"><span>{ta('silenceSwitchOff', { names: offSwitches.join(ts('listJoin')) })}</span></div>
      {/if}
      {#if !inQuietNow && !alerts.mute?.enabled && !alerts.mute?.cameras?.length
        && !status?.mute?.global?.active && !offSwitches.length}
        <p class="sub" style="margin:8px 0 0">{ta('silenceNone')}</p>
      {/if}
      <h2 style="margin-top:18px">{ta('pendingTitle')}</h2>
      {#if queue}
        <div class="kv"><span>{ta('queueTotal', { n: queue.total ?? queueEntries.length })}</span>
          <button class="btn small" onclick={() => go(advPath('reroute'))}>{ta('queueTitle')}</button></div>
        {#if queue.enabled === false}<p class="adv-note">{ta('queueDisabled')}</p>{/if}
      {:else}
        <p class="adv-note">{ta('pendingUnknown')}{#if queueError}（{queueError}）{/if}</p>
      {/if}
      <div class="kv"><span class="k">{ta('queueTitle')}</span>
        <span>{general.delivery_retry?.enabled || typed.general?.delivery_retry_enabled
          ? ta('pendingRetryOn') : ta('pendingRetryOff')}</span></div>
    </div>
  </div>

  <div class="grid2">
    <div class="card">
      <h2>{ta('chanHealth')}</h2>
      {#if !(status?.channels ?? []).some((c: any) => c.enabled)}
        <p class="sub" style="margin:10px 0 0">{ta('chanNone')}</p>
      {:else}
        {#each (status?.channels ?? []).filter((c: any) => c.enabled) as c}
          <div class="kv">
            <span>{chanName(c.provider)}{c.index ? ` #${c.index + 1}` : ''}
              {#if !supportedOf(c.provider)}<small class="adv-dim"> · {ta('unsupportedM1')}</small>{/if}</span>
            <span class={['tag', c.last_status === 'sent' ? 'ok' : c.last_status === 'failed' ? 'bad' : 'grey']}>
              {c.last_status === 'sent' ? ta('lastOk') : c.last_status === 'failed' ? ta('lastFail') : ta('lastNone')}
              {#if c.last_at}· {fmtTime(c.last_at)}{/if}</span>
          </div>
        {/each}
      {/if}
      <h2 style="margin-top:20px">{ta('success7d')}</h2>
      {#if sample === null}<p class="sub">{ta('loading')}</p>
      {:else if !success7d.length}<p class="sub" style="margin:8px 0 0">{ta('dash')} · {ta('noData')}</p>
      {:else}
        {#each success7d as s}
          <div class="kv"><span>{chanName(s.key.split('#')[0])}{s.key.endsWith('#0') ? '' : ' ' + s.key.split('#')[1]}</span>
            <span><b>{s.rate}%</b> <small class="adv-dim">({s.sent}/{s.sent + s.failed})</small></span></div>
        {/each}
      {/if}
      <p class="adv-note">{ta('successNote')}</p>
    </div>
    <div class="card">
      <h2>{ta('trendTitle')}</h2>
      {#if aggError}<p class="sub">{ta('loadFailed')}（{aggError}）</p>
      {:else if aggTrend === null}<p class="sub">{ta('loading')}</p>
      {:else}
        <div class="adv-trend" role="img" aria-label={ta('trendTitle')}>
          {#each trend as d}
            <div class="adv-bar-wrap">
              <span class="adv-bar-n">{d.n}</span>
              <div class="adv-bar" style={`height:${Math.max(3, (d.n / trendMax) * 72)}px`}></div>
              <span class="adv-bar-x">{d.label}</span>
            </div>
          {/each}
        </div>
      {/if}
      <p class="adv-note">{ta('trendNote')}</p>
      <div class="card-head" style="margin-top:16px">
        <div class="grow"><h2>{ta('recentLedger')}</h2></div>
        <button class="btn small" onclick={() => go(advPath('records'))}>{ta('viewLedger')}</button>
      </div>
      {#if sampleError}<p class="sub">{ta('loadFailed')}（{sampleError}）</p>
      {:else if sample === null}<p class="sub">{ta('loading')}</p>
      {:else if !sample.length}<p class="sub" style="margin:8px 0 0">{ta('recentEmpty')}</p>
      {:else}
        {#each sample.slice(0, 6) as r}
          <div class="kv">
            <span>{fmtTime(r.ts)} · {r.camera || r.kind || ''}{r.label ? ` · ${r.label}` : ''}
              {#if r.reason_code}<small class="adv-dim"> · {r.reason_code}</small>{/if}</span>
            <span class={['tag', decTag(r.decision)]}>{decLabel(r.decision)}</span>
          </div>
        {/each}
      {/if}
    </div>
  </div>

{:else if page === 'rules'}
  <div class="grid2">
    <div class="card">
      <h2>{ta('zonesTitle')}</h2>
      {@render listField(ta('zonesAllow'), draft.zonesAllow, (v) => (draft.zonesAllow = v), 'alerts.zones.allow')}
      {@render listField(ta('zonesBlock'), draft.zonesBlock, (v) => (draft.zonesBlock = v), 'alerts.zones.block')}
      <label>{ta('unzoned')}
        <select bind:value={draft.unzoned} disabled={!!envFor('alerts.zones.unzoned')}>
          <option value="allow">{ta('allowOpt')}</option>
          <option value="drop">{ta('dropOpt')}</option>
        </select></label>
      {@render envNote('alerts.zones.unzoned')}
      <p class="adv-note">{ta('listHint')}</p>
      <h2 style="margin-top:20px">{ta('labelsTitle')}</h2>
      {@render listField(ta('labelsAllow'), draft.labelsAllow, (v) => (draft.labelsAllow = v), 'alerts.labels.allow')}
      {@render listField(ta('labelsBlock'), draft.labelsBlock, (v) => (draft.labelsBlock = v), 'alerts.labels.block')}
      <label>{ta('minScore')}
        <input type="number" min="0" max="1" step="0.05" bind:value={draft.minScore}
          disabled={!!envFor('alerts.labels.min_score')} /></label>
      {@render envNote('alerts.labels.min_score')}
    </div>
    <div class="card">
      <h2>{ta('sublabelsTitle')}</h2>
      {@render listField(ta('subAllow'), draft.subAllow, (v) => (draft.subAllow = v), 'alerts.sublabels.allow')}
      {@render listField(ta('subBlock'), draft.subBlock, (v) => (draft.subBlock = v), 'alerts.sublabels.block')}
      <h2 style="margin-top:20px">{ta('plateTitle')}</h2>
      <div class="kv"><span>{ta('plateEnabled')}</span>
        {@render sw(draft.plateEnabled, ta('plateEnabled'),
          (v) => (draft.plateEnabled = v), !!envFor('alerts.license_plate.enabled'))}</div>
      {@render listField(ta('plateAllow'), draft.plateAllow, (v) => (draft.plateAllow = v), 'alerts.license_plate.allow')}
      {@render listField(ta('plateBlock'), draft.plateBlock, (v) => (draft.plateBlock = v), 'alerts.license_plate.block')}
      <div class="kv"><span>{ta('nosnapTitle')}</span>
        <select style="width:auto" bind:value={draft.nosnap} disabled={!!envFor('alerts.general.nosnap')}>
          <option value="allow">{ta('allowOpt')}</option>
          <option value="drop">{ta('dropOpt')}</option>
        </select></div>
      <div class="kv"><span>{ta('audioTitle')}</span>
        <select style="width:auto" bind:value={draft.audioOnly} disabled={!!envFor('alerts.general.audio_only')}>
          <option value="allow">{ta('allowOpt')}</option>
          <option value="drop">{ta('dropOpt')}</option>
        </select></div>
    </div>
  </div>
  <div class="grid2">
    <div class="card">
      <h2>{ta('genaiTitle')}</h2>
      <div class="kv"><span>{ta('genaiEnabled')}</span>
        {@render sw(draft.genaiEnabled, ta('genaiEnabled'),
          (v) => (draft.genaiEnabled = v), !!envFor('alerts.general.genai.enabled'))}</div>
      <div class="kv"><span>{ta('genaiUpdate')}</span>
        {@render sw(draft.genaiUpdate, ta('genaiUpdate'),
          (v) => (draft.genaiUpdate = v), !!envFor('alerts.general.genai.update_notif'))}</div>
      <h2 style="margin-top:20px">{ta('signalsTitle')}</h2>
      {#if !(alerts.signals?.classification?.length || alerts.signals?.audio?.length)}
        <p class="sub" style="margin:8px 0 0">{ta('signalsNone')}</p>
      {:else}
        <div class="kv"><span>{ta('signalsClass', { n: alerts.signals?.classification?.length ?? 0 })}</span></div>
        <div class="kv"><span>{ta('signalsAudio', { n: alerts.signals?.audio?.length ?? 0 })}</span></div>
      {/if}
      <h2 style="margin-top:20px">{ta('profilesTitle')}</h2>
      <p class="sub" style="margin:8px 0 0">{alerts.profiles?.enabled ? ta('profilesOn') : ta('profilesOff')}</p>
    </div>
    <div class="card">
      <h2>{ta('threatTitle')}</h2>
      <div class="kv"><span>{alerts.routing?.semantic_triggers?.enabled ? ta('semanticOn') : ta('semanticOff')}</span></div>
      <label>{ta('routingNoMatch')}
        <select bind:value={draft.noMatch} disabled={!!envFor('alerts.routing.no_match')}>
          <option value="all">{ta('noMatchAll')}</option>
          <option value="none">{ta('noMatchNone')}</option>
        </select></label>
      {@render envNote('alerts.routing.no_match')}
      <h3 class="adv-h3">{ta('routingRules')}</h3>
      {#if !(alerts.routing?.rules?.length)}
        <p class="sub" style="margin:8px 0 0">{ta('routingNone')}</p>
      {:else}
        {#each alerts.routing.rules as r, i}
          <div class="kv">
            <span><b>{r.name || `#${i + 1}`}</b>
              <small class="adv-dim">
                {#if r.cameras?.length}· {asList(r.cameras).join(ts('listJoin'))}{/if}
                {#if r.labels?.length}· {asList(r.labels).join(ts('listJoin'))}{/if}
                {#if r.zones?.length}· {asList(r.zones).join(ts('listJoin'))}{/if}
                {#if r.min_threat !== undefined && r.max_threat !== undefined}
                  · {ta('threatRange', { min: r.min_threat, max: r.max_threat })}
                {:else if r.max_threat !== undefined}· {ta('threatMax', { max: r.max_threat })}
                {:else if r.min_threat !== undefined}· {ta('threatMin', { min: r.min_threat })}{/if}
                {#if r.triggers?.length}· {ta('triggersLabel')}: {asList(r.triggers).join(ts('listJoin'))}{/if}
                <br />{ta('targetsTo')}: {(r.targets ?? []).map((t: any) =>
                  `${chanName(t.provider)}${t.index > 0 ? ' #' + (t.index + 1) : t.index === -1 ? ' *' : ''}`).join(ts('listJoin')) || ta('dash')}
              </small></span>
            {@render sw(r.enabled !== false, r.name || ta('routingRules'),
              (v) => toggleRoutingRule(i, v), saving)}
          </div>
        {/each}
      {/if}
    </div>
  </div>
  {@render saveBar(saveRules)}
  <div class="card">
    <h2>{ta('templateTitle')}</h2>
    {#if !profiles.length}
      <p class="sub" style="margin:8px 0 0">{ta('chanNone')}</p>
    {:else}
      <label>{ta('templatePick')}
        <select bind:value={tplKey} onchange={() => { tplLoadedFor = ''; }}>
          {#each profiles as p}
            <option value={profileKey(p)}>{chanName(p.provider)}{p.index ? ` #${p.index + 1}` : ''}{p.title ? ` · ${p.title}` : ''}</option>
          {/each}
        </select></label>
      <label>{ta('templateTitle')}
        <textarea rows="4" bind:value={tplText} placeholder={ta('templateEmpty')}></textarea></label>
      <p class="adv-note">{ta('templateHint')}</p>
      {@render saveBar(saveTemplate)}
    {/if}
  </div>
  <div class="card">
    <h2>{ta('replayTitle')}</h2>
    <p class="adv-note">{ta('replayNote')}</p>
    <div class="note info"><Icon name="alert" size={18} /><span>{ta('replayUnknown')}</span></div>
    <div class="adv-filters" style="margin-top:12px">
      <label>{ta('replayWindow')}
        <select bind:value={replayWindow}>
          <option value={24}>{ta('replay24h')}</option>
          <option value={168}>{ta('replay7d')}</option>
        </select></label>
      <button class="btn primary" disabled={replayBusy} onclick={runReplay}>
        {replayBusy ? ta('replayRunning') : ta('replayRun')}</button>
    </div>
    {#if replayError}
      <div class="note bad" style="margin-top:12px"><span>{ta('replayFailed', { code: replayError })}</span></div>
    {:else if replayResult}
      <div class="adv-counts" style="margin-top:14px">
        <div><b>{replayResult.total ?? 0}</b><span>{ta('replayTotal')}</span></div>
        <div><b>{replayCounts.changed ?? 0}</b><span>{ta('replayChanged')}</span></div>
        <div><b>{replayCounts.replay_unknown ?? 0}</b><span>{ta('replayUnknownCount')}</span></div>
      </div>
      <div class="kv"><span class="k">{ta('replayOriginal')}</span>
        <span>{ta('decSent')} {replayCounts.original_sent ?? 0} · {ta('decSuppressed')} {replayCounts.original_suppressed ?? 0} · {ta('decHeld')} {replayCounts.original_held ?? 0}</span></div>
      <div class="kv"><span class="k">{ta('replayReplay')}</span>
        <span>{ta('decSent')} {replayCounts.replay_sent ?? 0} · {ta('decSuppressed')} {replayCounts.replay_suppressed ?? 0} · {ta('decHeld')} {replayCounts.replay_held ?? 0} · unknown {replayCounts.replay_unknown ?? 0}</span></div>
      {#if !(replayResult.diffs?.length)}
        <p class="sub" style="margin:10px 0 0">{ta('replayNoDiff')}</p>
      {:else}
        <h3 class="adv-h3">{ta('replayDiffs')}</h3>
        {#each replayResult.diffs.slice(0, 20) as d}
          <div class="kv">
            <span>{fmtTime(d.ts)} · {d.camera || ''}{d.label ? ` · ${d.label}` : ''}
              <small class="adv-dim"> · {ta('replayOriginal')} {d.original}{d.original_reason ? ` (${d.original_reason})` : ''}
                → {ta('replayReplay')} {d.replay}{d.replay_reason ? ` (${d.replay_reason})` : ''}</small>
              {#if d.unknown_dimensions?.length}
                <br /><small class="adv-dim warn-text">{ta('replayUnknownDims', { dims: d.unknown_dimensions.join(ts('listJoin')) })}</small>
              {/if}</span>
            <span class={['tag', d.replay === 'unknown' ? 'warn' : decTag(d.replay)]}>{d.replay}</span>
          </div>
        {/each}
      {/if}
    {/if}
  </div>

{:else if page === 'silence'}
  <div class="grid2">
    <div class="card">
      <h2>{ta('quietTitle')}</h2>
      {#if !alerts.quiet?.start && !alerts.quiet?.end}
        <p class="sub" style="margin:8px 0 0">{ta('quietNone')}</p>
      {/if}
      <div class="adv-two">
        <label>{ta('quietStart')}
          <input type="text" inputmode="numeric" placeholder="23:00" bind:value={draft.quietStart} disabled={!!envFor('alerts.quiet.start')} /></label>
        <label>{ta('quietEnd')}
          <input type="text" inputmode="numeric" placeholder="07:00" bind:value={draft.quietEnd} disabled={!!envFor('alerts.quiet.end')} /></label>
      </div>
      {@render envNote('alerts.quiet.start')}
      {#if profiles.some((p) => p.has_filters)}
        <h3 class="adv-h3">{ta('quietPerProfile')}</h3>
        {#each profiles.filter((p) => p.has_filters) as p}
          <div class="kv"><span>{chanName(p.provider)}{p.index ? ` #${p.index + 1}` : ''}</span>
            <span class="tag grey">{ta('filtersOn')}</span></div>
        {/each}
      {/if}
      <h2 style="margin-top:20px">{ta('muteTitle')}</h2>
      <div class="kv"><span>{ta('muteEnabled')}</span>
        {@render sw(draft.muteEnabled, ta('muteEnabled'),
          (v) => (draft.muteEnabled = v), !!envFor('alerts.mute.enabled'))}</div>
      {@render envNote('alerts.mute.enabled')}
      <label>{ta('muteCameras')}
        <textarea rows="4" bind:value={draft.muteCameras}
          disabled={!!envFor('alerts.mute.cameras')}></textarea></label>
      {@render envNote('alerts.mute.cameras')}
      <p class="adv-note">{ta('muteCamerasHint')}</p>
      <p class="adv-note">{ta('muteNote')}</p>
      {@render saveBar(saveSilence)}
    </div>
    <div>
      <div class="card">
        <div class="card-head"><div class="grow"><h2>{ta('schedulesTitle')}</h2></div>{@render mtag('laterTag')}</div>
        {#if !(alerts.schedules?.length)}
          <p class="sub" style="margin:8px 0 0">{ta('schedulesNone')}</p>
        {:else}
          {#each alerts.schedules as s, i}
            <div class="kv"><span>{s.name || `#${i + 1}`}</span>
              <span class="adv-dim">{s.start ?? ''}{s.end ? `–${s.end}` : ''}</span></div>
          {/each}
        {/if}
        <p class="adv-note">{ta('schedulesNote')}</p>
      </div>
      <div class="card">
        <div class="card-head"><div class="grow"><h2>{ta('scenesTitle')}</h2></div>
          <button class="btn small" onclick={() => openSceneEdit(null)}>{ta('sceneAdd')}</button></div>
        {#if sceneRows === null}
          <p class="sub" style="margin:8px 0 0">{ta('loading')}</p>
        {:else if !sceneRows.length}
          <p class="sub" style="margin:8px 0 0">{ta('scenesNone')}</p>
        {:else}
          {#each sceneRows as r}
            <div class="kv">
              <span><b>{r.name}</b> <small class="adv-dim">{r.slug}
                {#if r.aid !== undefined}· {ta('aidLabel', { n: r.aid })}{/if}
                · {ta('sceneMemberCount', { n: r.actions.length })}
                {#if r.frigate_profile}· {r.frigate_profile}{/if}</small>
                {#if r.actions.length}
                  <br /><small class="adv-dim">{r.actions.map((a: any) =>
                    `${a.slug}=${a.enabled === false ? ta('switchOff') : ta('switchOn')}`).join(ts('listJoin'))}</small>
                {/if}</span>
              <span style="display:inline-flex;gap:6px;align-items:center;flex-wrap:wrap">
                <span class={['tag', r.state ? 'ok' : 'grey']}>
                  {r.state ? ta('sceneStateOn') : ta('sceneStateOff')}</span>
                <button class="btn small" onclick={() => activateScene(r)}>{ta('sceneActivate')}</button>
                <button class="btn small" onclick={() => openSceneEdit(r)}>{ta('editBtn')}</button>
                <button class="btn small" onclick={() => deleteScene(r)}>{ta('deleteBtn')}</button>
              </span>
            </div>
          {/each}
        {/if}
        {#if sceneError}<p class="adv-note">{ta('notReadyNote', { code: sceneError })}</p>{/if}
        <p class="adv-note">{ta('scenesNote')}</p>
      </div>
    </div>
  </div>
  <div class="card">
    <h2>{ta('switchesTitle')}</h2>
    {#each switchRows as r}
      <div class="kv">
        <span><b>{r.name}</b> <small class="adv-dim">{r.slug} · {kindLabel(r.kind, r.type)}
          {#if r.targetId}· {r.targetId}{/if}
          {#if r.aid !== undefined}· {ta('aidLabel', { n: r.aid })}{/if}
          {#if scheduleCountOf(r.slug)}· {ta('schedCount', { n: scheduleCountOf(r.slug) })}{/if}</small></span>
        <span style="display:inline-flex;gap:8px;align-items:center">
          <button class="btn small" onclick={() => openSchedule(r)}>{ta('schedBtn')}</button>
          {@render sw(r.enabled, r.name, (v) => toggleSwitch(r.slug, v))}
        </span>
      </div>
    {/each}
  </div>

{:else if page === 'grouping'}
  <div class="grid2">
    <div class="card">
      <h2>{ta('cooldownTitle')}</h2>
      <label>{ta('cooldown')}
        <input type="number" min="0" bind:value={draft.cooldown}
          disabled={!!envFor('alerts.general.cooldown')} /></label>
      {@render envNote('alerts.general.cooldown')}
      <label>{ta('hourlyCap')}
        <input type="number" min="0" bind:value={draft.hourlyCap}
          disabled={!!envFor('alerts.general.max_notifications_per_hour')} /></label>
      {@render envNote('alerts.general.max_notifications_per_hour')}
      {#if general.camera_cooldown && Object.keys(general.camera_cooldown).length}
        <h3 class="adv-h3">{ta('cameraCooldown')}</h3>
        {#each Object.entries(general.camera_cooldown) as [cam, secs]}
          <div class="kv"><span>{cam}</span><span>{secs}s</span></div>
        {/each}
      {/if}
      <h2 style="margin-top:20px">{ta('visitTitle')}</h2>
      <label>{ta('visitTitle')}
        <select bind:value={draft.visitMerge} disabled={!!envFor('alerts.general.visit_merge')}>
          <option value="">{ta('visitUnset')}</option>
          <option value="quiet">{ta('visitQuiet')}</option>
          <option value="balanced">{ta('visitBalanced')}</option>
          <option value="sensitive">{ta('visitSensitive')}</option>
          <option value="off">{ta('visitOff')}</option>
        </select></label>
      {@render envNote('alerts.general.visit_merge')}
    </div>
    <div class="card">
      <h2>{ta('incidentTitle')}</h2>
      <div class="kv"><span>{ta('incidentEnabled')}</span>
        {@render sw(draft.incidentEnabled, ta('incidentEnabled'),
          (v) => (draft.incidentEnabled = v), !!envFor('alerts.general.incident_grouping.enabled'))}</div>
      <label>{ta('incidentWindow')}
        <input type="number" min="0" bind:value={draft.incidentWindow} /></label>
      {@render listField(ta('incidentLabels'), draft.incidentLabels,
        (v) => (draft.incidentLabels = v), 'alerts.general.incident_grouping.labels')}
      <h2 style="margin-top:20px">{ta('recapTitle')}</h2>
      <div class="kv"><span>{ta('recapEnabled')}</span>
        {@render sw(draft.recapEnabled, ta('recapEnabled'),
          (v) => (draft.recapEnabled = v), !!envFor('alerts.general.silence_recap.enabled'))}</div>
      <h2 style="margin-top:20px">{ta('reremindTitle')}</h2>
      <div class="kv"><span>{ta('reremindEnabled')}</span>
        {@render sw(draft.reremindEnabled, ta('reremindEnabled'),
          (v) => (draft.reremindEnabled = v), !!envFor('alerts.general.threat_reremind.enabled'))}</div>
      <div class="adv-two">
        <label>{ta('reremindInterval')}
          <input type="number" min="0" bind:value={draft.reremindInterval} /></label>
        <label>{ta('reremindMax')}
          <input type="number" min="0" bind:value={draft.reremindMax} /></label>
      </div>
    </div>
  </div>
  <div class="grid2">
    <div class="card">
      <div class="card-head"><div class="grow"><h2>{ta('escalationTitle')}</h2></div>{@render mtag('laterTag')}</div>
      {#if !(alerts.routing?.escalation?.length)}
        <p class="sub" style="margin:8px 0 0">{ta('escalationNone')}</p>
      {:else}
        {#each alerts.routing.escalation as e, i}
          <div class="kv"><span>#{i + 1} · {e.min_threat !== undefined ? ta('threatMin', { min: e.min_threat }) : ta('dash')}</span>
            <span class="adv-dim">{ta('targetsTo')}: {(e.targets ?? []).map((t: any) => chanName(t.provider)).join(ts('listJoin'))}</span></div>
        {/each}
      {/if}
      <p class="adv-note">{ta('escalationNote')}</p>
    </div>
    <div class="card">
      <h2>{ta('genaiHoldTitle')}</h2>
      <label>{ta('genaiIdle')}
        <input type="number" min="0" bind:value={draft.genaiIdle}
          disabled={!!envFor('alerts.general.genai.summary_idle_time')} /></label>
      {@render envNote('alerts.general.genai.summary_idle_time')}
      <div class="kv"><span>{ta('genaiSchedules', { n: typed.general?.genai_schedules_enabled ?? 0 })}</span></div>
    </div>
  </div>
  {@render saveBar(saveGrouping)}

{:else if page === 'channels'}
  <div class="note info"><Icon name="alert" size={18} /><span>{ta('chanProfileNote')}</span></div>
  {#if profiles.some((p) => p.provider === 'matrix')}
    <div class="note"><Icon name="alert" size={18} /><span>{ta('chanMatrixE2ee')}</span></div>
  {/if}
  {#if !profiles.length}
    <div class="card"><p class="sub" style="margin:0">{ta('chanNone')}</p></div>
  {:else}
    <div class="grid2">
      {#each profiles as p}
        <div class="card">
          <div class="card-head">
            <div class="grow"><h2>{chanName(p.provider)}{p.index ? ` #${p.index + 1}` : ''}
              {#if p.title}<small class="adv-dim"> · {p.title}</small>{/if}</h2>
              <p>{p.has_filters ? ta('filtersOn') : ta('filtersOff')}
                {#if p.send_after_genai}· {ta('sendAfterGenai')}{/if}
                {#if p.fallback}· {ta('fallbackTo', { name: chanName(p.fallback.provider) })}{/if}
                · {supportedOf(p.provider) ? ta('chanSupported') : ta('chanUnsupported')}</p></div>
            {@render sw(p.enabled, chanName(p.provider), (v) => toggleProfile(p, v), saving)}
          </div>
          {#if chanEditKey === profileKey(p) && chanForm}
            <div class="chan-edit">
              <h3 class="adv-h3">{ta('chanEditTitle')}</h3>
              {#each CHANNEL_ADV_FIELDS[p.provider] ?? [] as fd}
                {const path = $derived(`alerts.${p.provider}[${p.index}].${fd.key}`)}
                {#if fd.type === 'checkbox'}
                  <div class="kv"><span>{ta(`f_${fd.key}` as AdvKey)}</span>
                    {@render sw(!!chanForm.fields[fd.key], ta(`f_${fd.key}` as AdvKey),
                      (v) => (chanForm.fields[fd.key] = v), !!envFor(path))}</div>
                {:else if fd.type === 'textarea'}
                  <label>{ta(`f_${fd.key}` as AdvKey)}{fd.required ? ' *' : ''}
                    <textarea rows="3" bind:value={chanForm.fields[fd.key]}
                      disabled={!!envFor(path)}
                      placeholder={p.fields?.[fd.key]?.set ? ts('secretSetPlaceholder') : (fd.hint ?? '')}></textarea></label>
                {:else}
                  <label>{ta(`f_${fd.key}` as AdvKey)}{fd.required ? ' *' : ''}
                    <input type={fd.type === 'password' ? 'password' : fd.type === 'number' ? 'number' : 'text'}
                      bind:value={chanForm.fields[fd.key]} disabled={!!envFor(path)}
                      placeholder={p.fields?.[fd.key]?.set ? ts('secretSetPlaceholder') : (fd.hint ?? '')}
                      autocomplete="off" /></label>
                {/if}
                {@render envNote(path)}
              {/each}
              <h3 class="adv-h3">{ta('chanCommonTitle')}</h3>
              <label>{ta('f_title')}<input bind:value={chanForm.title} /></label>
              <div class="kv"><span>{ta('f_send_after_genai')}</span>
                {@render sw(chanForm.send_after_genai, ta('f_send_after_genai'),
                  (v) => (chanForm.send_after_genai = v))}</div>
              {#if CHANNEL_IGNORESSL.includes(p.provider)}
                <div class="kv"><span>{ta('f_ignoressl')}</span>
                  {@render sw(chanForm.ignoressl, ta('f_ignoressl'),
                    (v) => (chanForm.ignoressl = v))}</div>
              {/if}
              <label>{ta('f_proxy')}
                <input bind:value={chanForm.proxy} autocomplete="off"
                  placeholder={p.fields?.proxy?.set ? ts('secretSetPlaceholder') : ''} /></label>
              <h3 class="adv-h3">{ta('chanFiltersTitle')}</h3>
              {@render listField(ta('filtCameras'), chanForm.filtCameras,
                (v) => (chanForm.filtCameras = v), `alerts.${p.provider}[${p.index}].filters.cameras`)}
              {@render listField(ta('filtLabels'), chanForm.filtLabels,
                (v) => (chanForm.filtLabels = v), `alerts.${p.provider}[${p.index}].filters.labels`)}
              {@render listField(ta('filtZones'), chanForm.filtZones,
                (v) => (chanForm.filtZones = v), `alerts.${p.provider}[${p.index}].filters.zones`)}
              {@render listField(ta('filtSublabels'), chanForm.filtSublabels,
                (v) => (chanForm.filtSublabels = v), `alerts.${p.provider}[${p.index}].filters.sublabels`)}
              <div class="adv-two">
                <label>{ta('filtMinScore')}
                  <input type="number" min="0" max="1" step="0.05" bind:value={chanForm.filtMinScore} /></label>
                <label>{ta('filtQuiet')}
                  <input bind:value={chanForm.filtQuiet} placeholder="23:00-07:00" /></label>
              </div>
              <p class="adv-note">{ta('filtNote')}</p>
              <h3 class="adv-h3">{ta('chanFallbackTitle')}</h3>
              <div class="adv-two">
                <label>{ta('chanFallbackTitle')}
                  <select bind:value={chanForm.fbProvider}>
                    <option value="">{ta('fbNone')}</option>
                    {#each ALL_PROVIDERS.filter((x) => x !== p.provider) as pr}
                      <option value={pr}>{chanName(pr)}</option>
                    {/each}
                  </select></label>
                <label>{ta('fbIndex')}
                  <input type="number" min="-1" bind:value={chanForm.fbIndex}
                    disabled={!chanForm.fbProvider} /></label>
              </div>
              <div class="adv-savebar">
                <button class="btn" onclick={() => { chanForm = null; chanEditKey = ''; }}>
                  {ta('cancelBtn')}</button>
                <button class="btn primary" disabled={saving} onclick={saveChanForm}>
                  {ta('save')}</button>
              </div>
            </div>
          {:else}
            <h3 class="adv-h3">{ta('fieldsTitle')}</h3>
            {#each fieldRows(p) as [k, v]}
              <div class="kv"><span class="k">{k}</span><span class="adv-break">{v}</span></div>
            {/each}
            <div class="adv-savebar">
              {#if supportedOf(p.provider)}
                <button class="btn" onclick={() => testProfile(p)}>{ta('testSend')}</button>
              {/if}
              <button class="btn primary" onclick={() => openChanEdit(p)}>{ta('editBtn')}</button>
            </div>
          {/if}
        </div>
      {/each}
    </div>
  {/if}
  {#if missingProviders.length}
    <div class="card">
      <h2>{ta('chanNoProfile')}</h2>
      {#each missingProviders as pr}
        <div class="kv">
          <span>{chanName(pr)}
            <small class="adv-dim">· {supportedOf(pr) ? ta('chanSupported') : ta('chanUnsupported')}
              {#if pr === 'matrix'}· {ts('matrixEncrypted')}{/if}</small></span>
          <button class="btn small" onclick={() => addProfile(pr)}>
            {ta('chanAddProfile', { name: chanName(pr) })}</button>
        </div>
      {/each}
    </div>
  {/if}
  <div class="card">
    <h2>{ta('actionsTitle')}</h2>
    <p class="adv-note">{ta('actionsNote')}</p>
  </div>

{:else if page === 'reroute'}
  <div class="card">
    <h2>{ta('chainTitle')}</h2>
    {#if !profiles.some((p) => p.fallback)}
      <p class="sub" style="margin:8px 0 0">{ta('chainNone')}</p>
    {:else}
      {#each profiles.filter((p) => p.fallback) as p}
        <div class="kv">
          <span>{chanName(p.provider)}{p.index ? ` #${p.index + 1}` : ''}</span>
          <span>{ta('fallbackTo', { name: chanName(p.fallback.provider) + (p.fallback.index > 0 ? ` #${p.fallback.index + 1}` : '') })}
            <button class="btn small" style="margin-left:8px"
              onclick={() => go(advPath('channels'))}>{ta('editBtn')}</button></span>
        </div>
      {/each}
    {/if}
    <p class="adv-note">{ta('chainNote')}</p>
  </div>
  <div class="card">
    <div class="card-head"><div class="grow"><h2>{ta('queueTitle')}</h2>
      <p>{general.delivery_retry?.enabled || typed.general?.delivery_retry_enabled
        ? ta('pendingRetryOn') : ta('pendingRetryOff')}</p></div>
      <button class="btn small" onclick={loadQueue}>{ta('refreshBtn')}</button></div>
    {#if queueError}
      <div class="note"><Icon name="alert" size={18} />
        <span>{ta('notReadyNote', { code: queueError })}</span></div>
      <p class="adv-note">{ta('pendingUnknown')}</p>
    {:else if queue === null}
      <p class="sub">{ta('loading')}</p>
    {:else}
      {#if queue.enabled === false}
        <div class="note"><Icon name="alert" size={18} /><span>{ta('queueDisabled')}</span></div>
      {/if}
      {#if !queueEntries.length}
        <p class="sub" style="margin:10px 0 0">{ta('queueEmpty')}</p>
      {:else}
        <p class="adv-note">{ta('queueTotal', { n: queue.total ?? queueEntries.length })}</p>
        {#each queueEntries as e}
          <div class="queue-row">
            <div class="grow">
              <b>{chanName(e.provider)}{e.index ? ` #${e.index + 1}` : ''}</b>
              {#if e.camera}· {e.camera}{/if}{#if e.label} · {e.label}{/if}
              {#if e.title}<br /><small class="adv-dim">{e.title}</small>{/if}
              <br /><small class="adv-dim">
                {ta('queueAttempts', { n: e.attempts ?? 0 })}
                {#if e.created_at}· {ta('queueCreated', { time: fmtTime(e.created_at) })}{/if}
                {#if e.next_retry_at}· {ta('queueNext', { time: fmtTime(e.next_retry_at) })}{/if}
                {#if e.expires_at}· {ta('queueExpires', { time: fmtTime(e.expires_at) })}{/if}
                {#if e.last_error}<br />{ta('queueLastError', { err: e.last_error })}{/if}
              </small>
            </div>
            <span class={['tag', e.status === 'failed' ? 'bad' : 'warn']}>{e.status ?? 'pending'}</span>
            <button class="btn small" disabled={queueBusyId === e.id}
              onclick={() => queueRetry(e.id)}>{ta('queueRetryNow')}</button>
            <button class="btn small" disabled={queueBusyId === e.id}
              onclick={() => queueCancel(e)}>{ta('queueCancel')}</button>
          </div>
        {/each}
      {/if}
    {/if}
    <p class="adv-note">{ta('queueNote')}</p>
  </div>
  <div class="card">
    <h2>{ta('backfillTitle')}</h2>
    <div class="kv"><span>{general.mqtt_backfill?.enabled ? ta('backfillOn') : ta('backfillOff')}</span>
      {#if queue?.backfill}
        <span class="adv-dim">{queue.backfill.state ?? ''}</span>
      {/if}</div>
    <p class="adv-note">{ta('backfillNote')}</p>
  </div>

{:else if page === 'records'}
  <div class="card">
    <div class="adv-filters">
      <label>{ta('filterDecision')}
        <select bind:value={fDecision}>
          <option value="">{ta('allOpt')}</option>
          <option value="sent">{ta('decSent')}</option>
          <option value="suppressed">{ta('decSuppressed')}</option>
          <option value="failed">{ta('decFailed')}</option>
          <option value="partial">{ta('decPartial')}</option>
          <option value="held">{ta('decHeld')}</option>
        </select></label>
      <label>{ta('filterKind')}<input bind:value={fKind} placeholder="alert" /></label>
      <label>{ta('filterCamera')}<input bind:value={fCamera} /></label>
      <label>{ta('filterQ')}<input bind:value={fQ} /></label>
      <button class="btn primary" onclick={() => loadRecords(0)}>
        <Icon name="search" size={15} />{ta('searchBtn')}</button>
      <button class="btn" disabled={!recRows?.length} onclick={exportPage}>
        <Icon name="download" size={15} />{ta('exportBtn')}</button>
    </div>
    <div class="adv-filters" style="margin-top:12px;grid-template-columns:auto auto 1fr">
      <label>{ta('exportFormat')}
        <select bind:value={exportFormat}>
          <option value="jsonl">jsonl</option>
          <option value="json">json</option>
          <option value="csv">csv</option>
        </select></label>
      <button class="btn" disabled={exportBusy} onclick={exportAll}>
        <Icon name="download" size={15} />{ta('exportAllBtn')}</button>
      <p class="adv-note" style="margin:0">{ta('exportNote')}</p>
    </div>
    <p class="adv-note">{ta('feedbackNote')}</p>
    {#if recError}
      <div class="note bad"><span class="grow">{ta('loadFailed')}（{recError}）</span>
        <button class="btn small" onclick={() => loadRecords(recOffset)}>{ta('retry')}</button></div>
    {:else if recRows === null}
      <p class="sub">{ta('loading')}</p>
    {:else if !recRows.length}
      <p class="sub">{ta('recentEmpty')}</p>
    {:else}
      {#each recRows as r}
        <button class="recent-row" onclick={() => openDetail(r)}>
          <span class="grow"><b>{fmtTime(r.ts)}</b> · {r.kind || ''}{r.camera ? ` · ${r.camera}` : ''}
            {r.label ? ` · ${r.label}` : ''}
            {#if r.reason_code}<small class="adv-dim"> · {r.reason_code}</small>{/if}</span>
          <span class={['tag', decTag(r.decision)]}>{decLabel(r.decision)}</span>
        </button>
      {/each}
      <div class="adv-pager">
        <span>{ta('totalCount', { n: recTotal })} · {ta('pageInfo', { page: Math.floor(recOffset / PAGE_SIZE) + 1 })}</span>
        <button class="btn small" disabled={recOffset === 0}
          onclick={() => loadRecords(Math.max(0, recOffset - PAGE_SIZE))}>{ta('prevPage')}</button>
        <button class="btn small" disabled={recOffset + PAGE_SIZE >= recTotal}
          onclick={() => loadRecords(recOffset + PAGE_SIZE)}>{ta('nextPage')}</button>
      </div>
    {/if}
  </div>

  <div class="card">
    <div class="card-head"><div class="grow"><h2>{ta('noiseTitle')}</h2></div>
      <label style="margin:0">{ta('noiseWindow')}
        <select style="width:auto" bind:value={noiseDays} onchange={loadNoise}>
          <option value={7}>{ta('noise7d')}</option>
          <option value={14}>{ta('noise14d')}</option>
          <option value={30}>{ta('noise30d')}</option>
        </select></label></div>
    {#if noiseError}
      <div class="note bad"><span class="grow">{ta('loadFailed')}（{noiseError}）</span>
        <button class="btn small" onclick={loadNoise}>{ta('retry')}</button></div>
    {:else if noise === null}
      <p class="sub">{ta('loading')}</p>
    {:else}
      {#if noise.enabled === false}
        <div class="note"><Icon name="alert" size={18} /><span>{ta('noiseDisabled')}</span></div>
      {/if}
      <div class="adv-counts">
        <div><b>{noise.marked ?? 0}</b><span>{ta('noiseMarked')}</span></div>
        <div><b>{noise.false_alarm ?? 0}</b><span>{ta('noiseFalse')}</span></div>
        <div><b>{noise.useful ?? 0}</b><span>{ta('noiseUseful')}</span></div>
        <div><b>{pct(noise.coverage)}</b><span>{ta('noiseCoverage')}</span></div>
        <div><b>{noise.alert_total ?? 0}</b><span>{ta('noiseAlertTotal')}</span></div>
        <div><b>{noise.marked ? pct(noise.false_alarm / noise.marked) : ta('dash')}</b>
          <span>{ta('noiseRate')}</span></div>
      </div>
      {#if !noise.marked}
        <p class="sub" style="margin:12px 0 0">{ta('noiseEmpty')}</p>
      {:else}
        {#each [['noiseByCamLabel', noise.by_camera_label],
                ['noiseByCamZone', noise.by_camera_zone],
                ['noiseByHour', noise.by_hour]] as [titleKey, rows]}
          {#if rows?.length}
            <h3 class="adv-h3">{ta(titleKey as AdvKey)}</h3>
            {#each rows as r}
              <div class="noise-row">
                <span>{String(r.key).replace('|', ' · ')}</span>
                <div class={['noise-bar', r.insufficient_samples && 'unknown']} role="img"
                  aria-label={`${ta('noiseRate')} ${pct(r.false_alarm_rate)}`}>
                  <i style={`width:${r.false_alarm_rate === null || r.false_alarm_rate === undefined
                    ? 100 : Math.round(r.false_alarm_rate * 100)}%`}></i>
                </div>
                <span><b>{pct(r.false_alarm_rate)}</b>
                  <small class="adv-dim">({r.false_alarm}/{r.marked})</small>
                  {#if r.insufficient_samples}
                    <br /><small class="adv-dim">{ta('noiseInsufficient',
                      { n: noise.min_samples ?? 5 })}</small>
                  {/if}</span>
              </div>
            {/each}
          {/if}
        {/each}
      {/if}
      <p class="adv-note">{ta('noiseNote')}</p>
    {/if}
  </div>

{:else if page === 'link'}
  <div class="card">
    <h2>{ta('topoTitle')}</h2>
    {#if topo.breakIdx >= 0}
      <div class="note bad" role="alert"><Icon name="alert" size={18} />
        <span class="grow">{ta('topoBreakAt', {
          from: topo.breakIdx === 0 ? ta('topoCameras') : topo.nodes[topo.breakIdx - 1].title,
          to: topo.nodes[topo.breakIdx].title,
          reason: topo.nodes[topo.breakIdx].reason })}</span>
        <button class="btn small" onclick={() => go(advPath(topo.nodes[topo.breakIdx].page))}>
          {ta('topoFix')}</button></div>
    {:else}
      <div class="note ok"><Icon name="check" size={18} /><span>{ta('topoNoBreak')}</span></div>
    {/if}
    <div class="topo" aria-label={ta('topoTitle')}>
      {#each topo.nodes as n, i}
        {#if i > 0}
          <div class={['topo-edge', n.state]} aria-hidden="true">
            {#if i === topo.breakIdx}<span class="x">×</span>{/if}
          </div>
        {/if}
        <button type="button" class={['topo-node', n.state]}
          onclick={() => go(advPath(n.page))}>
          <span class="t-head">
            <span class={['dot', n.state === 'ok' && 'ok', n.state === 'warn' && 'warn',
              n.state === 'bad' && 'bad']}></span>{n.title}</span>
          <span class="t-state">{n.stateText}</span>
          <small>{n.detail}</small>
        </button>
      {/each}
    </div>
    {#if topo.enabledChans.length}
      <div class="topo-chan-nodes">
        {#each topo.enabledChans as c}
          <button type="button" class="topo-chan" onclick={() => go(advPath('channels'))}>
            <span class={['dot', c.last_status === 'sent' && 'ok',
              c.last_status === 'failed' && 'bad',
              !c.last_status && 'warn']}></span>
            {chanName(c.provider)}{c.index ? ` #${c.index + 1}` : ''}
            <small class="adv-dim">{c.last_status === 'sent' ? ta('lastOk')
              : c.last_status === 'failed' ? ta('lastFail') : ta('lastNone')}
              {#if c.last_at}· {fmtTime(c.last_at)}{/if}
              {#if !supportedOf(c.provider)}· {ta('chanUnsupported')}{/if}</small>
          </button>
        {/each}
      </div>
    {/if}
    <div class="topo-branch">
      <button type="button" class={['topo-node', hkTopo.state]}
        onclick={() => go(advPath('homekit'))}>
        <span class="t-head">
          <span class={['dot', hkTopo.state === 'ok' && 'ok',
            hkTopo.state === 'warn' && 'warn', hkTopo.state === 'bad' && 'bad']}></span>
          {ta('chainHomekit')}</span>
        <span class="t-state">{hkTopo.text}</span>
        <small>{hkTopo.detail}</small>
      </button>
      <button type="button"
        class={['topo-node', queue ? (queueEntries.length ? 'warn' : 'ok') : 'unknown']}
        onclick={() => go(advPath('reroute'))}>
        <span class="t-head">
          <span class={['dot', queue && !queueEntries.length && 'ok',
            queue && queueEntries.length > 0 && 'warn']}></span>{ta('queueTitle')}</span>
        <span class="t-state">{queue ? (queueEntries.length ? ta('topoWarn') : ta('topoOk'))
          : ta('topoUnknown')}</span>
        <small>{queue ? ta('topoRetryDetail', { n: queue.total ?? queueEntries.length })
          : ta('topoRetryUnknown')}</small>
      </button>
    </div>
    <p class="adv-note">{ta('topoClickHint')}</p>
    <h3 class="adv-h3">{ta('segListTitle')}</h3>
    {#each topo.nodes as n}
      <div class="kv"><span class="k">{n.title}</span>
        <span><span class={['tag', n.state === 'ok' ? 'ok' : n.state === 'warn' ? 'warn'
          : n.state === 'bad' ? 'bad' : 'grey']}>{n.stateText}</span>
          <small class="adv-dim"> {n.detail}</small></span></div>
    {/each}
    <div class="kv"><span class="k">{ta('connFrigate')}</span>
      <span>{typed.frigate?.server || ta('connUnset')}</span></div>
    <div class="kv"><span class="k">{ta('camsTitle')}</span>
      <span>{ta('camsCount', { n: cams?.cameras?.length ?? 0 })}
        {#if typed.cameras_exclude?.length}· {ta('camsExcluded', { n: typed.cameras_exclude.length })}{/if}</span></div>
  </div>
  <div class="grid2">
    <div class="card">
      <h2>{ta('heartbeatTitle')}</h2>
      <div class="kv"><span>{raw.monitor?.enabled ? ta('heartbeatOn') : ta('heartbeatOff')}</span>
        {#if raw.monitor?.interval}<span class="adv-dim">{raw.monitor.interval}s</span>{/if}</div>
      <h2 style="margin-top:20px">{ta('disconnectTitle')}</h2>
      <div class="kv"><span>{general.disconnect_alerts?.enabled ? ta('disconnectOn') : ta('disconnectOff')}</span>
        {#if general.disconnect_alerts?.threshold_minutes}
          <span class="adv-dim">{general.disconnect_alerts.threshold_minutes} min</span>{/if}</div>
      <h2 style="margin-top:20px">{ta('metricsTitle')}</h2>
      <div class="kv"><span>{typed.general?.metrics_enabled ? ta('metricsOn') : ta('metricsOff')}</span></div>
    </div>
    <div class="card">
      <h2>{ta('ledgerHealth')}</h2>
      <div class="kv"><span class="k">{ta('ledgerEntries')}</span><span>{status?.ledger?.entries ?? ta('dash')}</span></div>
      <div class="kv"><span class="k">{ta('ledgerSkipped')}</span><span>{status?.ledger?.skipped_lines ?? ta('dash')}</span></div>
      <div class="kv"><span class="k">{ta('ledgerError')}</span>
        <span>{status?.ledger?.last_error ?? ta('ledgerOk')}</span></div>
      <div class="card-head" style="margin-top:20px">
        <div class="grow"><h2>{ta('diagPackTitle')}</h2></div></div>
      <p class="adv-note">{ta('diagPackNote')}</p>
      <div class="adv-savebar">
        <button class="btn" onclick={async () => {
          try {
            const name = await download('/api/v1/diagnostics/bundle');
            toast(ta('exportOk', { name }));
          } catch (e) {
            toast(is404(e) ? ta('notReadyNote', { code: errCode(e) })
              : ta('actionFailed', { code: errCode(e) }), false);
          }
        }}><Icon name="download" size={15} />{ta('diagPackTitle')}</button>
      </div>
    </div>
  </div>

{:else if page === 'connection'}
  <div class="note info"><Icon name="alert" size={18} />
    <span class="grow">{ta('connEditNote')}</span>
    <button class="btn small" onclick={() => go('/simple/connect')}>{ta('goSimpleConnect')}</button></div>
  <div class="grid2">
    <div class="card">
      <h2>{ta('frigateTitle')}</h2>
      <div class="kv"><span class="k">{ta('frigateServer')}</span><span class="adv-break">{typed.frigate?.server || ta('connUnset')}</span></div>
      <div class="kv"><span class="k">{ta('publicUrl')}</span><span class="adv-break">{typed.frigate?.public_url || ta('dash')}</span></div>
      <div class="kv"><span class="k">{ta('ignoressl')}</span><span>{typed.frigate?.ignoressl ? ta('switchOn') : ta('switchOff')}</span></div>
      <div class="kv"><span class="k">{ta('username')}</span><span>{typed.frigate?.username || ta('dash')}</span></div>
      <div class="kv"><span class="k">{ts('password')}</span>
        <span>{typed.frigate?.password_set ? ta('passwordSetNote') : ta('passwordUnsetNote')}</span></div>
      <div class="kv"><span class="k">{ta('camsExcluded', { n: typed.cameras_exclude?.length ?? 0 })}</span>
        <span>{(typed.cameras_exclude ?? []).join(ts('listJoin')) || ta('none')}</span></div>
    </div>
    <div class="card">
      <h2>{ta('mqttTitle')}</h2>
      <div class="kv"><span class="k">{ta('mqttEnabled')}</span><span>{typed.frigate?.mqtt_enabled ? ta('switchOn') : ta('switchOff')}</span></div>
      <div class="kv"><span class="k">{ta('mqttServer')}</span><span class="adv-break">{typed.frigate?.mqtt_server || ta('connUnset')}</span></div>
      <div class="kv"><span class="k">{ta('mqttPort')}</span><span>{typed.frigate?.mqtt_port ?? ta('dash')}</span></div>
      <div class="kv"><span class="k">{ta('mqttClientId')}</span><span>{typed.frigate?.mqtt_clientid || ta('dash')}</span></div>
      <div class="kv"><span class="k">{ta('username')}</span><span>{typed.frigate?.mqtt_username || ta('dash')}</span></div>
      <div class="kv"><span class="k">{ts('password')}</span>
        <span>{typed.frigate?.mqtt_password_set ? ta('passwordSetNote') : ta('passwordUnsetNote')}</span></div>
      <div class="kv"><span class="k">{ta('mqttTopic')}</span><span>{typed.frigate?.mqtt_topic_prefix || ta('dash')}</span></div>
      <h2 style="margin-top:20px">{ta('proxyTitle')}</h2>
      <div class="kv"><span class="k">{ta('proxyUrl')}</span>
        <span class="adv-break">{typed.general?.proxy_url || ta('none')}</span></div>
      <p class="adv-note">{ta('proxyNote')}</p>
    </div>
  </div>

{:else if page === 'homekit'}
  <div class="card">
    <div class="card-head"><div class="grow"><h2>{ta('hkTitle')}</h2><p>{ta('hkNote')}</p></div>
      <span class={['tag', hkStateTag(hkState)]}>{hkStateLabel(hkState)}</span>
      <button class="btn small" onclick={loadHomekit}>{ta('refreshBtn')}</button></div>
    {#if hkError}
      <div class="note bad" role="alert"><Icon name="alert" size={18} />
        <span>{ta('hkLoadFailed', { code: hkError })}</span></div>
    {/if}
    {#if hk?.identity_regenerated && !hk?.paired}
      <div class="note"><Icon name="alert" size={18} /><span>{ta('hkIdentityRegenerated')}</span></div>
    {/if}
    {#if hkState === 'error' && (hk?.error ?? hkPublic?.error)}
      <div class="note bad" role="alert"><Icon name="alert" size={18} />
        <span class="adv-break">{hk?.error ?? hkPublic?.error}</span></div>
    {/if}
    <p class="sub" style="margin:10px 0 0">
      {hkState === 'paired' ? ta('hkPairedSub')
        : hkState === 'disabled' ? ta('hkDisabledSub')
        : hkState === 'error' ? ta('hkErrorSub') : ta('hkUnpairedSub')}</p>
  </div>
  <div class="grid2">
    <div class="card">
      <h2>{ta('hkSetupCode')}</h2>
      {#if hk?.setup_code}
        <div class="hk-pair">
          {#if hkQr}
            <svg class="hk-qr" viewBox={`0 0 ${hkQr.size} ${hkQr.size}`} role="img"
              aria-label={ta('hkQrAlt')}>
              <rect width={hkQr.size} height={hkQr.size} fill="#fff" />
              <path d={hkQr.path} fill="#111" />
            </svg>
          {/if}
          <div class="hk-code-wrap">
            <div class="hk-code">{hk.setup_code}</div>
            <p class="sub" style="margin:6px 0 0">{ta('hkQrHint')}</p>
          </div>
        </div>
        <div class="kv"><span class="k">{ta('hkSetupUri')}</span>
          <span class="adv-break hk-uri">{hk.setup_uri}</span></div>
        <div class="adv-savebar" style="justify-content:flex-start">
          <button class="btn small" onclick={hkCopyUri}>{ta('hkCopyUri')}</button>
        </div>
      {:else}
        <p class="sub" style="margin:10px 0 0">{ta('hkNoCode')}</p>
      {/if}
    </div>
    <div class="card">
      <h2>{ta('hkStatus')}</h2>
      <div class="kv"><span class="k">{ta('hkEnabled')}</span>
        {@render sw(!!typed.controls_homekit_enabled, ta('hkEnabled'), hkToggleEnabled,
          !!envFor('alerts.controls.homekit_enabled') || saving)}</div>
      {@render envNote('alerts.controls.homekit_enabled')}
      <div class="kv"><span class="k">{ta('hkPairings')}</span><span>{hk?.pairings ?? hkPublic?.pairings ?? ta('dash')}</span></div>
      <div class="kv"><span class="k">{ta('hkConfigNumber')}</span><span>{hk?.config_number ?? hkPublic?.config_number ?? ta('dash')}</span></div>
      <div class="kv"><span class="k">{ta('hkAccessories')}</span><span>{hk?.accessory_count ?? hkPublic?.accessory_count ?? ta('dash')}</span></div>
      <div class="kv"><span class="k">{ta('hkPort')}</span><span>{hk?.port ?? ta('dash')}</span></div>
      <div class="kv"><span class="k">{ta('hkBridgeId')}</span><span class="adv-break">{hk?.bridge_id ?? ta('dash')}</span></div>
      {#if hk?.warnings?.length}
        <h3 class="adv-h3">{ta('hkWarnings')}</h3>
        {#each hk.warnings as w}<p class="adv-note adv-break">{w}</p>{/each}
      {/if}
      <div class="adv-savebar" style="justify-content:flex-start;flex-wrap:wrap">
        <!-- Forget/reset stay available in error/disabled states:
             they are the recovery action when the bridge cannot
             start (offline store operation server-side). Only a
             transient starting state disables them. -->
        <button class="btn" disabled={hkBusy || !hk || hkState === 'starting'} onclick={hkForget}>{ta('hkForget')}</button>
        <button class="btn hk-danger" disabled={hkBusy || !hk || hkState === 'starting'} onclick={hkReset}>{ta('hkReset')}</button>
      </div>
    </div>
  </div>
  <div class="grid2">
    <div class="card">
      <h2>{ta('hkSwitches')}</h2>
      {#if hk?.accessories?.length}
        {#each hk.accessories as a}
          <div class="kv">
            <span style="min-width:0"><b>{a.name}</b>
              <small class="adv-dim">{hkKindLabel(a.kind)} · {a.slug}</small>
              {#if !a.visible && a.held_back}
                <br /><small class="adv-dim">{hkHeldLabel(a.held_back)}</small>
              {/if}</span>
            <span class="adv-dim" style="white-space:nowrap">
              {a.aid !== null && a.aid !== undefined ? ta('aidLabel', { n: a.aid }) : ta('dash')}
              {#if a.kind === 'motion_sensor'}
                · {a.on ? ta('hkMotionOn') : ta('hkMotionOff')}
              {:else if a.on !== null && a.on !== undefined}
                · {a.on ? ta('switchOn') : ta('switchOff')}
              {/if}</span>
          </div>
        {/each}
      {:else}
        <p class="sub" style="margin:10px 0 0">{ta('loading')}</p>
      {/if}
    </div>
    <div class="card">
      <h2>{ta('mqttSwitchTitle')}</h2>
      <div class="kv"><span class="k">{ta('controlsMqtt')}</span>
        <span>{(hkMqtt?.enabled ?? typed.controls_mqtt_enabled) ? ta('switchOn') : ta('switchOff')}</span></div>
      <div class="kv"><span class="k">{ta('controlsTopic')}</span>
        <span class="adv-break">{hkMqtt?.prefix ?? typed.controls_topic_prefix ?? ta('dash')}</span></div>
      {#if hkMqtt}
        <div class="kv"><span class="k">{ta('haDiscoveryCount')}</span>
          <span>{hkMqtt.ha_discovery_topics?.length ?? 0}</span></div>
        <div class="kv"><span class="k">{ta('haRetainedCount')}</span>
          <span>{hkMqtt.retained?.length ?? 0}</span></div>
        <div class="kv"><span class="k">switch</span>
          <span class="adv-break adv-dim">{hkMqtt.switch_state_topic}<br />{hkMqtt.switch_set_topic}</span></div>
        <div class="kv"><span class="k">scene</span>
          <span class="adv-break adv-dim">{hkMqtt.scene_state_topic}<br />{hkMqtt.scene_set_topic}</span></div>
        <div class="kv"><span class="k">sensor</span>
          <span class="adv-break adv-dim">{hkMqtt.sensor_motion_topic}</span></div>
      {/if}
      <p class="adv-note">{ta('haNote')}</p>
    </div>
  </div>

{:else if page === 'system'}
  <div class="grid2">
    <div class="card">
      <div class="card-head"><div class="grow"><h2>{ta('backupTitle')}</h2></div>
        <button class="btn small" disabled={backupBusy} onclick={backupCreate}>
          {ta('backupCreate')}</button></div>
      <p class="adv-note">{ta('backupNote')}</p>
      {#if backupError}
        <div class="note"><Icon name="alert" size={18} />
          <span>{ta('notReadyNote', { code: backupError })}</span></div>
      {:else if backups === null}
        <p class="sub">{ta('loading')}</p>
      {:else if !(backups.backups?.length)}
        <p class="sub" style="margin:10px 0 0">{ta('backupListEmpty')}</p>
      {:else}
        {#each backups.backups as b}
          <div class="kv">
            <span style="min-width:0"><b class="adv-break" style="text-align:left">{b.name}</b>
              <br /><small class="adv-dim">
                {#if b.created_at}{fmtTime(b.created_at)} · {/if}
                {ta('backupSize', { size: fmtBytes(b.size_bytes) })}
                · {b.includes_secrets ? ta('encTitle') : ta('backupNoSecrets')}</small></span>
            <span style="display:inline-flex;gap:6px;flex-wrap:wrap">
              <button class="btn small" onclick={() => backupDownload(b.name)}>
                {ta('backupDownload')}</button>
              <button class="btn small" disabled={backupBusy}
                onclick={() => backupRestore(b.name)}>{ta('backupRestore')}</button>
              <button class="btn small" onclick={() => backupDelete(b.name)}>
                {ta('backupDelete')}</button>
            </span>
          </div>
        {/each}
        {#if backups.retention}
          <p class="adv-note">{ta('backupRetention', { n: backups.retention })}</p>
        {/if}
      {/if}
      <div class="adv-savebar" style="justify-content:flex-start">
        <label class="btn file-label" style="margin:0">{ta('backupUpload')}
          <input type="file" accept=".zip,application/zip" onchange={backupUpload} /></label>
        <button class="btn" onclick={() => (encOpen = true)}>{ta('encTitle')}</button>
      </div>
      <p class="adv-note">{ta('backupUploadNote')}</p>
      <h2 style="margin-top:20px">{ta('passwordTitle')}</h2>
      <div class="kv"><span>{caps?.auth?.enabled ? ta('passwordOn') : ta('passwordOff')}</span>
        <button class="btn small" onclick={openSettings}>{ta('openSettings')}</button></div>
      <h2 style="margin-top:20px">{ta('updateTitle')}</h2>
      <div class="kv"><span class="k">{ta('versionLabel')}</span>
        <span>{update?.current ?? caps?.version ?? status?.version ?? ta('dash')}</span></div>
      {#if update?.update_available}
        <div class="note info"><Icon name="refresh" size={18} />
          <span class="grow">{ta('updateAvailable',
            { latest: update.latest, current: update.current ?? '' })}</span>
          {#if update.release_url}
            <a class="btn small" href={update.release_url} target="_blank" rel="noreferrer">
              {ta('updateViewRelease')}</a>
          {/if}</div>
      {:else if update && !updateError}
        <div class="kv"><span>{ta('updateUpToDate', { current: update.current ?? '' })}</span></div>
      {:else if updateError}
        <div class="note"><Icon name="alert" size={18} />
          <span>{ta('updateFailed', { code: updateError })}</span></div>
      {/if}
      {#if update?.checked_at}
        <p class="adv-note">{ta('updateCheckedAt', { time: fmtTime(update.checked_at) })}</p>
      {/if}
      <p class="adv-note">{ta('updateNote')}</p>
      <div class="adv-savebar">
        <button class="btn" disabled={updateBusy} onclick={loadUpdate}>
          {updateBusy ? ta('updateChecking') : ta('updateCheckBtn')}</button>
      </div>
    </div>
    <div class="card">
      <h2>{ta('languageTitle')}</h2>
      <div class="kv"><span class="k">{ts('language')}</span>
        <span class="seg" role="group" aria-label={ts('language')}>
          <button class={[lang === 'zh' && 'on']} onclick={() => changeLang('zh')}>中文</button>
          <button class={[lang === 'en' && 'on']} onclick={() => changeLang('en')}>English</button>
        </span></div>
      <label>{ta('themeLabel')}
        <select value={theme} onchange={(e) => setTheme((e.currentTarget as HTMLSelectElement).value)}>
          <option value="light">{ts('themeLight')}</option>
          <option value="dark">{ts('themeDark')}</option>
          <option value="system">{ts('themeSystem')}</option>
        </select></label>
      <h2 style="margin-top:20px">{ta('modeTitle')}</h2>
      <p class="adv-note">{ta('modeNote')}</p>
      <button class="btn" onclick={switchSimple}>{ts('simpleMode')}</button>
    </div>
  </div>
  <div class="card">
    <h2>{ta('migration')}</h2>
    <p class="sub" style="margin:6px 0 0">{ta('migrationSub')}</p>
    {#if migError}
      <div class="note bad"><span>{ta('loadFailed')}（{migError}）</span></div>
    {:else if !migration}
      <p class="sub">{ta('loading')}</p>
    {:else}
      <details style="margin-top:12px">
        <summary>{ts('migrationRaw')}</summary>
        <pre class="report">{JSON.stringify(migration, null, 2)}</pre>
      </details>
    {/if}
  </div>
  <div class="card">
    <h2>{ta('connectSignals')}</h2>
    <div class="kv"><span class="k">{ta('attempts')}</span><span>{signals().attempts ?? 0}</span></div>
    <div class="kv"><span class="k">{ta('failures')}</span><span>{signals().failures ?? 0}</span></div>
    <div class="kv"><span class="k">{ta('lastStep')}</span><span>{
      signals().lastStep === 'frigate' ? ts('signalStepFrigate')
      : signals().lastStep === 'message-server' ? ts('signalStepMsg')
      : ts('signalStepNone')}</span></div>
  </div>
{/if}

{#if recDetail}
  <div class="modal-bg" role="dialog" aria-modal="true" aria-label={ta('detailTitle')}>
    <div class="modal">
      <h2>{ta('detailTitle')}</h2>
      <div class="kv"><span class="k">{ta('timeLabel')}</span><span>{fmtTime(recDetail.ts)}</span></div>
      <div class="kv"><span class="k">{ta('kindLabel')}</span><span>{recDetail.kind || ta('dash')}</span></div>
      <div class="kv"><span class="k">{ta('filterDecision')}</span>
        <span class={['tag', decTag(recDetail.decision)]}>{decLabel(recDetail.decision)}</span></div>
      {#if recDetail.camera}<div class="kv"><span class="k">{ta('cameraLabel')}</span><span>{recDetail.camera}</span></div>{/if}
      {#if recDetail.label}<div class="kv"><span class="k">{ta('labelLabel')}</span><span>{recDetail.label}</span></div>{/if}
      {#if recDetail.reason_code}
        <div class="kv"><span class="k">{ta('reasonLabel')}</span><span>{recDetail.reason_code}</span></div>
      {/if}
      {#if recDetail.why_not_pushed}
        <div class="note info"><Icon name="layers" size={18} /><span>
          {lang === 'zh' ? (recDetail.why_not_pushed.text_zh ?? recDetail.why_not_pushed.zh) : (recDetail.why_not_pushed.text_en ?? recDetail.why_not_pushed.en)}
          {#if recDetail.why_not_pushed.source}
            <br /><small>{ta('sourceLabel')}: {recDetail.why_not_pushed.source}</small>{/if}
        </span></div>
      {/if}
      {#if recDetail.gates?.length}
        <h3 class="adv-h3">{ta('gatesTitle')}</h3>
        {#each recDetail.gates as g}
          <div class="kv"><span>{g.gate}{#if g.detail} <small class="adv-dim">{g.detail}</small>{/if}</span>
            <span class={['tag', g.outcome === 'pass' ? 'ok' : g.outcome === 'drop' ? 'bad' : 'grey']}>{g.outcome}</span></div>
        {/each}
      {/if}
      {#if recDetail.deliveries?.length}
        <h3 class="adv-h3">{ta('deliveriesTitle')}</h3>
        {#each recDetail.deliveries as d}
          <div class="kv"><span>{chanName(d.provider)}{d.index ? ` #${d.index + 1}` : ''}
            {#if d.detail} <small class="adv-dim">{d.detail}</small>{/if}</span>
            <span class={['tag', d.status === 'sent' ? 'ok' : d.status === 'failed' ? 'bad' : 'grey']}>{d.status}</span></div>
        {/each}
      {/if}
      <p class="adv-note">{ta('feedbackNote')}</p>
      <div class="actions" style="justify-content:flex-start;gap:8px;flex-wrap:wrap">
        <button class={['btn', recDetail.feedback === 'useful' && 'primary']}
          onclick={() => markFeedback('useful')}>{ta('feedbackUseful')}</button>
        <button class={['btn', recDetail.feedback === 'false_alarm' && 'primary']}
          onclick={() => markFeedback('false_alarm')}>{ta('feedbackFalseAlarm')}</button>
        {#if recDetail.feedback}
          <button class="btn" onclick={() => markFeedback('')}>{ta('feedbackWithdraw')}</button>
        {/if}
      </div>
      <div class="actions">
        <button class="btn primary" onclick={() => (recDetail = null)}>{ta('closeBtn')}</button>
      </div>
    </div>
  </div>
{/if}

{#if sceneEdit}
  <div class="modal-bg" role="dialog" aria-modal="true" aria-label={ta('sceneEdit')}>
    <div class="modal wide">
      <h2>{sceneEdit.isNew ? ta('sceneAdd') : ta('sceneEdit')}</h2>
      <label>{ta('sceneName')}<input bind:value={sceneEdit.name} /></label>
      <label>{ta('sceneSlug')}
        <input bind:value={sceneEdit.slug} disabled={!sceneEdit.isNew}
          placeholder="away" autocomplete="off" /></label>
      <label>{ta('sceneProfile')}<input bind:value={sceneEdit.frigate_profile} /></label>
      <div class="kv"><span>{ta('sceneHidden')}</span>
        {@render sw(sceneEdit.homekit_hidden, ta('sceneHidden'),
          (v) => (sceneEdit.homekit_hidden = v))}</div>
      <h3 class="adv-h3">{ta('sceneMembers')}</h3>
      {#each switchRows as r}
        <div class="member-row">
          <span class="grow"><b>{r.name}</b> <small class="adv-dim">{r.slug} ·
            {kindLabel(r.kind, r.type)}</small></span>
          <select value={sceneEdit.members[r.slug] ?? 'none'}
            onchange={(e) => (sceneEdit.members[r.slug] =
              (e.currentTarget as HTMLSelectElement).value)}>
            <option value="none">{ta('sceneMemberNone')}</option>
            <option value="on">{ta('switchOn')}</option>
            <option value="off">{ta('switchOff')}</option>
          </select>
        </div>
      {/each}
      <p class="adv-note">{ta('scenesNote')}</p>
      <div class="actions">
        <button class="btn" onclick={() => (sceneEdit = null)}>{ta('cancelBtn')}</button>
        <button class="btn primary" onclick={saveScene}>{ta('save')}</button>
      </div>
    </div>
  </div>
{/if}

{#if schedEdit}
  <div class="modal-bg" role="dialog" aria-modal="true" aria-label={ta('schedTitle')}>
    <div class="modal wide">
      <h2>{ta('schedTitle')} · {schedEdit.name}</h2>
      <p class="adv-note">{ta('schedNote')}</p>
      {#if schedEdit.error}
        <div class="note"><Icon name="alert" size={18} />
          <span>{ta('notReadyNote', { code: schedEdit.error })}</span></div>
      {/if}
      {#if schedEdit.entries === null}
        <p class="sub">{ta('loading')}</p>
      {:else if !schedEdit.entries.length}
        <p class="sub">{ta('schedEmpty')}</p>
      {:else}
        {#each schedEdit.entries as e, i}
          <div class="sched-row">
            <div class="adv-two">
              <label>{ta('schedTime')}
                <input bind:value={e.time} placeholder="08:00" inputmode="numeric" /></label>
              <label>{ta('schedTarget')}
                <select value={e.enabled ? 'on' : 'off'}
                  onchange={(ev) => (e.enabled =
                    (ev.currentTarget as HTMLSelectElement).value === 'on')}>
                  <option value="on">{ta('switchOn')}</option>
                  <option value="off">{ta('switchOff')}</option>
                </select></label>
            </div>
            <span style="font-size:13px;color:var(--sub);display:block;margin:12px 0 6px">{ta('schedDays')}</span>
            <div class="day-chips">
              {#each [1, 2, 3, 4, 5, 6, 7] as d}
                <button type="button" class={[e.days.includes(d) && 'on']}
                  aria-pressed={e.days.includes(d)}
                  onclick={() => (e.days = e.days.includes(d)
                    ? e.days.filter((x: number) => x !== d)
                    : [...e.days, d].sort())}>{ta(`day${d}` as AdvKey)}</button>
              {/each}
            </div>
            <div class="kv"><span>{ta('schedActive')}</span>
              <span style="display:inline-flex;gap:8px;align-items:center">
                <button class="btn small"
                  onclick={() => (schedEdit.entries =
                    schedEdit.entries.filter((_: any, j: number) => j !== i))}>
                  {ta('deleteBtn')}</button>
                {@render sw(e.active, ta('schedActive'), (v) => (e.active = v))}
              </span></div>
          </div>
        {/each}
      {/if}
      <div class="actions" style="justify-content:space-between">
        <button class="btn" onclick={() => (schedEdit.entries = [
          ...(schedEdit.entries ?? []),
          { days: [1, 2, 3, 4, 5], time: '08:00', enabled: true, active: true }])}>
          {ta('schedAdd')}</button>
        <span style="display:inline-flex;gap:10px">
          <button class="btn" onclick={() => (schedEdit = null)}>{ta('cancelBtn')}</button>
          <button class="btn primary" onclick={saveSchedule}>{ta('save')}</button>
        </span>
      </div>
    </div>
  </div>
{/if}

{#if encOpen}
  <div class="modal-bg" role="dialog" aria-modal="true" aria-label={ta('encTitle')}>
    <div class="modal">
      <h2>{ta('encTitle')}</h2>
      <div class="note"><Icon name="lock" size={18} /><span>{ta('encNote')}</span></div>
      <label>{ta('encPassword')}
        <input type="password" bind:value={encPass} autocomplete="new-password" /></label>
      <label>{ta('encPassword2')}
        <input type="password" bind:value={encPass2} autocomplete="new-password" /></label>
      <div class="kv"><span>{ta('encIncludeAuth')}</span>
        {@render sw(encAuth, ta('encIncludeAuth'), (v) => (encAuth = v))}</div>
      <div class="actions">
        <button class="btn" onclick={() => (encOpen = false)}>{ta('cancelBtn')}</button>
        <button class="btn primary" disabled={backupBusy} onclick={encExport}>
          {ta('encExport')}</button>
      </div>
    </div>
  </div>
{/if}

{#if confirmBox}
  <div class="modal-bg" role="dialog" aria-modal="true" aria-label={ts('confirmTitle')}>
    <div class="modal">
      <h2>{ts('confirmTitle')}</h2>
      <p class="sub" style="margin:0">{confirmBox.text}</p>
      <div class="actions">
        <button class="btn" onclick={() => (confirmBox = null)}>{ta('cancelBtn')}</button>
        <button class="btn primary" onclick={async () => {
          const run = confirmBox?.run;
          confirmBox = null;
          if (run) await run();
        }}>{ta('confirmBtn')}</button>
      </div>
    </div>
  </div>
{/if}
