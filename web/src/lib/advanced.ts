// Advanced-mode navigation: 5 groups, 11 pages (SPEC §2.2).
// Copy lives in i18n.ts (adv dictionary); this file only carries
// route ids, icons and dictionary keys.
import type { AdvKey } from './i18n';

export interface AdvPage { id: string; icon: string; key: AdvKey; sub: AdvKey }
export interface AdvGroup { id: string; icon: string; key: AdvKey; pages: AdvPage[] }

export const ADV_GROUPS: AdvGroup[] = [
  { id: 'overview', icon: 'grid', key: 'gOverview', pages: [
    { id: 'overview', icon: 'grid', key: 'pOverview', sub: 'subOverview' },
  ] },
  { id: 'rules', icon: 'sliders', key: 'gRules', pages: [
    { id: 'rules', icon: 'sliders', key: 'pRules', sub: 'subRules' },
    { id: 'silence', icon: 'moon', key: 'pSilence', sub: 'subSilence' },
    { id: 'grouping', icon: 'group', key: 'pGrouping', sub: 'subGrouping' },
  ] },
  { id: 'delivery', icon: 'send', key: 'gDelivery', pages: [
    { id: 'channels', icon: 'send', key: 'pChannels', sub: 'subChannels' },
    { id: 'reroute', icon: 'reroute', key: 'pReroute', sub: 'subReroute' },
  ] },
  { id: 'diag', icon: 'activity', key: 'gDiag', pages: [
    { id: 'records', icon: 'list', key: 'pRecords', sub: 'subRecords' },
    { id: 'link', icon: 'activity', key: 'pLink', sub: 'subLink' },
  ] },
  { id: 'system', icon: 'gear', key: 'gSystem', pages: [
    { id: 'connection', icon: 'wifi', key: 'pConnection', sub: 'subConnection' },
    { id: 'homekit', icon: 'home', key: 'pHomekit', sub: 'subHomekit' },
    { id: 'system', icon: 'gear', key: 'pSystem', sub: 'subSystem' },
  ] },
];

export const ADV_PAGES: AdvPage[] = ADV_GROUPS.flatMap((g) => g.pages);
export const advPageOf = (id: string): AdvPage =>
  ADV_PAGES.find((p) => p.id === id) ?? ADV_PAGES[0];
export const advGroupOf = (pageId: string): AdvGroup =>
  ADV_GROUPS.find((g) => g.pages.some((p) => p.id === pageId)) ?? ADV_GROUPS[0];
export const advPath = (pageId: string) =>
  pageId === 'overview' ? '/advanced' : `/advanced/${pageId}`;

// Backend advanced_details category -> the page that owns it, so the
// simple-mode banner lands on the relevant group (SPEC §1.1).
const CAT_PAGE: Record<string, string> = {
  quiet: 'silence', mute: 'silence', schedules: 'silence', switches: 'silence',
  routing: 'rules', zones: 'rules', labels: 'rules', exclude: 'rules',
  nosnap: 'rules', genai: 'rules', rate_limit: 'grouping', channels: 'channels',
};
export const advPathForCategory = (cat?: string) =>
  advPath((cat && CAT_PAGE[cat]) || 'overview');
