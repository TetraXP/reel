// Optional workstation adapter. Public preview files never supply a Worker name or command.
import { execFile, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { constants } from 'node:fs';
import { mkdir, mkdtemp, open, readFile, rename, rm, writeFile } from 'node:fs/promises';
import { homedir, tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { promisify } from 'node:util';

const execute = promisify(execFile);
const uuid = /^[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}$/;
const digest = data => createHash('sha256').update(data).digest('hex');
const home = homedir();
const configPath = join(home, '.config/reel/production.json');
const run = async (bin, args, cwd, extra = {}) => {
  const { stdout } = await execute(bin, args, {
    cwd, timeout: 65000, maxBuffer: 8388608,
    env: { HOME: home, PATH: process.env.PATH, WRANGLER_SEND_METRICS: 'false',
      CI: 'true', ...extra }
  });
  return stdout;
};

function check(condition, message) {
  if (!condition) throw new Error(message);
}

export function deployment(list) {
  check(Array.isArray(list) && list.every(item => Number.isFinite(Date.parse(item.created_on))),
    'Unreadable deployment history');
  const latest = list.toSorted((a, b) => Date.parse(b.created_on) - Date.parse(a.created_on))[0];
  check(latest && uuid.test(latest.id) && Number.isFinite(Date.parse(latest.created_on)),
    'Unreadable deployment');
  const [version] = latest.versions;
  check(latest.versions.length === 1 && version.percentage === 100 && uuid.test(version.version_id),
    'Split or unknown traffic. Use the provider console.');
  return { deployment: latest.id, version: version.version_id, date: latest.created_on };
}

export function identity(release) {
  const { commit, buildId, deployedAt, environment } = release;
  check(environment === 'production' && /^[0-9a-f]{40}$/.test(commit) &&
    typeof buildId === 'string' && /^[a-zA-Z0-9._-]{1,160}$/.test(buildId) &&
    Number.isFinite(Date.parse(deployedAt)), 'Invalid production marker');
  return { commit, buildId, deployedAt, environment };
}
const equal = (a, b) => JSON.stringify(a) === JSON.stringify(b);

async function marker(site) {
  const response = await fetch(site.origin + site.marker + '?reel=' + Date.now(), {
    redirect: 'error', signal: AbortSignal.timeout(9000),
    headers: { 'Cache-Control': 'no-cache' }
  });
  check(response.ok && response.headers.get('content-type')?.includes('application/json'),
    'Production marker unavailable');
  return identity((await response.json()).release);
}

// Keep raw DOM text, exception messages and request URLs out of diagnostic reports.
export function findingsFor(now, previous = {}) {
  const findings = [];
  const add = (code, message, severity = 'error') => findings.push({ code, message, severity });
  if (now.missingStyles) add('stylesheet', 'A stylesheet failed to load.');
  if (now.missingScripts) add('script', 'A script failed to load.');
  if (now.missingAssets) add('media', 'An image or font failed to load.', 'warning');
  if (now.scriptErrors) add('javascript', 'The page threw an uncaught JavaScript error.');
  if (now.blank) add('blank', 'No visible page content on desktop or phone.');
  if (previous.styles > 0 && !now.styles && !now.missingStyles) {
    add('unstyled', 'The page no longer has any stylesheets.', 'warning');
  }
  for (const [key, viewport] of [['desktopOverflow', 'desktop'], ['mobileOverflow', 'phone']]) {
    if (now[key] > 24 && now[key] > (previous[key] ?? 0) + 16) {
      add(key, 'Content extends ' + now[key] + ' px beyond the ' + viewport + ' viewport.', 'warning');
    }
  }
  // Single-load timings vary. Require both an absolute and relative increase.
  if (previous.loadMs > 0 && now.loadMs > Math.max(3000, 2 * previous.loadMs, previous.loadMs + 2000)) {
    const seconds = n => (n / 1000).toFixed(1) + ' s';
    add('load', 'Page load rose from ' + seconds(previous.loadMs) + ' to ' + seconds(now.loadMs) + '.', 'warning');
  }
  if (previous.transferBytes > 0 && now.transferBytes > Math.max(previous.transferBytes + 262144, 1.5 * previous.transferBytes)) {
    const delta = Math.round((now.transferBytes - previous.transferBytes) / 1024);
    add('transfer', 'Initial transfer grew by ' + delta + ' KiB.', 'warning');
  }
  if (previous.layoutShift >= 0 && now.layoutShift > Math.max(0.25, previous.layoutShift + 0.15)) {
    add('shift', 'The layout shifted more during loading.', 'warning');
  }
  return findings;
}

function measure() {
  const root = document.documentElement;
  const [nav] = performance.getEntriesByType('navigation');
  const resources = performance.getEntriesByType('resource');
  const visual = document.querySelectorAll('img, svg, canvas, video, [role=img]');
  const visible = [...visual].some(el => el.clientWidth && el.clientHeight && el.checkVisibility({ opacityProperty: true }));
  return {
    loadMs: Math.round(nav.loadEventEnd),
    transferBytes: resources.reduce((sum, r) => sum + r.transferSize, nav.transferSize),
    layoutShift: Math.round(window.__reelShift * 1000) / 1000,
    styles: document.styleSheets.length,
    overflow: Math.max(0, root.scrollWidth - root.clientWidth),
    blank: !visible && !document.body?.innerText.trim() && getComputedStyle(root).backgroundImage === 'none' &&
      (!document.body || getComputedStyle(document.body).backgroundImage === 'none')
  };
}

function usableAsset(data) {
  return data.length > 0 && !/^\s*(?:<|$)/.test(data.toString());
}

export async function capture(site, folder, release, config, previous) {
  const { chromium } = await import(pathToFileURL(config.playwright));
  const browser = await chromium.launch({ executablePath: config.chromium,
    env: { HOME: home, PATH: process.env.PATH }, args: ['--mute-audio'] });
  const seen = new Map();
  const outstanding = new Set();
  let bytes = 0;
  let scriptErrors = 0;
  const pending = new Set();
  const allowed = new WeakSet();
  const failed = new Map();
  const critical = {};
  const fail = req => failed.set(req.url(), req.resourceType());
  const track = async (response) => {
    const req = response.request();
    if (!allowed.has(req)) return;
    const url = new URL(response.url());
    const kind = req.resourceType();
    const required = kind === 'stylesheet' || kind === 'script';
    const path = url.pathname === '/' ? 'index.html' : decodeURIComponent(url.pathname.slice(1));
    if (url.origin !== site.origin || !path || /[\\?#\x00-\x1f]/.test(path) ||
        path.split('/').some(p => !p || p.startsWith('.')) || path === 'release.json') {
      if (required) fail(req);
      return;
    }
    if (!response.ok()) {
      if (required || response.status() >= 400) fail(req);
      return;
    }
    if (!required && seen.has(path)) return;
    const data = await response.body();
    const type = response.headers()['content-type'] ?? '';
    if ((kind === 'stylesheet' && !/^text\/css\b/i.test(type)) ||
        (kind === 'script' && !/javascript|ecmascript/i.test(type))) {
      fail(req);
      return;
    }
    if (data.length > 12 * 1024 ** 2 || (required && !usableAsset(data))) {
      if (required) fail(req);
      return;
    }
    // The archive has one object per pathname. Query variants may share that
    // file only when every response has identical bytes.
    const hash = required ? digest(data) : null;
    if (seen.has(path)) {
      if (required && seen.get(path) !== hash) return fail(req);
    } else {
      if (bytes + data.length > 64 * 1024 ** 2) {
        if (required) fail(req);
        return;
      }
      seen.set(path, hash);
      bytes += data.length;
      await mkdir(dirname(join(folder, path)), { recursive: true });
      await writeFile(join(folder, path), data, { flag: 'wx' });
    }
    if (required) critical[url.pathname + url.search] = hash;
  };
  try {
    const context = await browser.newContext({ serviceWorkers: 'block', viewport: { width: 1440, height: 900 } });
    const page = await context.newPage();
    // Sample layout shifts before resizing so the phone check does not affect this metric.
    await page.addInitScript(() => {
      window.__reelShift = 0;
      new PerformanceObserver(list => {
        for (const entry of list.getEntries()) {
          if (!entry.hadRecentInput) window.__reelShift += entry.value;
        }
      }).observe({ type: 'layout-shift', buffered: true });
    });
    await context.route('**/*', route => {
      const req = route.request(), u = new URL(req.url());
      const permitted = req.method() === 'GET' && u.origin === site.origin &&
        !/^\/(api|cdn-cgi|admin|_next\/image)(\/|$)/.test(u.pathname) &&
        (req.resourceType() === 'document' ? u.pathname === '/' && req.frame() === page.mainFrame()
          : ['script', 'stylesheet', 'image', 'font'].includes(req.resourceType()));
      if (!permitted) return route.abort();
      allowed.add(req);
      if (['stylesheet', 'script'].includes(req.resourceType())) outstanding.add(req);
      return route.continue();
    });
    page.on('pageerror', error => {
      if (!/failed to fetch|networkerror|load failed|failed to load module|aborterror/i.test(error.message)) {
        scriptErrors++;
      }
    });
    page.on('requestfailed', req => {
      if (outstanding.delete(req) || (allowed.has(req) && req.failure()?.errorText !== 'net::ERR_ABORTED')) fail(req);
    });
    page.on('response', response => {
      const p = track(response).catch(() => fail(response.request()));
      pending.add(p);
      p.finally(() => {
        outstanding.delete(response.request());
        pending.delete(p);
      });
    });
    const response = await page.goto(site.origin + '/', { waitUntil: 'commit', timeout: 35000 });
    check(response?.status() === 200 && new URL(page.url()).origin === site.origin,
      'Homepage unavailable');
    try {
      await page.waitForLoadState('load', { timeout: 15000 });
    } catch (error) {
      if (error.name !== 'TimeoutError') throw error;
      for (const req of outstanding) fail(req);
      await page.evaluate(() => window.stop());
    }
    await page.waitForTimeout(900);
    const desktop = await page.evaluate(measure);
    await page.setViewportSize({ width: 390, height: 844 });
    await page.waitForTimeout(550);
    const phone = await page.evaluate(measure);
    page.removeAllListeners('response');
    for (const req of outstanding) fail(req);
    // Close the page to settle responses whose headers arrived but body stalled.
    await page.close();
    await Promise.all(pending);
    const html = await readFile(join(folder, 'index.html'), 'utf8');
    check(!site.next || html.includes('dpl=' + release.buildId),
      'Homepage and marker do not match');
    await writeFile(join(folder, 'release.json'), JSON.stringify({ release }), { flag: 'wx' });
    const failures = [...failed.values()];
    const missing = failures.filter(kind => ['stylesheet', 'script', 'document'].includes(kind));
    const metrics = {
      loadMs: desktop.loadMs, transferBytes: desktop.transferBytes, layoutShift: desktop.layoutShift,
      desktopOverflow: desktop.overflow, mobileOverflow: phone.overflow, styles: desktop.styles,
      blank: Number(desktop.blank || phone.blank), scriptErrors,
      missingStyles: missing.filter(kind => kind === 'stylesheet').length,
      missingScripts: missing.filter(kind => kind === 'script').length,
      missingAssets: failures.length - missing.length
    };
    return { critical, missing: missing.slice(0, 10), metrics, findings: findingsFor(metrics, previous) };
  } finally {
    await browser.close();
  }
}

// Check the same-origin styles and entry scripts again after traffic moves.
async function assets(site, target) {
  const queue = Object.entries(target.critical);
  check(queue.length && !target.missing.length, 'Incomplete preview');
  await Promise.all(Array.from({ length: 5 }, async () => {
    while (queue.length) {
      const [path, hash] = queue.pop();
      const url = new URL(path, site.origin);
      check(url.origin === site.origin && url.protocol === 'https:', 'Invalid asset');
      const r = await fetch(url, { redirect: 'error', signal: AbortSignal.timeout(9000) });
      check(r.ok, 'Missing public asset');
      const data = Buffer.from(await r.arrayBuffer());
      check(usableAsset(data) && digest(data) === hash, 'Changed public asset');
    }
  }));
}

// A successful marker check establishes identity even when asset checks fail.
// Keep capture-time findings intact while allowing a subsequent repair to clear drift.
async function refreshLiveAssets(site, entry) {
  const findings = (entry.findings ?? []).filter(f => f.code !== 'asset-drift');
  if (!entry.missing.length && Object.keys(entry.critical).length) {
    try {
      await assets(site, entry);
    } catch {
      findings.push({ code: 'asset-drift', severity: 'error',
        message: 'A live stylesheet or script is missing, changed or unavailable.' });
    }
  }
  entry.findings = findings;
}

export function validateRollback(history, request, active, current, releases) {
  const target = history.entries.find(e => e.id === request.id);
  const live = history.entries.find(e => e.id === request.expected);
  check(target && live && target.version !== live.version &&
    uuid.test(target.version) && request.expected === history.live &&
    history.deployment === request.deployment && active.deployment === request.deployment &&
    live.version === active.version && equal(live.release, current), 'Deployment changed. Refresh Reel.');
  check(!target.missing.length && Object.keys(target.critical).length &&
    !target.findings?.some(f => f.severity === 'error'), 'Incomplete preview');
  for (const item of [live, target]) {
    check(releases.some(r => r.site === history.host && r.hash === item.hash && r.id === item.id &&
      r.live === (item === live)), 'Local release changed. Sync Reel.');
  }
  return target;
}

export function rollbackBody(version) {
  check(uuid.test(version), 'Invalid target version');
  return { strategy: 'percentage', versions: [{ version_id: version, percentage: 100 }],
    annotations: { 'workers/message': 'Reel rollback' } };
}

export async function rollback(history, request, ops) {
  const releases = await ops.list();
  await ops.verify(request.id);
  const current = await ops.marker();
  const target = validateRollback(history, request, await ops.active(), current, releases);
  // The provider mutation is intentionally never retried.
  await ops.publish(target.version);
  await ops.confirm(target);
  await ops.restore(target.id);
  return target;
}

// Propagation can lag a successful deployment. Retry only public reads.
export async function waitForMarker(read, expected, pause = ms => new Promise(resolve => setTimeout(resolve, ms))) {
  for (const delay of [0, 500, 1000, 2000, 4000, 6000]) {
    if (delay) await pause(delay);
    try {
      if (equal(await read(), expected)) return;
    } catch {
      // The edge can return an error during the transition.
    }
  }
  throw new Error('Production has not settled');
}

export async function connect(config, host) {
  const spec = config.sites[host];
  check(Object.hasOwn(config.sites, host) && /^[a-z0-9.-]+$/.test(host) &&
    /^[a-z0-9-]+$/.test(spec.worker) && /^\/[a-z.\/]+$/.test(spec.marker),
    'Invalid configuration');
  const site = { ...spec, origin: 'https://' + host };
  const root = config.root;
  const dir = join(root, 'cloudflare');
  await mkdir(dir, { recursive: true, mode: 0o700 });
  const file = join(dir, host + '.json');
  let history;
  try {
    history = JSON.parse(await readFile(file, 'utf8'));
    check(history.host === host && history.worker === site.worker, 'Worker configuration changed');
  } catch (err) {
    if (err.code !== 'ENOENT') throw err;
    history = { host, worker: site.worker, entries: [] };
  }
  const write = async () => {
    await writeFile(file + '.tmp', JSON.stringify(history), { mode: 0o600 });
    await rename(file + '.tmp', file);
  };
  const reel = (...args) => run(config.reel, args.map(String), dir, { REEL_HOME: root, REEL_CAPTURE: '1' });
  // Resolve Wrangler's credentials in memory. One direct request avoids a CLI
  // confirmation default ever forcing a rollback across changed secrets.
  let token;
  const cloudflare = async (version) => {
    token ??= JSON.parse(await run(config.wrangler, ['auth', 'token', '--json'], dir)).token;
    check(typeof token === 'string' && token.length > 0, 'Sign in with Wrangler');
    const endpoint = 'https://api.cloudflare.com/client/v4/accounts/' + config.account +
      '/workers/scripts/' + site.worker + '/deployments';
    const options = { headers: { Authorization: 'Bearer ' + token, 'Content-Type': 'application/json' },
      redirect: 'error', signal: AbortSignal.timeout(15000) };
    if (version !== undefined) {
      options.method = 'POST';
      options.body = JSON.stringify(rollbackBody(version));
    }
    const response = await fetch(endpoint, options);
    const data = await response.json();
    check(response.ok && data.success, 'Provider rejected the operation');
    return data.result;
  };
  const active = async () => deployment((await cloudflare()).deployments);
  const list = async () => JSON.parse(await reel('list', '--json')).releases;
  const probe = async release => {
    const f = join(dir, host + '.probe');
    await writeFile(f, JSON.stringify({ sites: [{ name: 'live', origin: site.origin,
      paths: [site.marker], content_type: 'application/json', build_field: 'release.buildId' }] }));
    await run(config.rollcheck, ['-config', f, '-expect', 'live=' + release.buildId,
      '-attempts', '3', '-timeout', '25s', '-json'], dir);
  };
  const sync = async (force) => {
    const release = await marker(site);
    const releases = await list();
    history.entries = history.entries.filter(e => releases.some(r =>
      r.id === e.id && r.site === host && r.hash === e.hash));
    const prev = history.entries.find(e => e.id === history.live);
    const isLive = id => releases.some(r => r.id === id && r.live);
    if (!force && !history.error && prev && isLive(prev.id) && equal(prev.release, release) &&
        Date.now() - history.checked < 1800000) return;
    const before = await active();
    let entry = history.entries.find(e => e.version === before.version);
    if (!entry) {
      // An earlier marker can remain cached briefly after promotion.
      check(!history.entries.some(e => equal(e.release, release)) &&
        Math.abs(Date.parse(before.date) - Date.parse(release.deployedAt)) < 3600000,
        'Waiting for release metadata');
      const folder = await mkdtemp(join(tmpdir(), 'reel-capture-'));
      try {
        const report = await capture(site, folder, release, config, prev?.metrics);
        await probe(release);
        check(equal(await marker(site), release) && (await active()).deployment === before.deployment,
          'Deployment changed during capture');
        await reel('save', folder, '--site', host, '--label', release.commit.slice(0, 8) + ' · ' + before.version.slice(0, 8));
        const saved = (await list()).find(r => r.site === host && r.live);
        check(saved?.label.endsWith(before.version.slice(0, 8)), 'Snapshot changed');
        entry = { id: saved.id, hash: saved.hash, version: before.version, release, ...report };
        history.entries.push(entry);
      } finally {
        await rm(folder, { recursive: true, force: true });
      }
    } else {
      check(equal(entry.release, release), 'Waiting for production to settle');
      if (force || history.error || history.deployment !== before.deployment || !isLive(entry.id)) {
        await probe(entry.release);
        await refreshLiveAssets(site, entry);
        check((await active()).deployment === before.deployment, 'Deployment changed');
      }
      if (!isLive(entry.id)) await reel('restore', entry.id);
    }
    history.live = entry.id;
    history.deployment = before.deployment;
    history.checked = Date.now();
    delete history.error;
    await write();
    return Array.isArray(entry.findings) ? entry.findings.length : 0;
  };
  const restore = async request => {
    check(!history.error, 'Sync production first');
    let confirmed;
    const target = await rollback(history, request, {
      active, marker: () => marker(site), list, verify: id => reel('verify', id),
      publish: version => cloudflare(version),
      confirm: async target => {
        await waitForMarker(() => marker(site), target.release);
        await probe(target.release);
        check(equal(await marker(site), target.release), 'Production has not settled');
        await assets(site, target);
        confirmed = await active();
        check(confirmed.version === target.version, 'Provider version changed');
      },
      restore: id => reel('restore', id)
    });
    history.live = target.id;
    history.deployment = confirmed.deployment;
    history.checked = Date.now();
    await write();
  };
  return { sync, restore, failed: async () => { history.error = true; await write(); } };
}

// Inherit an open read-only file description. The lock survives the flock subprocess,
// then releases on close without triggering a new PathChanged event.
export async function withLock(file, work) {
  await mkdir(dirname(file), { recursive: true, mode: 0o700 });
  const fd = await open(file, constants.O_RDONLY | constants.O_CREAT | constants.O_NOFOLLOW | constants.O_NONBLOCK, 0o600);
  try {
    check((await fd.stat()).isFile(), 'Expected a regular lock file');
    const result = spawnSync('/usr/bin/flock', ['-n', '0'], { stdio: [fd.fd, 'ignore', 'ignore'] });
    check(result.status === 0, 'Another deployment is in progress.');
    return await work();
  } finally {
    await fd.close();
  }
}

async function main(args) {
  process.umask(0o077);
  const config = JSON.parse(await readFile(configPath, 'utf8'));
  const [action, host, id, expected, deployment] = args;
  check(config.root === process.env.REEL_HOME && /^[a-f0-9]{32}$/.test(config.account),
    'Incorrect Reel data directory or Cloudflare account');
  check(action === 'rollback' ? args.length === 5 : ['sync', 'poll'].includes(action) && args.length <= 2,
    'Unknown action');
  for (const name of host ? [host] : Object.keys(config.sites)) {
    check(Object.hasOwn(config.sites, name), 'Unknown site');
    const shared = config.sites[name].lock;
    check(/^[a-z0-9][a-z0-9.-]*$/i.test(shared ?? name), 'Invalid lock name');
    const lock = shared == null ? join(config.root, 'locks', name + '.lock')
      : join(config.lockDirectory || join(home, '.cache/reel'), shared + '.lock');
    try {
      const count = await withLock(lock, async () => {
        const client = await connect(config, name);
        try {
          if (action === 'rollback') {
            await client.restore({ id: Number(id), expected: Number(expected), deployment });
          } else {
            return await client.sync(action === 'sync');
          }
        } catch (error) {
          await client.failed();
          throw error;
        }
      });
      if (action === 'poll') {
        if (count) console.log('reel-issues ' + name + ' ' + count);
      } else {
        console.log(name + (count ? ' · ' + count + (count === 1 ? ' issue' : ' issues') : ' verified'));
      }
    } catch (error) {
      // Never pass command output, authentication details or browser URLs to the UI.
      const safe = error.constructor === Error && !error.code && !error.cmd &&
        /^[a-zA-Z .]{1,80}$/.test(error.message);
      console.error(name + ': ' + (safe ? error.message : 'Could not verify the release. Check Wrangler and the live site.'));
      process.exitCode = 1;
    }
  }
}

if (process.argv[1] && resolve(process.argv[1]) === import.meta.filename) {
  main(process.argv.slice(2)).catch(() => {
    console.error('Check the Reel production integration configuration.');
    process.exitCode = 1;
  });
}
