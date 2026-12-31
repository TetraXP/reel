import test from 'node:test';
import assert from 'node:assert/strict';
import { createHash, randomUUID } from 'node:crypto';
import { mkdir, mkdtemp, readFile, rm, stat, symlink, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { capture, connect, deployment, findingsFor, identity, rollback, rollbackBody, waitForMarker, withLock } from './cloudflare.mjs';

const marker = id => ({
  commit: 'f'.repeat(40), buildId: 'build' + id,
  deployedAt: '2026-01-01T00:00:00Z', environment: 'production'
});
const entry = id => ({
  id, hash: 'hash' + id, version: randomUUID(), release: marker(id),
  critical: { '/site.css': 'digest' }, missing: []
});

function fixture() {
  const target = entry(1), current = entry(2);
  const history = { host: 'site.example', entries: [target, current], live: 2, deployment: randomUUID() };
  const request = { id: 1, expected: 2, deployment: history.deployment };
  const calls = [];
  const releases = history.entries.map(({ id, hash }) => ({ id, hash, site: history.host, live: id === 2 }));
  const ops = {
    list: async () => releases,
    marker: async () => current.release,
    active: async () => ({ version: current.version, deployment: history.deployment }),
    verify: async id => calls.push(['verify', id]),
    publish: async version => calls.push(['publish', version]),
    confirm: async record => calls.push(['confirm', record.version]),
    restore: async id => calls.push(['restore', id])
  };
  return { calls, history, request, ops, target, releases, run: () => rollback(history, request, ops) };
}

test('use the newest full deployment independent of list order', () => {
  const current = { id: randomUUID(), created_on: '2026-01-02T00:00:00Z',
    versions: [{ version_id: randomUUID(), percentage: 100 }] };
  const old = { ...current, id: randomUUID(), created_on: '2026-01-01T00:00:00Z' };
  assert.equal(deployment([current, old]).deployment, current.id);
  assert.equal(deployment([old, current]).deployment, current.id);
  assert.throws(() => deployment([]));
  assert.throws(() => deployment([{ ...current, versions: [...current.versions, ...old.versions] }]));
  current.versions[0].percentage = 50;
  assert.throws(() => deployment([current]));
});

test('only accept complete production markers', () => {
  assert.deepEqual(identity(marker(1)), marker(1));
  for (const field of ['commit','deployedAt','buildId','environment']) {
    assert.throws(() => identity({ ...marker(1), [field]: 'bad!' }));
  }
});

test('rollback uses the provider version and only changes local live after confirmation', async () => {
  const f = fixture();
  await f.run();
  assert.deepEqual(f.calls, [['verify', 1], ['publish', f.target.version],
    ['confirm', f.target.version], ['restore', 1]]);
});

for (const [name, change] of Object.entries({
  'another deployment': f => f.request.deployment = randomUUID(),
  'another active version': f => f.ops.active = async () => ({ version: randomUUID(), deployment: f.history.deployment }),
  'stale marker': f => f.ops.marker = async () => marker(3),
  'missing file': f => f.target.missing.push('gallery.css'),
  'script error': f => f.target.findings = [{ severity: 'error', code: 'javascript' }],
  'wrong site': f => f.releases[0].site = 'other.example',
  'modified snapshot': f => f.releases[0].hash = 'different',
  'local demo': f => f.request.id = 42,
  'unreadable object': f => f.ops.verify = async () => { throw Error('corrupt'); }
})) {
  test('block a write on ' + name, async () => {
    const f = fixture();
    change(f);
    await assert.rejects(f.run());
    assert.ok(!f.calls.some(([op]) => op === 'publish'));
  });
}

for (const stage of ['publish', 'confirm']) {
  test('never retry or report success when ' + stage + ' fails', async () => {
    const f = fixture();
    f.ops[stage] = async () => { f.calls.push([stage]); throw Error('uncertain'); };
    await assert.rejects(f.run());
    assert.equal(f.calls.filter(([op]) => op === 'publish').length, 1);
    assert.ok(!f.calls.some(([op]) => op === 'restore'));
  });
}

test('deployment lock spans the full action and releases on failure', async () => {
  const file = import.meta.filename;
  await assert.rejects(withLock(file, async () => {
    await assert.rejects(withLock(file, () => {}), /in progress/);
    throw Error('cancelled');
  }), /cancelled/);
  await withLock(file, () => {});
});

test('only deploy the chosen existing version with no force or secrets override', () => {
  const id = randomUUID();
  assert.deepEqual(rollbackBody(id), { strategy: 'percentage',
    versions: [{ version_id: id, percentage: 100 }], annotations: { 'workers/message': 'Reel rollback' } });
  assert.throws(() => rollbackBody('local'));
});

test('lock initialization works in a fresh directory and refuses links', async t => {
  const root = await mkdtemp(join(tmpdir(), 'reel-lock-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const file = join(root, 'locks', 'example.com.lock');
  await withLock(file, () => {});
  assert.equal((await stat(file)).mode & 0o777, 0o600);
  await symlink(file, file + '.link');
  await assert.rejects(withLock(file + '.link', () => {}));
});

test('only report material timing, transfer and layout regressions', () => {
  const baseline = { loadMs: 1000, transferBytes: 700000, layoutShift: 0.1, styles: 5, mobileOverflow: 35 };
  assert.deepEqual(findingsFor(baseline, baseline), []);
  assert.deepEqual(findingsFor({ ...baseline, loadMs: 2700, transferBytes: 920000, layoutShift: 0.2 }, baseline), []);
  const current = { ...baseline, loadMs: 3800, transferBytes: 1100000, layoutShift: 0.4, mobileOverflow: 120 };
  const result = findingsFor(current, baseline);
  assert.deepEqual(result.map(f => f.code), ['mobileOverflow', 'load', 'transfer', 'shift']);
  assert.ok(result.every(f => f.severity === 'warning'));
  assert.deepEqual(findingsFor(current).map(f => f.code), ['mobileOverflow']);
  assert.deepEqual(findingsFor({ blank: 1 })[0].severity, 'error');
});

test('allow recovery from a broken live capture to a healthy version', async () => {
  const f = fixture();
  f.history.entries[1].findings = findingsFor({ missingStyles: 1 });
  f.history.entries[1].missing = ['stylesheet'];
  await f.run();
  assert.equal(f.calls.filter(([op]) => op === 'publish').length, 1);
});

const browser = { chromium: process.env.REEL_CHROMIUM, playwright: process.env.REEL_PLAYWRIGHT };
test('capture the broken page, restrict requests and keep findings free of private details', {
  skip: !(browser.chromium && browser.playwright)
}, async t => {
  const root = await mkdtemp(join(tmpdir(), 'reel-public-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  let broken = false;
  const routes = new Set();
  const server = createServer((req, res) => {
    routes.add(req.url);
    if (req.url === '/') {
      res.writeHead(200, { 'Content-Type': 'text/html' });
      res.end('<!doctype html><link rel="stylesheet" href="/style.css"><h1>Fixture</h1>' +
        '<script>fetch("/api/private");fetch("https://blocked.invalid")</script>' +
        '<script src="/app.js"></script>' +
        (broken ? '<script src="/bad.js?token=private"></script><img src="/missing.jpg">' : ''));
    } else if (req.url === '/style.css' && !broken) {
      res.writeHead(200, { 'Content-Type': 'text/css' });
      res.end('h1 {color: navy}');
    } else if (req.url === '/app.js') {
      res.writeHead(200, { 'Content-Type': 'text/javascript' });
      res.end(broken ? 'document.body.style.width="700px";throw Error("private exception")' : 'void 0;');
    } else if (req.url.startsWith('/bad.js')) {
      req.socket.destroy();
    } else {
      res.writeHead(404).end();
    }
  });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  t.after(() => server.close());
  const site = { origin: 'http://127.0.0.1:' + server.address().port };
  const healthy = await capture(site, join(root, 'before'), marker(1), browser);
  assert.deepEqual(healthy.findings, []);
  assert.ok(healthy.metrics.transferBytes > 0);
  assert.ok(healthy.metrics.loadMs > 0);
  assert.equal(Object.keys(healthy.critical).length, 2);
  broken = true;
  const report = await capture(site, join(root, 'after'), marker(2), browser, healthy.metrics);
  assert.match(await readFile(join(root, 'after/index.html'), 'utf8'), /Fixture/);
  assert.equal(routes.has('/api/private'), false);
  assert.equal(report.metrics.scriptErrors, 1);
  assert.equal(report.metrics.missingStyles, 1);
  assert.equal(report.metrics.missingScripts, 1);
  assert.equal(report.metrics.missingAssets, 1);
  assert.ok(report.metrics.mobileOverflow > 100);
  assert.deepEqual(report.findings.map(f => f.code), ['stylesheet', 'script', 'media', 'javascript', 'mobileOverflow']);
  assert.doesNotMatch(JSON.stringify(report), /private|token|exception|127\.0\.0\.1/);
});

test('forced sync tracks asset damage independently of release identity and clears it on repair', async t => {
  const root = await mkdtemp(join(tmpdir(), 'reel-drift-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const f = fixture();
  const live = f.history.entries[1];
  live.critical['/site.css'] = createHash('sha256').update('body {}').digest('hex');
  live.findings = [{ code: 'load', severity: 'warning', message: 'Existing warning' }];
  const { host } = f.history;
  const worker = 'demo';
  const config = { root, sites: { [host]: { worker, marker: '/release.json' } } };
  const dir = join(root, 'cloudflare');
  await mkdir(dir);
  const file = join(dir, host + '.json');
  await writeFile(file, JSON.stringify({ ...f.history, worker }));
  for (const [tool, response] of Object.entries({
    reel: { releases: f.releases }, rollcheck: {}, wrangler: { token: 'fixture' }
  })) {
    config[tool] = join(root, tool);
    await writeFile(config[tool], "#!/bin/sh\nprintf '%s' '" + JSON.stringify(response) + "'\n", { mode: 0o700 });
  }
  let css;
  const routes = [];
  t.mock.method(globalThis, 'fetch', async (url, options) => {
    assert.notEqual(options.method, 'POST');
    const path = new URL(url).pathname;
    routes.push(path);
    if (path === '/release.json') return Response.json({ release: live.release });
    if (path === '/site.css') return css();
    if (path.endsWith('/deployments')) return Response.json({ success: true, result: { deployments: [{
      id: f.history.deployment, created_on: live.release.deployedAt,
      versions: [{ version_id: live.version, percentage: 100 }]
    }] } });
    assert.fail('Unexpected provider call');
  });
  async function checkAssets(response) {
    css = response;
    const client = await connect(config, host);
    const count = await client.sync(true);
    const snapshot = JSON.parse(await readFile(file, 'utf8'));
    assert.equal(count, snapshot.entries[1].findings.length);
    assert.equal(await client.sync(false), undefined, 'unchanged polling does not repeat alerts');
    assert.equal(snapshot.error, undefined);
    assert.equal(snapshot.live, 2);
    assert.equal(snapshot.deployment, f.history.deployment);
    return snapshot.entries[1];
  }
  for (const bad of [() => new Response('', { status: 404 }), () => new Response('changed'), () => new Response('')]) {
    const result = await checkAssets(bad);
    assert.deepEqual(result.findings.map(r => r.code), ['load', 'asset-drift']);
    const from = fixture();
    from.history.entries[1].findings = result.findings;
    await from.run();
    const to = fixture();
    to.target.findings = result.findings;
    await assert.rejects(to.run(), /Incomplete preview/);
    assert.ok(!to.calls.some(([op]) => op === 'publish'));
  }
  const repaired = await checkAssets(() => new Response('body {}'));
  assert.deepEqual(repaired.findings, live.findings);
  assert.equal(routes.filter(r => r === '/site.css').length, 4);
});

test('reject empty, conflicting and unresolved critical assets in the captured release', {
  skip: !(browser.chromium && browser.playwright), timeout: 15000
}, async t => {
  const root = await mkdtemp(join(tmpdir(), 'reel-critical-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const server = createServer((req, res) => {
    const url = new URL(req.url, 'http://localhost');
    if (url.pathname === '/') {
      res.writeHead(200, { 'Content-Type': 'text/html' });
      res.end('<!doctype html><h1>Fixture</h1>' +
        '<link rel="stylesheet" href="/empty.css"><script src="/empty.js"></script>' +
        '<script src="/app.js?a"></script><script src="/app.js?b"></script>' +
        '<link rel="stylesheet" href="/style.css?a"><link rel="stylesheet" href="/style.css?b">' +
        '<script>onload = () => setTimeout(() => {for (const name of ["delayed","stalled"]) {' +
        'const s = document.createElement("script");s.src="/"+name+".js";document.body.append(s)}}, 150)</script>');
    } else if (url.pathname === '/delayed.js') {
      // The server accepts the connection without sending headers.
    } else if (url.pathname === '/stalled.js') {
      res.writeHead(200, { 'Content-Type': 'text/javascript' });
      res.write('/* incomplete');
    } else if (url.pathname.endsWith('.css')) {
      res.writeHead(200, { 'Content-Type': 'text/css' });
      res.end(url.pathname === '/empty.css' ? '  ' : 'body {}');
    } else {
      res.writeHead(200, { 'Content-Type': 'text/javascript' });
      res.end(url.pathname === '/empty.js' ? '' : '/* ' + url.search + ' */');
    }
  });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  t.after(() => { server.closeAllConnections(); server.close(); });
  const site = { origin: 'http://127.0.0.1:' + server.address().port };
  const report = await capture(site, root, marker(1), browser);
  assert.equal(report.metrics.missingStyles, 1);
  assert.equal(report.metrics.missingScripts, 4);
  assert.ok(report.critical['/style.css?a']);
  assert.equal(report.critical['/style.css?a'], report.critical['/style.css?b']);
  assert.equal(Object.keys(report.critical).filter(url => url.startsWith('/app.js')).length, 1);
  assert.equal(report.critical['/empty.css'], undefined);
  assert.equal(report.critical['/empty.js'], undefined);
  assert.ok(report.findings.every(f => f.severity === 'error'));
});

test('edge propagation only retries public reads and has a finite limit', async () => {
  const delays = [];
  let reads = 0;
  const read = async () => {
    if (++reads === 1) throw Error('offline');
    return { buildId: reads === 2 ? 'old' : 'new' };
  };
  await waitForMarker(read, { buildId: 'new' }, ms => delays.push(ms));
  assert.deepEqual(delays, [500, 1000]);
  await assert.rejects(waitForMarker(read, { buildId: 'absent' }, () => {}), /not settled/);
  assert.equal(reads, 9);
});
