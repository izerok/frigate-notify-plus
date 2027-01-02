// M3 integration real-backend smoke: the real binary serving the
// embedded SPA against a seeded data dir + local mocks (Frigate /
// Telegram Bot API / webhook sink / releases feed on 127.0.0.1).
// Screenshots the six required surfaces, then drives queue
// retry/cancel, backup create/restore, encrypted export download
// and a five-channel save through the UI, asserting live API
// state after each. Usage:
//   node scripts/shots-final-real.mjs <baseUrl> <outDir>
import { chromium } from 'playwright-core';
import { mkdirSync } from 'node:fs';
import { join } from 'node:path';
import { homedir } from 'node:os';

const base = process.argv[2] ?? 'http://127.0.0.1:18098';
const out = process.argv[3] ?? join(process.cwd(), 'shots-final');
mkdirSync(out, { recursive: true });

const api = async (method, path, body) => {
  const res = await fetch(base + path, {
    method,
    headers: { 'content-type': 'application/json' },
    body: body ? JSON.stringify(body) : undefined,
  });
  const text = await res.text();
  let json = null;
  try { json = JSON.parse(text); } catch { /* attachment */ }
  return { status: res.status, json, text };
};
const check = (name, ok, detail = '') => {
  console.log(`${ok ? 'PASS' : 'FAIL'} ${name} ${detail}`);
  if (!ok) process.exitCode = 1;
};

// ---- API pre-seed / contract checks ----
let r = await api('GET', '/api/v1/healthz');
check('healthz', r.status === 200 && r.json.version === 'v1.0.0-rc.2', JSON.stringify(r.json));
r = await api('POST', '/api/v1/backup');
check('backup create (api)', r.status === 200, `status=${r.status}`);
r = await api('GET', '/api/v1/delivery/retry-queue');
check('queue seeded 2', r.json?.total === 2, JSON.stringify(r.json?.entries?.map((e) => e.id)));
r = await api('GET', '/api/v1/update-check');
check('update banner data', r.json?.update_available === true && r.json?.latest === 'v1.0.1',
  JSON.stringify(r.json));
r = await api('GET', '/api/v1/actions/status');
check('actions status', r.status === 200 && r.json?.channels?.telegram?.buttons_ready === true,
  JSON.stringify(r.json?.channels?.telegram));
r = await api('GET', '/api/v1/channels');
check('channels 12 supported',
  r.json?.channels?.length === 12 && r.json.channels.every((c) => c.supported));

const chrome = process.env.CHROME
  ?? join(homedir(), '.cache/ms-playwright/chromium_headless_shell-1259/chrome-headless-shell-linux64/chrome-headless-shell');
const browser = await chromium.launch({ executablePath: chrome });

async function pageFor(mode) {
  const ctx = await browser.newContext({
    viewport: { width: 1440, height: 1000 },
    colorScheme: 'dark',
    acceptDownloads: true,
  });
  const page = await ctx.newPage();
  await page.addInitScript((m) => {
    localStorage.setItem('fnp_mode_v1', m);
    localStorage.setItem('fnp_wizard_done_v1', '1');
  }, mode);
  return { ctx, page };
}

const shots = [
  ['01-simple-home', '/simple/home', 'simple'],
  ['02-advanced-overview', '/advanced', 'advanced'],
  ['03-link-diagnostics', '/advanced/link', 'advanced'],
  ['04-channels', '/advanced/channels', 'advanced'],
  ['05-retry-queue', '/advanced/reroute', 'advanced'],
  ['06-backup', '/advanced/system', 'advanced'],
];
for (const [name, path, mode] of shots) {
  const { ctx, page } = await pageFor(mode);
  await page.goto(base + path, { waitUntil: 'networkidle' });
  await page.waitForTimeout(900);
  await page.screenshot({ path: join(out, name + '.png'), fullPage: true });
  console.log('shot', name);
  await ctx.close();
}

// ---- UI interactions against live state ----
{
  const { ctx, page } = await pageFor('advanced');
  await page.goto(base + '/advanced/reroute', { waitUntil: 'networkidle' });
  await page.waitForTimeout(700);
  await page.getByRole('button', { name: '立即重试' }).first().click();
  await page.waitForTimeout(1200);
  r = await api('GET', '/api/v1/delivery/retry-queue');
  check('ui queue retry drains one', r.json?.total === 1, `total=${r.json?.total}`);
  await page.reload({ waitUntil: 'networkidle' });
  await page.waitForTimeout(700);
  await page.getByRole('button', { name: '取消', exact: true }).first().click();
  await page.waitForTimeout(300);
  await page.getByRole('button', { name: '确认' }).click();
  await page.waitForTimeout(800);
  r = await api('GET', '/api/v1/delivery/retry-queue');
  check('ui queue cancel drains rest', r.json?.total === 0, `total=${r.json?.total}`);
  await ctx.close();
}
{
  const { ctx, page } = await pageFor('advanced');
  await page.goto(base + '/advanced/system', { waitUntil: 'networkidle' });
  await page.waitForTimeout(700);
  const before = (await api('GET', '/api/v1/backup')).json.backups.length;
  await page.getByRole('button', { name: '立即备份' }).click();
  await page.waitForTimeout(1000);
  const after = (await api('GET', '/api/v1/backup')).json.backups.length;
  check('ui backup create', after === before + 1, `${before} -> ${after}`);
  // Encrypted export download.
  const downloadP = page.waitForEvent('download', { timeout: 8000 }).catch(() => null);
  await page.getByRole('button', { name: '加密导出（跨机迁移单项）' }).first().click();
  await page.waitForTimeout(400);
  const inputs = page.locator('.modal input[type=password]');
  await inputs.nth(0).fill('correct horse battery');
  await inputs.nth(1).fill('correct horse battery');
  await page.locator('.modal').getByRole('button', { name: '加密导出', exact: true }).click();
  const dl = await downloadP;
  check('ui encrypted export download', !!dl, dl ? dl.suggestedFilename() : 'no download');
  // Restore first backup via confirm dialog.
  await page.reload({ waitUntil: 'networkidle' });
  await page.waitForTimeout(700);
  await page.getByRole('button', { name: '恢复', exact: true }).first().click();
  await page.waitForTimeout(400);
  const confirm = page.locator('.modal').getByRole('button', { name: /确认|恢复/ }).last();
  await confirm.click();
  await page.waitForTimeout(1200);
  r = await api('GET', '/api/v1/healthz');
  check('ui backup restore, service healthy', r.status === 200);
  await ctx.close();
}
{
  // Five-channel save through the advanced channels page (Matrix).
  const { ctx, page } = await pageFor('advanced');
  await page.goto(base + '/advanced/channels', { waitUntil: 'networkidle' });
  await page.waitForTimeout(700);
  const card = page.locator('.card', { has: page.locator('h2', { hasText: 'Matrix' }) }).first();
  await card.scrollIntoViewIfNeeded();
  await card.getByRole('button', { name: '编辑' }).click();
  await page.waitForTimeout(400);
  await card.getByRole('button', { name: '保存' }).click();
  await page.waitForTimeout(1000);
  r = await api('GET', '/api/v1/channels');
  const matrix = r.json.channels.find((c) => c.provider === 'matrix');
  check('ui matrix channel save', matrix?.profiles?.length === 1 && matrix.supported === true,
    JSON.stringify(matrix));
  await ctx.close();
}

await browser.close();
console.log('done ->', out);
