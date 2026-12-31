'use strict';

const $ = id => document.getElementById(id);
const token = location.hash.slice(1) || sessionStorage.getItem('reel.token');
if (location.hash) {
  history.replaceState(null, '', location.pathname);
  sessionStorage.setItem('reel.token', token);
}

const MiB = 1024 ** 2;
const date = new Intl.DateTimeFormat('en', { month: 'short', day: 'numeric', year: 'numeric' });
const clock = new Intl.DateTimeFormat('en', { hourCycle: 'h23', hour: '2-digit', minute: '2-digit', second: '2-digit' });
const releaseTime = r => r.production ? Date.parse(r.production.deployedAt) : r.created * 1000;
const stamp = r => {
  const at = releaseTime(r);
  return date.format(at) + ' · ' + clock.format(at);
};
const title = r => r.production ? stamp(r) : r.label || 'Release ' + r.id;
const slider = $('timeline');
const sheet = $('sheet');
let state, releases = [], index = 0;
let reading = false, writing = false, revision = 0, dragging = false;
let previewTimer, previewKey, previewSerial = 0, noticeTimer, referenceId;
const reference = () => releases.find(r => r.id === referenceId);
const current = () => releases[index];
const live = () => releases.find(r => r.live);

function size(n) {
  const i = Math.min(4, Math.floor(Math.log2(Math.max(1, n)) / 10));
  return Number((n / 1024 ** i).toFixed(i ? 1 : 0)) + ' ' + ['B', 'KiB', 'MiB', 'GiB', 'TiB'][i];
}

function notice(message) {
  clearTimeout(noticeTimer);
  $('notice').textContent = message;
  $('notice').hidden = false;
  noticeTimer = setTimeout(() => { $('notice').hidden = true; }, 4500);
}

async function api(path, data) {
  if (!token) throw Error('Open the link printed by reel in your terminal.');
  const response = await fetch('/api/' + path, {
    method: data ? 'POST' : 'GET',
    headers: { Authorization: 'Bearer ' + token, ...(data && { 'Content-Type': 'application/json' }) },
    body: JSON.stringify(data),
    cache: 'no-store',
    redirect: 'error',
  });
  if (response.status === 401 || response.status === 403) throw Error('Reopen the latest link from your terminal.');
  const result = await response.json();
  if (!response.ok) throw Error(result.error || 'Request failed.');
  return result;
}

function display(next, site = $('site').value, selected = current()?.id) {
  state = next;
  const sites = [...new Set(state.releases.map(r => r.site))].sort();
  const empty = !sites.length;
  for (const id of ['switcher', 'live', 'storage', 'player']) $(id).hidden = empty;
  $('intro').hidden = !empty;
  $('reconnect').hidden = true;
  if (empty) {
    $('intro-title').textContent = 'Save your first release';
    $('covers').hidden = false;
    const art = document.createElement('script');
    art.src = '/gallery.js';
    document.head.append(art);
    $('intro-detail').textContent = 'Run this in your project folder to capture a static build.';
    $('start').hidden = false;
    releases = [];
    referenceId = previewKey = null;
    $('comparison').hidden = true;
    previewSerial++;
    clearTimeout(previewTimer);
    $('stage').querySelectorAll('iframe').forEach(frame => frame.remove());
    return;
  }
  if (!sites.includes(site)) site = state.releases[0].site;
  if (JSON.stringify([...$('site').options].map(o => o.value)) !== JSON.stringify(sites)) {
    $('site').replaceChildren(...sites.map(name => new Option(name, name)));
  }
  $('site').value = site;
  const production = state.releases.some(r => r.site === site && r.production);
  $('live').href = production ? 'https://' + site + '/' : '/live/' + encodeURIComponent(site) + '/';
  $('live').title = production ? 'Visit ' + site : 'Open the live version of ' + site + ' on this computer';
  $('capacity').textContent = size(state.stored);
  $('storage').title = size(state.stored) + ' of ' + size(state.budget) + ' stored';
  document.title = site + ' · Reel';
  releases = state.releases.filter(r => r.site === site).reverse();
  if (!reference() || selected === referenceId) referenceId = null;
  if (referenceId) comparisonOptions();
  const position = releases.findIndex(r => r.id === selected);
  select(position < 0 ? releases.findIndex(r => r.live) : position);
}

async function refresh() {
  if (reading || writing || dragging || sheet.open || document.hidden) return;
  reading = true;
  const started = revision;
  try {
    const fresh = await api('state');
    if (started !== revision || writing || dragging || sheet.open || JSON.stringify(fresh) === JSON.stringify(state)) return;
    const following = current()?.live && !referenceId;
    display(fresh, $('site').value, following ? null : current()?.id);
  } catch (err) {
    if (state) notice('Reel disconnected. Refresh to reconnect.');
    else {
      $('intro-title').textContent = 'Cannot open Reel';
      $('intro-detail').textContent = err.message;
      $('reconnect').hidden = false;
    }
  } finally {
    reading = false;
  }
}

function select(i, delay = 0) {
  const previous = current();
  index = Math.min(releases.length - 1, Math.max(0, i));
  const r = current();
  if (!r) return;
  if (r.id === referenceId) referenceId = previous?.id !== r.id ? previous?.id : null;
  if (referenceId) {
    $('left-release').value = referenceId;
    $('right-release').value = r.id;
  }
  $('compare').hidden = releases.length < 2;
  $('compare').setAttribute('aria-pressed', Boolean(referenceId));
  $('compare').title = referenceId ? 'Exit comparison (Esc)' : 'Compare releases (V)';
  $('compare').querySelector('span').textContent = referenceId ? 'Done' : 'Compare';
  $('label').textContent = title(r);
  $('label').title = title(r);
  const connected = releases.some(item => item.production);
  const prod = r.production;
  $('badge').hidden = !r.live && !connected;
  $('badge').textContent = !connected ? 'Local' : !prod ? 'Local copy' : prod.error
    ? 'Check live' : !prod.ready ? 'Incomplete' : prod.current ? 'Production' : 'Previous';
  $('badge').title = prod ? 'Homepage capture · ' + (prod.error ? 'Run reel sync to check production' :
    'Provider checked ' + new Date(prod.checked).toLocaleString()) : 'On this computer';
  const findings = prod?.findings || [];
  $('issues').hidden = !findings.length;
  $('detail').hidden = Boolean(findings.length);
  $('finding').textContent = findings.length > 1 ? findings.length + ' release issues' : findings[0]?.message || '';
  const first = connected && releases.length === 1;
  $('restore-label').textContent = first ? 'Auto capture' : connected ? 'Roll back' : 'Restore';
  $('restore').classList.toggle('capture', first);
  $('restore').title = first ? 'How production capture works' : connected ? 'Review a production rollback' : 'Restore this release locally (R)';
  const subtitle = prod ? 'Homepage · ' + prod.commit.slice(0, 8) : stamp(r);
  const detail = subtitle + ' · ' + r.files.toLocaleString() + (r.files === 1 ? ' file' : ' files') + ' · ' + size(r.bytes);
  $('detail').textContent = detail;
  $('detail').title = detail + ' · ' + (prod ? r.label : r.hash);
  $('previous').disabled = !index;
  $('next').disabled = index === releases.length - 1;
  $('position').textContent = (index + 1) + ' / ' + releases.length;
  $('open').href = '/open/' + r.id + '/';
  $('pin').setAttribute('aria-pressed', r.pinned);
  $('pin').title = r.pinned ? 'Unpin release (P)' : 'Pin release (P)';
  $('restore').disabled = !first && (r.live || (connected && !canRollBack(r)));
  $('changes').disabled = r.live;
  slider.setAttribute('aria-valuemax', releases.length);
  slider.setAttribute('aria-valuenow', index + 1);
  slider.setAttribute('aria-valuetext', title(r) + ', ' + stamp(r) + (r.live ? ', live' : ''));
  draw();
  if (previewKey !== previewPair()) showPreview(delay);
}

function previewPair() {
  return [referenceId, current()?.id].join('/');
}

function comparisonOptions() {
  for (const menu of [$('left-release'), $('right-release')]) {
    menu.replaceChildren(...releases.map(r => {
      const label = r.production ? '#' + r.id + ' · ' + clock.format(releaseTime(r)) : title(r);
      return new Option(label + (r.live ? ' · Live' : ''), r.id);
    }));
  }
}

function chooseReference(id) {
  if (!referenceId && id) {
    comparisonOptions();
    $('split').value = '50';
    $('split').oninput();
  }
  referenceId = id;
  select(index);
}

$('compare').onclick = () => {
  if (referenceId) return chooseReference(null);
  const prior = current().live ? releases[index - 1] || releases[index + 1] : live();
  if (prior) chooseReference(prior.id);
};
$('left-release').onchange = e => {
  const id = Number(e.target.value);
  if (id === current().id) select(releases.indexOf(reference()));
  else chooseReference(id);
};
$('right-release').onchange = e => select(releases.findIndex(r => r.id === Number(e.target.value)));
$('split').oninput = () => {
  const percent = $('split').valueAsNumber;
  $('stage').style.setProperty('--split', percent + '%');
  $('split').setAttribute('aria-valuetext', percent + '% left, ' + (100 - percent) + '% right');
};

// WSL can accept a connection in Linux before Windows forwards the new port.
// An iframe also fires load for a connection error, so probe from this browser.
async function waitForPreview(url, serial) {
  const deadline = performance.now() + 10000;
  let backoff = 60;
  while (serial === previewSerial) {
    let response;
    try {
      response = await fetch(url + '?reel-ready', {
        method: 'HEAD', cache: 'no-store', credentials: 'omit', redirect: 'error',
        signal: AbortSignal.timeout(1200),
      });
    } catch {
      // The loopback port may still be starting.
    }
    if (response?.status === 200) return;
    if (performance.now() >= deadline) throw Error('Cannot reach the local preview. Retry or restart Reel.');
    await new Promise(resolve => setTimeout(resolve, backoff));
    backoff = Math.min(350, backoff * 2);
  }
}

function showPreview(delay = 0) {
  const serial = ++previewSerial;
  const left = reference();
  const right = current();
  previewKey = previewPair();
  clearTimeout(previewTimer);
  $('stage').querySelectorAll('iframe').forEach(frame => frame.remove());
  $('comparison').hidden = true;
  $('loading').hidden = false;
  $('unavailable').hidden = true;
  previewTimer = setTimeout(async () => {
    try {
      const pair = left ? [left, right] : [right];
      const previews = await Promise.all(pair.map(r => api('preview', { id: r.id })));
      if (serial !== previewSerial) return;
      await Promise.all(previews.map(({ url }) => waitForPreview(url, serial)));
      if (serial !== previewSerial) return;
      let waiting = pair.length;
      const frames = pair.map((r, i) => {
        const frame = document.createElement('iframe');
        if (r === left) frame.id = 'before';
        frame.className = 'pending';
        frame.title = r.site + ' · ' + title(r);
        frame.referrerPolicy = 'no-referrer';
        frame.setAttribute('sandbox', 'allow-scripts allow-same-origin allow-forms');
        // Separate origins cannot share scroll state. Start both at the top and keep them aligned.
        frame.inert = Boolean(left);
        frame.addEventListener('load', () => {
          if (serial !== previewSerial || --waiting) return;
          for (const item of frames) item.classList.remove('pending');
          $('loading').hidden = true;
          $('comparison').hidden = !left;
        }, { once: true });
        frame.src = previews[i].url;
        return frame;
      });
      $('stage').append(...frames);
    } catch (err) {
      if (serial !== previewSerial) return;
      $('loading').hidden = true;
      $('failure').textContent = err.message;
      $('unavailable').hidden = false;
    }
  }, delay);
}

function geometry() {
  const w = slider.clientWidth;
  const gap = Math.min(70, Math.max(52, w * .06), w / 3);
  return { w, gap, step: Math.max(1, w - 2 * gap) / Math.max(1, releases.length - 1) };
}

function draw() {
  const { w, gap, step } = geometry();
  const h = slider.clientHeight;
  if (!w || !h || !releases.length) return;
  const dpr = Math.min(3, window.devicePixelRatio || 1);
  slider.width = Math.round(w * dpr);
  slider.height = Math.round(h * dpr);
  const ctx = slider.getContext('2d');
  ctx.scale(dpr, dpr);
  const y = h - 30;
  const x = n => releases.length === 1 ? w / 2 : gap + step * n;
  const tick = (left, height, color, width = 1) => {
    ctx.fillStyle = color;
    ctx.fillRect(Math.round(left - width / 2), y - height, width, height);
  };
  const divisions = Math.max(1, Math.round(step / 38)) * 5;
  const stride = step / divisions;
  const offset = x(0) % stride;
  for (let pos = offset, i = -Math.floor(x(0) / stride); pos < w; pos += stride, i++) {
    tick(pos, i % 5 ? 6 : 13, i % 5 ? '#444' : '#646464');
  }
  const interval = Math.ceil(88 / step);
  ctx.font = '11px ui-monospace, "SFMono-Regular", Consolas, monospace';
  ctx.textAlign = 'center';
  const today = date.format(releaseTime(current()));
  function mark(n) {
    const r = releases[n];
    const pos = x(n);
    const active = n === index;
    const color = active ? '#fff' : r.live ? '#d9d9d9' : '#888';
    tick(pos, Math.max(12, y - 11), color, active ? 2 : 1);
    ctx.fillStyle = color;
    if (active) {
      ctx.beginPath();
      ctx.moveTo(pos - 5, 3);
      ctx.lineTo(pos + 5, 3);
      ctx.lineTo(pos, 12);
      ctx.fill();
    } else if (r.live || r.pinned) {
      ctx.beginPath();
      ctx.arc(pos, 7, 3, 0, Math.PI * 2);
      ctx.fill();
    }
    if (active || (n % interval === 0 && Math.abs(x(index) - pos) >= 88)) {
      const day = date.format(releaseTime(r));
      const sameTime = [releases[n - 1], releases[n + 1]].some(other => other && releaseTime(other) === releaseTime(r));
      const name = title(r);
      const text = sameTime ? (name.length > 12 ? name.slice(0, 11) + '…' : name)
        : day === today ? clock.format(releaseTime(r)) : day;
      ctx.fillText(text, pos, y + 19, 86);
    }
  }
  for (let i = 0; i < releases.length; i++) if (i !== index) mark(i);
  mark(index);
}

function scrub(e) {
  const { gap, step } = geometry();
  const n = Math.round((e.clientX - slider.getBoundingClientRect().left - gap) / step);
  if (n !== index) select(n, 135);
}
slider.onpointerdown = e => {
  if (e.button !== 0 || !e.isPrimary || !current()) return;
  dragging = true;
  slider.setPointerCapture(e.pointerId);
  scrub(e);
};
slider.onpointermove = e => { if (dragging && e.isPrimary) scrub(e); };
slider.onlostpointercapture = () => { dragging = false; };
new ResizeObserver(draw).observe(slider);
$('site').onchange = e => display(state, e.target.value, null);
$('previous').onclick = () => select(index - 1);
$('next').onclick = () => select(index + 1);
$('retry').onclick = () => showPreview();
$('reconnect').onclick = refresh;

function add(tag, text, parent = $('content'), className = '') {
  const element = document.createElement(tag);
  element.className = className;
  element.textContent = text;
  parent.append(element);
  return element;
}

function pair(key, value, tag = 'strong') {
  const row = add('div', '', $('content'), 'pair');
  add('span', key, row);
  add(tag, value, row);
}

function problem(message) {
  $('problem').hidden = false;
  $('problem').textContent = message;
}

async function update(path, data, message) {
  if (writing) return;
  writing = true;
  revision++;
  for (const id of ['demo', 'pin', 'submit', 'close', 'cancel']) $(id).disabled = true;
  try {
    const next = await api(path, data);
    if (sheet.open) sheet.close();
    if (path === 'rollback' || path === 'restore' || path === 'budget') referenceId = null;
    display(next, path === 'demo' ? 'reel-demo' : $('site').value, path === 'rollback' ? null : current()?.id);
    notice(message);
  } catch (err) {
    if (sheet.open) problem(err.message);
    else notice(err.message);
  } finally {
    writing = false;
    for (const id of ['demo', 'pin', 'submit', 'close', 'cancel']) $(id).disabled = false;
  }
}

function dialog(heading, action, submit) {
  $('sheet-title').textContent = heading;
  $('content').replaceChildren();
  $('problem').hidden = true;
  $('confirm').hidden = !action;
  $('submit').disabled = false;
  $('submit').textContent = action || '';
  $('form').onsubmit = e => {
    e.preventDefault();
    if (!writing && submit) submit();
  };
  sheet.showModal();
  sheet.scrollTop = 0;
}
$('close').onclick = $('cancel').onclick = () => sheet.close();
sheet.oncancel = e => { if (writing) e.preventDefault(); };

$('copy').onclick = async () => {
  try {
    await navigator.clipboard.writeText('reel save dist');
    notice('Command copied');
  } catch {
    window.getSelection()?.selectAllChildren(document.querySelector('.command code'));
    notice('Select Copy to copy the command');
  }
};
$('demo').onclick = () => update('demo', {}, 'Demo ready. Select an earlier release to rewind.');
$('pin').onclick = () => {
  const r = current();
  update('pin', { id: r.id, value: !r.pinned }, r.pinned ? 'Release unpinned' : 'Pinned against automatic cleanup');
};

$('restore').onclick = () => {
  const r = current();
  if (r.production && releases.length === 1) {
    dialog('Automatic capture');
    add('strong', r.site);
    add('p', 'Reel has saved your first production homepage. After the next deployment, select this release to compare files or roll back.');
    pair('Last provider check', new Date(r.production.checked).toLocaleString());
    add('p', r.production.error ? 'Check failed. Run reel sync to try again.' :
      'Reel checks for new releases every three minutes while this computer is awake and signed in.');
    return;
  }
  if (r.production) return reviewRollback(r);
  dialog('Restore this release?', 'Restore', () => {
    update('restore', { id: r.id, expected: live().id }, 'Restored ' + title(r));
  });
  add('strong', title(r));
  add('p', stamp(r));
  add('p', 'The local live link for ' + r.site + ' will switch from “' + title(live()) +
    '” to this release. Already open previews will stay on their version.');
  add('p', 'Your source files and public website will stay unchanged.');
  $('cancel').focus();
};

async function reviewRollback(r) {
  const previous = live();
  let nonce;
  dialog('Roll back ' + r.site + '?', 'Roll back production', async () => {
    if (!nonce) return;
    const approval = nonce;
    nonce = null;
    $('submit').textContent = 'Verifying…';
    await update('rollback', { nonce: approval }, 'Production verified · ' + r.site);
    if (sheet.open) $('submit').disabled = true;
  });
  const target = add('p', 'Everyone visiting this site will get the selected version.');
  pair('Now', previous.label);
  pair('After rollback', r.label);
  add('p', 'Selected release · ' + stamp(r));
  add('p', 'This switches the entire Cloudflare Worker. Data and database changes stay in place. Check compatibility first.');
  add('p', 'Reel checks the deployment again, then verifies the public build and its assets.');
  $('submit').disabled = true;
  $('cancel').focus();
  try {
    const result = await api('prepare', { id: r.id, expected: previous.id });
    if (!target.isConnected || !sheet.open) return;
    nonce = result.nonce;
    $('submit').disabled = false;
  } catch (err) {
    if (target.isConnected) problem(err.message);
  }
}

function canRollBack(r) {
  const prod = r.production;
  return !r.live && live()?.production?.current && prod?.ready && !prod.error &&
    !prod.findings?.some(f => f.severity === 'error');
}

$('issues').onclick = () => {
  const r = current();
  const { findings, metrics } = r.production;
  const target = r.live && releases.slice(0, index).findLast(canRollBack);
  dialog('Release checks', target ? 'Review rollback' : null, () => {
    if (!target) return;
    sheet.close();
    reviewRollback(target);
  });
  add('strong', title(r));
  for (const finding of findings) {
    add('p', finding.message, $('content'), 'finding ' + (finding.severity === 'error' ? 'error' : 'warning'));
  }
  if (Number.isFinite(metrics?.loadMs)) pair('Load time', (metrics.loadMs / 1000).toFixed(2) + ' s');
  if (Number.isFinite(metrics?.transferBytes)) pair('Transferred', size(metrics.transferBytes));
  if (Number.isFinite(metrics?.layoutShift)) pair('Layout shift', metrics.layoutShift.toFixed(3));
  if (target) {
    add('p', 'Previous verified release · ' + stamp(target));
    const compare = add('button', 'Compare versions', $('content'), 'outline');
    compare.id = 'review-compare';
    compare.type = 'button';
    compare.onclick = () => {
      sheet.close();
      chooseReference(target.id);
    };
  } else if (r.live) {
    add('p', 'No earlier verified release is available to roll back to.');
  }
};

$('storage').onclick = () => {
  let approved;
  dialog('Storage', 'Save budget', () => {
    const bytes = Math.round(input.valueAsNumber * Number(unit.value));
    if (!Number.isSafeInteger(bytes) || bytes < MiB || bytes > MiB * 1024 ** 2) {
      problem('Choose between 1 MiB and 1 TiB.');
      return;
    }
    if (bytes < state.stored && approved !== bytes) {
      approved = bytes;
      problem('This can permanently remove older, unpinned releases. Continue?');
      $('submit').textContent = 'Apply and clean up';
      return;
    }
    update('budget', { id: current().id, bytes, cleanup: approved === bytes }, 'Storage budget saved');
  });
  pair('Stored', size(state.stored));
  pair('All releases', size(state.logical));
  pair('Saved by sharing files', size(Math.max(0, state.logical - state.stored)));
  const field = add('div', '', $('content'), 'field');
  add('label', 'Budget', field).htmlFor = 'amount';
  const input = add('input', '', field);
  input.type = 'number';
  input.step = 'any';
  input.required = true;
  input.id = 'amount';
  const unit = add('select', '', field);
  unit.setAttribute('aria-label', 'Storage unit');
  unit.add(new Option('MiB', MiB));
  unit.add(new Option('GiB', MiB * 1024));
  if (state.budget >= MiB * 1024) unit.value = String(MiB * 1024);
  input.value = String(state.budget / Number(unit.value));
  field.oninput = () => {
    approved = null;
    $('problem').hidden = true;
    $('submit').textContent = 'Save budget';
  };
  add('p', 'Reel removes the oldest eligible releases first. Live, pinned and open releases can keep storage above budget.');
};

$('changes').onclick = async () => {
  const r = current();
  dialog('Changes from live');
  const content = add('div', 'Comparing releases…');
  try {
    const result = await api('diff', { id: r.id });
    if (!content.isConnected) return;
    content.textContent = '';
    if (live().id !== result.live) throw Error('The live release changed. Reopen Changes to compare.');
    const groups = ['added', 'changed', 'removed'];
    add('strong', title(live()) + ' → ' + title(r), content);
    add('p', groups.map(k => result[k].length.toLocaleString() + ' ' + k).join(' · '), content);
    if (!groups.some(k => result[k].length)) return;
    add('p', size(result.newBytes) + ' of unique content absent from the live version.', content);
    const filter = add('input', '', content);
    filter.id = 'filter';
    filter.type = 'search';
    filter.placeholder = 'Filter by file name';
    filter.setAttribute('aria-label', filter.placeholder);
    const paths = add('div', '', content);
    paths.id = 'paths';
    paths.tabIndex = 0;
    function list(limit = 100) {
      paths.replaceChildren();
      const query = filter.value.toLowerCase();
      let matches = 0;
      for (const key of groups) {
        for (const file of result[key]) {
          if (!file.toLowerCase().includes(query)) continue;
          if (++matches > limit) continue;
          const row = add('div', '', paths, 'file');
          add('span', key, row);
          row.append(file);
        }
      }
      if (!matches) add('p', 'No matching files', paths);
      if (matches > limit) {
        const more = add('button', 'Show more', paths);
        more.type = 'button';
        more.onclick = () => list(limit + 100);
      }
    }
    filter.oninput = () => list();
    list();
  } catch (err) {
    if (content.isConnected) content.textContent = err.message;
  }
};

$('help').onclick = () => {
  dialog('Using Reel');
  if (current()?.production) {
    add('p', 'These previews capture the public homepage and the files it loaded. Open live visits the public site.');
    add('p', 'Select an earlier verified release to roll back the entire site. Only the final confirmation changes production.');
    add('p', 'Check for a new deployment now');
    add('code', 'reel sync');
  } else {
    add('p', 'Save a local build from your terminal.');
    add('code', 'reel save dist --site studio --label "New cover"');
  }
  if (current()) {
    add('p', 'Copy this release into a new folder');
    add('code', 'reel export ' + current().id + ' restored-' + current().id);
  }
  add('p', 'Drag the timeline to preview an earlier version. Pin releases to keep them through cleanup.');
  pair('Step through releases', '← →', 'kbd');
  pair('Oldest or newest', 'Home / End', 'kbd');
  pair('Open preview', 'O', 'kbd');
  pair('Pin or unpin', 'P', 'kbd');
  pair('Compare releases', 'V / Esc', 'kbd');
  pair('File changes from live', 'C', 'kbd');
  pair('Restore confirmation', 'R', 'kbd');
  pair('Show help', '?', 'kbd');
};

document.addEventListener('keydown', e => {
  if (sheet.open || writing || e.altKey || e.metaKey || e.ctrlKey || e.target.matches('select')) return;
  const key = e.key.toLowerCase();
  if (key === '?') return $('help').click();
  if (!current()) return;
  if (key === 'escape' && referenceId) return chooseReference(null);
  if (e.target === $('split') && key !== 'v') return;
  const steps = { arrowleft: index - 1, arrowright: index + 1, home: 0, end: releases.length - 1 };
  if (e.target === slider) {
    steps.arrowup = index + 1;
    steps.arrowdown = index - 1;
  }
  if (Object.hasOwn(steps, key)) {
    e.preventDefault();
    select(steps[key], e.repeat ? 135 : 0);
  } else if (!e.repeat) {
    const actions = { v: 'compare', c: 'changes', p: 'pin', r: 'restore', o: 'open' };
    if (Object.hasOwn(actions, key)) $(actions[key]).click();
  }
});

document.addEventListener('visibilitychange', refresh);
setInterval(refresh, 5000);
refresh();
