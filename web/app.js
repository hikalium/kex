const $ = selector => document.querySelector(selector);
const main = $('main'), query = $('#query'), results = $('#results'), saved = $('#saved');
const narrow = matchMedia('(max-width: 940px)');
const compact = matchMedia('(max-width: 1150px)');
let wasm, timer, index, wrap = false;
const decoder = new TextDecoder();
function run(action, text = '') {
  for (const c of text) wasm.push(c.codePointAt(0));
  const ptr = wasm.run(action);
  return decoder.decode(new Uint8Array(wasm.memory.buffer, ptr, wasm.length()));
}
function notify(text) {
  clearTimeout(timer);
  $('#toast').textContent = text;
  timer = setTimeout(() => $('#toast').textContent = '', 2400);
}
function dismiss() {
  results.hidden = saved.hidden = true;
  query.blur();
}
function bookmarks() {
  try {
    const list = JSON.parse(localStorage.getItem('kex:bookmarks'));
    if (Array.isArray(list)) return list.filter(x => typeof x === 'string' && x.startsWith('#/linux/') && x.length < 16384);
  } catch {}
  return [];
}
async function inflate(response) {
  if (!response.ok) throw new Error('Bundle unavailable');
  const stream = response.body.pipeThrough(new DecompressionStream('deflate'));
  return new Uint8Array(await new Response(stream).arrayBuffer());
}
// Inflated files by byte range, most recently used last, so that reopening a file needs no fetch.
const opened = new Map();
function remember(slice, bytes) {
  opened.delete(slice);
  opened.set(slice, bytes);
  let total = 0;
  for (const kept of opened.values()) total += kept.length;
  for (const [key, kept] of opened) {
    if (total <= 32 * 1024 * 1024 || key === slice) break;
    opened.delete(key);
    total -= kept.length;
  }
}
function sourceBytes(slice, signal) {
  return packBytes('v6.12/source.pack', 'v6.12', slice, signal);
}
// Bytes `slice` of a pack: by Range from `pack`, or from the fixed-size
// chunks in `chunkDir/` where the host serves whole files only.
async function packBytes(pack, chunkDir, slice, signal) {
  const size = Number(document.documentElement.dataset.chunkSize);
  if (size) {
    const [start, end] = slice.split('-').map(Number);
    const first = Math.floor(start / size);
    const count = Math.floor(end / size) - first + 1;
    const chunks = await Promise.all(Array.from({length:count}, async (_, i) => {
      const part = await fetch(`${chunkDir}/${first + i}.bin`, {signal});
      if (!part.ok) throw new Error('Source chunk unavailable');
      return part.arrayBuffer();
    }));
    const offset = start % size;
    const file = new Blob(chunks).slice(offset, offset + end - start + 1);
    return inflate(new Response(file));
  }
  const response = await fetch(pack, {headers:{Range:'bytes=' + slice}, signal});
  if (response.status !== 206 || !response.headers.get('Content-Range')?.startsWith('bytes ' + slice + '/')) {
    await response.body?.cancel();
    throw new Error('Server must support byte ranges');
  }
  return inflate(response);
}
function upload(bytes) {
  const ptr = wasm.buffer(bytes.length);
  new Uint8Array(wasm.memory.buffer, ptr, bytes.length).set(bytes);
}
// Shards of the history pack fetched recently, so that going back to a file
// or repeating a lookup needs no request.
const shards = new Map();
// A fetch is not cancelled when the person moves on: it is small, and the next
// visit to the same directory then finds it here.
async function historyBytes(version, slice, index = 'history') {
  const key = version + ':' + index + ':' + slice;
  let bytes = shards.get(key);
  if (!bytes) bytes = await packBytes(`${version}/${index}.pack`, `${version}/${index}`, slice);
  shards.delete(key);
  shards.set(key, bytes);
  if (shards.size > 24) shards.delete(shards.keys().next().value);
  return bytes;
}
// Resolves to whether `version` has a history index. A release without one
// answers 404; any other failure rejects and is tried again next time.
const roots = new Map();
function historyRoot(version, index = 'history', install = 20) {
  const key = version + ':' + index;
  if (!roots.has(key)) {
    roots.set(key, (async () => {
      const response = await fetch(`${version}/${index}.z`);
      if (response.status === 404) return false;
      upload(await inflate(response));
      if (run(install, version) !== 'ready') throw new Error(`Invalid ${index} index`);
      return true;
    })().catch(error => { roots.delete(key); throw error; }));
  }
  return roots.get(key);
}
// Fills the panel that names the commits which last changed the selection
// `hash`. The line index gives the commit IDs; their subjects and mails come
// from the commits the Mailing list panel has fetched for the same file.
async function showChanges(hash, version, signal) {
  try {
    if (!await historyRoot(version, 'lines', 40) || signal.aborted) return;
    const slice = run(41, hash);
    if (slice) {
      $('#changes').outerHTML = run(43, hash);
      const bytes = await historyBytes(version, slice, 'lines');
      if (signal.aborted) return;
      upload(bytes);
      if (run(42, hash) !== 'ready') throw new Error('Invalid line data');
    }
    $('#changes').outerHTML = run(43, hash);
  } catch (error) {
    if (signal.aborted || !$('#changes')) return;
    $('#changes').outerHTML = "<details open id='changes'><summary>Last changed by</summary><p class='status' role='alert'>Could not load the commits for these lines.</p></details>";
  }
}
// Fills the Mailing list panel of the selection `hash` once its commits arrive.
async function showMail(hash, version, signal) {
  try {
    if (!await historyRoot(version) || signal.aborted) return;
    const slice = run(21, hash);
    if (slice) {
      $('#mails').outerHTML = run(23, hash);
      const bytes = await historyBytes(version, slice);
      if (signal.aborted) return;
      upload(bytes);
      if (run(22, hash) !== 'ready') throw new Error('Invalid history data');
    }
    $('#mails').outerHTML = run(23, hash);
    // The commits that just arrived may be the ones the selected lines name.
    if (!$('#changes').hidden) $('#changes').outerHTML = run(43, hash);
  } catch (error) {
    if (signal.aborted || !$('#mails')) return;
    const status = $('#mails .status') || $('#mails summary').insertAdjacentElement('afterend', document.createElement('p'));
    status.className = 'status';
    status.removeAttribute('aria-busy');
    status.setAttribute('role', 'alert');
    status.textContent = 'Could not load the commits for this file.';
    console.error(error);
  }
}
function expand(folder) {
  const container = folder.lastElementChild;
  if (!container.childElementCount) container.innerHTML = run(6, folder.dataset.dir);
}
main.addEventListener('toggle', e => {
  if (e.target.open && e.target.dataset.dir) expand(e.target);
}, true);
main.onsubmit = e => {
  e.preventDefault();
  const n = $('#jump input').valueAsNumber;
  const hash = $('#source').dataset.hash.split(':L')[0] + ':L' + n;
  if (location.hash === hash) draw();
  else location.hash = hash;
};
function openFolder(dir) {
  const folder = document.querySelector('details[data-dir="' + CSS.escape(dir) + '"]');
  if (!folder || folder.open) return;
  expand(folder);
  folder.open = true;
}
// `lines` is true when the new view shows the source lines that are already on the page.
function showWorkspace(html, lines) {
  const view = document.createElement('template');
  view.innerHTML = html;
  let next = view.content.querySelector('#source');
  if (lines) {
    // Keep the source lines attached, and replace what surrounds them.
    const source = $('#source');
    Object.assign(source.dataset, next.dataset);
    for (const part of ['.bar', '.tools']) source.querySelector(part).replaceWith(next.querySelector(part));
    $('aside').replaceWith(view.content.querySelector('aside'));
    next = source;
  } else if (!view.content.querySelector('nav') || next.dataset.version === $('#source')?.dataset.version) {
    $('#source').replaceWith(next);
    $('aside').replaceWith(view.content.querySelector('aside'));
  } else {
    const open = [...main.querySelectorAll('details[data-dir][open]')];
    main.replaceChildren(view.content);
    for (const folder of open) openFolder(folder.dataset.dir);
  }
  const {path} = next.dataset;
  const tree = $('.tree');
  for (const match of path.matchAll(/\//g)) openFolder(path.slice(0, match.index + 1));
  const active = tree.querySelector('[aria-current=true]');
  const target = tree.querySelector('a[title="' + CSS.escape(path) + '"]');
  if (active && active !== target) active.ariaCurrent = 'false';
  target.ariaCurrent = 'true';
  target.scrollIntoView({block:'nearest', inline:'nearest'});
}
let navigation;
async function draw() {
  dismiss();
  query.value = '';
  const hash = location.hash;
  navigation?.abort();
  navigation = new AbortController();
  const {signal} = navigation;
  let slice = hash.length < 16384 ? run(4, hash) : '';
  query.disabled = $('#bookmarks').disabled = !slice;
  if (!slice) {
    document.title = "Unavailable selection · kex";
    main.innerHTML = '<div class="error">This revision, file or range is unavailable in this release. <a href="#">Open schedule()</a></div>';
    $('#release').textContent = $('#position').textContent = '';
    return;
  }
  if (opened.has(slice)) {
    const bytes = opened.get(slice);
    remember(slice, bytes);
    upload(bytes);
    if (run(5, hash) === 'ready') slice = 'ready';
  }
  // The file tree stays as it is while the version, named by the commit in the hash, is the same.
  const tree = $('nav') && hash && hash.split('/')[2] === $('#source')?.dataset.hash.split('/')[2];
  const kept = slice === 'ready' && shown(hash);
  showWorkspace(run(kept ? 9 : tree ? 10 : 0, hash), !!kept);
  const {version, path, range, hash: canonical} = $('#source').dataset;
  if (kept) select(kept, range);
  if (!hash) history.replaceState(null, '', canonical);
  document.title = `${path}:${range} · Linux ${version} · kex`;
  $('#version').value = version;
  $('#release').textContent = version === 'v6.12' ? 'v6.12 · 86,680 files' : 'v6.6 · Sample';
  $('#position').textContent = `${path}:${range}`;
  $('#save').ariaPressed = bookmarks().includes(canonical);
  if (narrow.matches) main.classList.remove('show-tree');
  if (compact.matches) main.classList.remove('show-context');
  $('#wrap').ariaPressed = wrap;
  $('#code').classList.toggle('wrap', wrap);
  $('.crumbs').scrollLeft = $('.crumbs').scrollWidth;
  showMail(canonical, version, signal);
  showChanges(canonical, version, signal);
  const code = $('#code');
  if (slice !== 'ready') {
    code.setAttribute('aria-busy', 'true');
    try {
      const bytes = await sourceBytes(slice, signal);
      if (signal.aborted || !code.isConnected) return;
      upload(bytes);
      if (run(5, canonical) !== 'ready') throw new Error('Invalid source data');
      remember(slice, bytes);
      code.querySelector('.lines').innerHTML = run(7);
    } catch (error) {
      if (signal.aborted || !code.isConnected) return;
      code.innerHTML = '<div class="source-status" role="alert">Could not load source. <button id="retry">Retry</button> <a href="#">Open schedule()</a></div>';
      $('#retry').onclick = draw;
      console.error(error);
      return;
    } finally {
      code.removeAttribute('aria-busy');
    }
  }
  code.scrollTop = code.querySelector('.selected').offsetTop - Math.min(144, code.clientHeight * 0.23);
  if (!kept) complete(code.querySelector('.lines'), signal);
}
const numbers = hash => /:L(\d+)(?:-L(\d+))?$/.exec(hash).slice(1).filter(Boolean).map(Number);
// The lines on the page, if they are complete and include the selection that `hash` names.
function shown(hash) {
  const lines = $('#source .lines[data-complete]');
  if (!lines || !hash || hash.split(':L')[0] !== $('#source').dataset.hash.split(':L')[0]) return null;
  const [start, end = start] = numbers(hash);
  const has = n => lines.querySelector(`.num[href$=":L${n}"]`);
  return has(start) && has(end) ? lines : null;
}
function select(lines, range) {
  const [start, end = start] = numbers(':' + range);
  for (const line of lines.querySelectorAll('.selected')) line.classList.remove('selected');
  for (let line = lines.querySelector(`.num[href$=":L${start}"]`).parentNode; line; line = line.nextElementSibling) {
    if (!line.classList.contains('line')) continue;
    if (+line.firstChild.textContent > end) break;
    line.classList.add('selected');
  }
}
// The view first shows the lines around the selection. Once those are painted, add the rest of the page.
function complete(lines, signal) {
  const idle = step => requestIdleCallback(() => signal.aborted || !lines.isConnected || step(), {timeout:300});
  requestAnimationFrame(() => idle(() => {
    const [before, after] = run(8).split('\0');
    if (after) lines.insertAdjacentHTML('beforeend', after);
    idle(() => {
      if (before) {
        const code = lines.parentNode, mark = lines.querySelector('.selected'), top = mark.offsetTop;
        lines.insertAdjacentHTML('afterbegin', before);
        code.scrollTop += mark.offsetTop - top;
      }
      lines.dataset.complete = '';
    });
  }));
}
let lookups = 0, pause;
function search() {
  saved.hidden = true;
  results.innerHTML = run(1, query.value);
  results.hidden = false;
  results.scrollTop = index = 0;
  results.querySelector('a')?.classList.add('chosen');
  // Wait for a pause in typing: every prefix of a Message-ID is one too.
  const turn = ++lookups, text = query.value;
  clearTimeout(pause);
  pause = setTimeout(() => lookup(text, turn), 150);
}
// A commit ID, Message-ID or lore URL in the search box: show the commits
// and the files they changed above the ordinary matches.
async function lookup(text, turn) {
  const version = $('#source')?.dataset.version;
  if (!version) return;
  const note = document.createElement('h3');
  try {
    let step = run(24, text);
    if (!step) return;
    note.textContent = 'Looking up commits…';
    results.prepend(note);
    while (step !== 'html') {
      const bytes = await historyBytes(version, step);
      if (turn !== lookups) return;
      upload(bytes);
      step = run(25);
      if (!step) throw new Error('Invalid history data');
    }
    note.remove();
    results.querySelector('.chosen')?.classList.remove('chosen');
    results.insertAdjacentHTML('afterbegin', run(26));
    results.scrollTop = index = 0;
    results.querySelector('a')?.classList.add('chosen');
  } catch (error) {
    if (turn !== lookups) return;
    note.textContent = 'Could not load the commit index.';
    note.setAttribute('role', 'alert');
    console.error(error);
  }
}
document.addEventListener('scroll', e => {
  if (e.target.id === 'code') e.target.classList.toggle('pan', e.target.scrollLeft > 0);
}, {capture:true, passive:true});
query.onfocus = query.oninput = search;
document.addEventListener('keydown', e => {
  if ($('dialog[open]') || e.isComposing || e.metaKey || e.ctrlKey || e.altKey) return;
  if (e.key === 'Escape') {
    dismiss();
    main.classList.remove('show-context','show-tree');
  } else if (e.key === '/' && e.target !== query) {
    e.preventDefault(); query.focus(); query.select();
  } else if (e.target === query) {
    const hits = results.querySelectorAll('a');
    if (!hits.length) return;
    if (e.key === 'Enter') hits[index].click();
    if (['ArrowDown','ArrowUp'].includes(e.key)) {
      e.preventDefault();
      hits[index].classList.remove('chosen');
      index = (index + (e.key === 'ArrowDown' ? 1 : -1) + hits.length) % hits.length;
      hits[index].classList.add('chosen');
      hits[index].scrollIntoView({block:'nearest'});
    }
  }
});
$('#bookmarks').onclick = () => {
  const open = saved.hidden;
  dismiss();
  saved.innerHTML = '<h3>Bookmarks</h3>' + (bookmarks().map(hash => run(3, hash)).join('') || '<p>Use the bookmark icon beside Copy link to save a selection.</p>');
  saved.hidden = !open;
};
$('#helpButton').onclick = () => $('#guide').showModal();
main.onchange = e => {
  if (e.target.id === 'version') location.hash = run(2, e.target.value);
  if (e.target.id === 'outline' && e.target.value) location.hash = e.target.value;
};
document.addEventListener('click', async e => {
  const target = e.target.closest('a,button');
  if (!e.target.closest('#search,#saved,#bookmarks') || target?.matches('.popup a')) dismiss();
  if (!target) return;
  if (target.matches('a.num') && e.shiftKey) {
    e.preventDefault();
    if (target.parentNode.dataset.part !== $('.selected').dataset.part) return notify('Choose lines in the same excerpt');
    const endpoints = $('#source').dataset.range.slice(1).split('-L').map(Number);
    const a = endpoints.includes(history.state?.anchor) ? history.state.anchor : endpoints[0];
    const b = +target.textContent;
    const hash = target.hash.split(':L')[0] + ':L' + (a === b ? a : `${Math.min(a,b)}-L${Math.max(a,b)}`);
    if (hash !== location.hash) {
      history.pushState({anchor: a}, '', hash);
      draw();
    }
    return;
  }
  // Draw at once instead of waiting for the hashchange event that follows the click.
  if (target.matches('a[href^="#/"]') && !e.button && !e.shiftKey && !e.ctrlKey && !e.metaKey && !e.altKey) {
    e.preventDefault();
    if (target.hash !== location.hash) history.pushState(null, '', target.hash);
    draw(); return;
  }
  switch (target.id) {
    case 'files':
      main.classList.remove('show-context');
      main.classList.toggle(narrow.matches ? 'show-tree' : 'hide-tree'); break;
    case 'close': case 'info':
      main.classList.remove('show-tree');
      main.classList.toggle(compact.matches ? 'show-context' : 'hide-context'); break;
    case 'collapse':
      for (const el of document.querySelectorAll('nav details')) el.open = false;
      break;
    case 'wrap':
      wrap = $('#code').classList.toggle('wrap');
      target.ariaPressed = wrap;
      $('.selected')?.scrollIntoView({block:'center'}); break;
    case 'save': {
      const list = new Set(bookmarks()), hash = $('#source').dataset.hash;
      const add = !list.delete(hash);
      if (add) list.add(hash);
      try { localStorage.setItem('kex:bookmarks', JSON.stringify([...list])); }
      catch { return notify('Browser storage unavailable'); }
      target.ariaPressed = add;
      notify(add ? 'Bookmark saved' : 'Bookmark removed'); break;
    }
    case 'copy': {
      const link = location.origin + location.pathname + $('#source').dataset.hash;
      try { await navigator.clipboard.writeText(link); notify('Link copied'); }
      catch {
        $('#fallback input').value = link;
        $('#fallback').showModal(); $('#fallback input').select();
      }
    }
  }
});
try {
  const [{instance}, index] = await Promise.all([
    WebAssembly.instantiateStreaming(fetch('kex.wasm')),
    fetch('v6.12/index.z').then(inflate),
  ]);
  wasm = instance.exports;
  upload(index);
  if (!wasm.install_index()) throw new Error('Invalid v6.12 file index');
  history.scrollRestoration = 'manual';
  window.onhashchange = draw;
  await draw();
} catch (error) {
  main.textContent = 'Could not load kex. Reload the page or check the WebAssembly build and v6.12 bundle.';
  console.error(error);
}
