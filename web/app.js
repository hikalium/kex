const $ = selector => document.querySelector(selector);
const main = $('main'), query = $('#query'), results = $('#results'), saved = $('#saved'), choices = $('#choices');
const narrow = matchMedia('(max-width: 940px)');
const compact = matchMedia('(max-width: 1150px)');
let wasm, timer, index, wrap = false;
const decoder = new TextDecoder();
// Where the published data is: beside the page, or the site that the page names, which
// may be another origin (docs/ingest.md).
const site = document.documentElement.dataset.site || 'data/';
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
  results.hidden = saved.hidden = choices.hidden = true;
  query.blur();
}
// index.html has already set the theme that the browser stored; dark is the default.
$('#theme').ariaChecked = document.documentElement.dataset.theme !== 'light';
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
// Inflated files by their pieces, most recently used last, so that reopening a file needs no fetch.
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
// Servers that ignore Range answer with a whole chunk. The latest few are kept by chunk number.
const whole = new Map();
let ranges = true;
function chunk(n) {
  if (!whole.has(n)) {
    const bytes = fetch(`${site}pack/${n}`).then(response => {
      if (!response.ok) throw new Error('Pack chunk unavailable');
      return response.arrayBuffer();
    });
    keep(n, bytes);
  }
  return whole.get(n);
}
function keep(n, bytes) {
  whole.set(n, bytes);
  bytes.catch(() => whole.get(n) === bytes && whole.delete(n));
  if (whole.size > 8) whole.delete(whole.keys().next().value);
}
async function piece(n, skip, take, signal) {
  if (ranges && !whole.has(n)) {
    const response = await fetch(`${site}pack/${n}`, {headers:{Range:`bytes=${skip}-${skip + take - 1}`}, signal});
    if (response.status === 206) {
      const bytes = await response.arrayBuffer();
      if (bytes.byteLength !== take) throw new Error('Unexpected byte range');
      return bytes;
    }
    if (!response.ok) throw new Error('Pack chunk unavailable');
    ranges = false;
    keep(n, response.arrayBuffer());
  }
  const bytes = await chunk(n);
  if (bytes.byteLength < skip + take) throw new Error('Pack chunk too short');
  return bytes.slice(skip, skip + take);
}
// `pieces` is what Wasm computed for one object: chunk:skip:take, joined by commas.
async function object(pieces, signal) {
  const parts = await Promise.all(pieces.split(',').map(p => piece(...p.split(':').map(Number), signal)));
  return inflate(new Response(new Blob(parts)));
}
// The same pieces without decompression, for index data that is stored as it is.
async function stored(pieces, signal) {
  const parts = await Promise.all(pieces.split(',').map(p => piece(...p.split(':').map(Number), signal)));
  return new Uint8Array(await new Blob(parts).arrayBuffer());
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
// The series of each commit that was shown, for the indexes that are
// published under the series name instead of in the pack.
const series = new Map();
async function historyBytes(commit, slice, index = 'history') {
  const version = series.get(commit);
  const key = commit + ':' + index + ':' + slice;
  let bytes = shards.get(key);
  // An index in the pack of the published data names its bytes as pieces.
  if (!bytes) bytes = slice.startsWith('pack ') ? await object(slice.slice(5)) : await packBytes(`${version}/${index}.pack`, `${version}/${index}`, slice);
  shards.delete(key);
  shards.set(key, bytes);
  if (shards.size > 24) shards.delete(shards.keys().next().value);
  return bytes;
}
// Resolves to whether the commit has a history index, or the index of the
// lines for `index` 'lines'. A release without one answers 404; any other
// failure rejects and is tried again next time.
const roots = new Map();
// The Wasm actions of each index: which pieces of the data pack hold its
// root, install a root from there, name the commit whose index continues
// it, and install a root that is published under the series name.
const rootActions = {history:[27, 28, 29, 20], lines:[44, 45, 46, 40]};
function historyRoot(commit, index = 'history') {
  const key = commit + ':' + index;
  if (!roots.has(key)) {
    roots.set(key, (async () => {
      const [where, install, continues, beside] = rootActions[index];
      // The release list names the index of a published commit.
      const pieces = run(where, commit);
      if (pieces) {
        upload(await object(pieces));
        if (run(install, commit) !== 'ready') throw new Error(`Invalid ${index} index`);
      } else {
        // A commit that was never shown has no series to look under.
        if (!series.has(commit)) return false;
        const response = await fetch(`${series.get(commit)}/${index}.z`);
        if (response.status === 404) return false;
        upload(await inflate(response));
        if (run(beside, commit) !== 'ready') throw new Error(`Invalid ${index} index`);
      }
      // The index of a stable series continues in the index of the
      // release it was branched from.
      const base = run(continues, commit);
      if (base) await historyRoot(base, index).catch(console.error);
      return true;
    })().catch(error => { roots.delete(key); throw error; }));
  }
  return roots.get(key);
}
// Fills the panel that names the commits which last changed the selection
// `hash`. The line index gives the commit IDs; their subjects and mails come
// from the commits the Mailing list panel has fetched for the same file.
async function showChanges(hash, version, signal, mails) {
  try {
    if (!await historyRoot(version, 'lines') || signal.aborted) return;
    // One shard of each index that holds lines of the file.
    for (let need; (need = run(41, hash));) {
      $('#changes').outerHTML = run(43, hash);
      const space = need.indexOf(' ');
      const bytes = await historyBytes(need.slice(0, space), need.slice(space + 1), 'lines');
      if (signal.aborted) return;
      upload(bytes);
      if (run(42, hash) !== 'ready') throw new Error('Invalid line data');
    }
    $('#changes').outerHTML = run(43, hash);
  } catch (error) {
    if (signal.aborted || !$('#changes')) return;
    $('#changes').outerHTML = "<details open id='changes'><summary>Last changed by</summary><p class='status' role='alert'>Could not load the commits for these lines.</p></details>";
    console.error(error);
    return;
  }
  // The history of the file names most of the commits. The others, such as
  // the ones from before the file was renamed, are looked up one by one: a
  // shard of each history index that may hold them, the newest index first.
  try {
    await mails;
    for (let rows; !signal.aborted && (rows = run(47, hash));) {
      const needs = rows.trim().split('\n').map(row => row.split(' '));
      const fetched = await Promise.all(needs.map(([commit, , ...slice]) => historyBytes(commit, slice.join(' '))));
      if (signal.aborted) return;
      needs.forEach(([commit, id], n) => {
        upload(fetched[n]);
        if (run(48, `${commit} ${id} ${hash}`) !== 'ready') throw new Error('Invalid history data');
      });
      $('#changes').outerHTML = run(43, hash);
    }
  } catch (error) {
    // The panel stays as it is: these commits keep their IDs.
    if (!signal.aborted) console.error(error);
  }
}
// Fills the Mailing list panel of the selection `hash` once its commits arrive.
async function showMail(hash, commit, signal) {
  try {
    if (!await historyRoot(commit) || signal.aborted) return;
    // One shard of each index that holds commits of the file.
    for (let slice; (slice = run(21, hash));) {
      $('#mails').outerHTML = run(23, hash);
      const bytes = await historyBytes(commit, slice);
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
// Runs an action again until Wasm holds every index object that its answer depends on.
// Index data on its way to Wasm, by the row that asked for it. Two lookups that need
// the same object, such as a search and the list that is drawn again under it, share
// one request.
const arriving = new Map();
function hand(row, bytes) {
  upload(bytes);
  if (run(12, row.slice(row.indexOf('\t') + 1)) !== 'ok') throw new Error('Invalid index data');
}
async function alone(row, signal) {
  const pieces = row.slice(0, row.indexOf('\t'));
  // A row that starts with `=` names bytes that are stored as they are.
  hand(row, pieces[0] === '=' ? await stored(pieces.slice(1), signal) : await object(pieces, signal));
}
// Objects that lie one after another in a pack chunk, such as the parts of the path
// index, come as one response. Each is handed to Wasm when its bytes are there, while
// the rest is on its way, so that little is left to do when the last byte arrives.
function together(parts, signal) {
  const start = parts[0].skip, size = parts.at(-1).skip + parts.at(-1).take - start;
  const bytes = new Uint8Array(size);
  let filled = 0;
  let turn = fetch(`${site}pack/${parts[0].n}`, {headers:{Range:`bytes=${start}-${start + size - 1}`}, signal}).then(async response => {
    if (response.status === 206) return response.body.getReader();
    await response.body?.cancel();
    // One answer stands for all the objects: none of them asks again for an error.
    if (!response.ok) throw new Error(`Pack chunk ${parts[0].n}: ${response.status}`);
    // This server ignores Range: each object is then cut from the whole chunk.
  });
  return parts.map(({row, skip, take}) => turn = turn.then(async reader => {
    if (!reader) {
      await alone(row, signal);
      return;
    }
    for (const end = skip - start + take; filled < end;) {
      const {done, value} = await reader.read();
      if (done || filled + value.length > size) throw new Error('Unexpected byte range');
      bytes.set(value, filled);
      filled += value.length;
    }
    hand(row, await inflate(new Response(bytes.subarray(skip - start, skip - start + take))));
    return reader;
  }));
}
function request(rows, signal) {
  let parts = [];
  const send = () => {
    const sent = parts.length > 1 ? together(parts, signal) : [alone(parts[0].row, signal)];
    parts.forEach(({row}, i) => arriving.set(row, sent[i].finally(() => arriving.delete(row))));
    parts = [];
  };
  for (const row of rows) {
    const [, n, skip, take] = (ranges && /^(\d+):(\d+):(\d+)\t/.exec(row) || []).map(Number);
    const last = parts.at(-1);
    if (last && !(last.n === n && last.skip + last.take === skip)) send();
    parts.push({row, n, skip, take});
  }
  if (parts.length) send();
}
async function settle(action, text, signal) {
  for (;;) {
    const answer = run(action, text);
    if (!answer.startsWith('want\n')) return answer;
    const rows = answer.split('\n').slice(1);
    request(rows.filter(row => !arriving.has(row)), signal);
    try {
      await Promise.all(rows.map(row => arriving.get(row)));
    } catch (error) {
      // The request belonged to a lookup that was given up. This one asks again.
      if (error.name !== 'AbortError' || signal?.aborted) throw error;
    }
  }
}
function expand(folder) {
  const container = folder.lastElementChild;
  if (container.childElementCount || folder.ariaBusy) return;
  const {dir} = folder.dataset;
  const html = run(6, dir);
  if (!html.startsWith('want\n')) return void (container.innerHTML = html);
  folder.ariaBusy = 'true';
  settle(6, dir).then(html => {
    container.innerHTML = html;
  }, error => {
    folder.open = false;
    notify('Could not load this folder');
    console.error(error);
  }).finally(() => folder.ariaBusy = null);
}
main.addEventListener('toggle', e => {
  if (e.target.id === 'maintainers') {
    // Once opened, the section is filled for every file that is shown.
    maintained = e.target.open;
    if (maintained && e.target.querySelector('[aria-busy]')) maintainers(navigation?.signal);
  }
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
  } else if (!view.content.querySelector('nav') || next.dataset.hash.split('/')[2] === $('#source')?.dataset.hash.split('/')[2]) {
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
  if (target) target.ariaCurrent = 'true';
}
// Opens the commit chosen in the version menu: the same place when that
// commit has it, or else the nearest place it does have.
async function switchTo(commit) {
  try {
    for (const hash of run(2, commit).split('\n')) {
      if (hash && await settle(4, hash)) return void (location.hash = hash);
    }
  } catch (error) {
    console.error(error);
  }
  $('#version').innerHTML = run(14);
  notify('Could not open that version');
}
let navigation;
async function draw() {
  dismiss();
  defining?.abort();
  contents?.abort();
  sought = null;
  query.value = '';
  const hash = location.hash;
  navigation?.abort();
  navigation = new AbortController();
  const {signal} = navigation;
  let slice = '';
  try {
    if (hash.length < 16384) slice = await settle(4, hash, signal);
  } catch (error) {
    if (signal.aborted) return;
    main.innerHTML = '<div class="error" role="alert">Could not load the file index. <button id="retry">Retry</button></div>';
    $('#retry').onclick = draw;
    console.error(error);
    return;
  }
  if (signal.aborted) return;
  query.disabled = $('#bookmarks').disabled = !slice;
  if (!slice) {
    document.title = "Unavailable selection · kex";
    main.innerHTML = '<div class="error">This revision, file or range is unavailable in this release. <a href="#">Open the start page</a></div>';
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
  // A reader who walks the list of references keeps the place in it.
  const walked = $('#uses') ? $('.context').scrollTop : 0;
  showWorkspace(run(kept ? 9 : tree ? 10 : 0, hash), !!kept);
  $('.context').insertAdjacentHTML("afterbegin", run(51));
  $('.context').insertAdjacentHTML("afterbegin", run(15));
  references();
  if ($('#uses')) $('.context').scrollTop = walked;
  $('.context').insertAdjacentHTML('beforeend', run(58));
  // An answer that Wasm already held is drawn by now.
  if (maintained) $('#maintainers [aria-busy]') && maintainers(signal);
  else $('#maintainers')?.removeAttribute('open');
  const {version, path, range, hash: canonical} = $('#source').dataset;
  const commit = canonical.split('/')[2];
  series.set(commit, version);
  if (kept) select(kept, range);
  if (!hash) history.replaceState(null, '', canonical);
  document.title = `${path}:${range} · Linux ${version} · kex`;
  $('#version').innerHTML = run(14);
  $('#release').textContent = version + ' · ' + ('sample' in $('#version').selectedOptions[0].dataset ? 'Sample' : commit.slice(0, 12));
  $('#position').textContent = `${path}:${range}`;
  $('#save').ariaPressed = bookmarks().includes(canonical);
  if (narrow.matches) main.classList.remove('show-tree');
  if (compact.matches) main.classList.remove('show-context');
  $('#wrap').ariaPressed = wrap;
  $('#code').classList.toggle('wrap', wrap);
  // The contents of the text index, so that the first search does not wait for them.
  requestIdleCallback(() => signal.aborted || settle(53, '', signal).catch(() => {}), {timeout:2000});
  showChanges(canonical, commit, signal, showMail(canonical, commit, signal));
  const code = $('#code');
  // The scroll positions read the layout. They are set together at the start of the next
  // frame, when every change of this draw is in the page: the browser then lays the page
  // out once, for the frame it paints, and not once more for each position.
  // `around` is true for what surrounds the code: the tree and the path above it.
  const place = around => requestAnimationFrame(() => {
    if (signal.aborted || !code.isConnected) return;
    if (around) {
      // The page that opened without a selection shows the tree from its top: the README
      // it opens with is the last file of the root.
      if (hash) $('.tree [aria-current=true]')?.scrollIntoView({block:'nearest', inline:'nearest'});
      $('.crumbs').scrollLeft = $('.crumbs').scrollWidth;
    }
    const selected = code.querySelector('.selected');
    if (selected) code.scrollTop = selected.offsetTop - Math.min(144, code.clientHeight * 0.23);
  });
  const waited = slice !== 'ready';
  if (waited) {
    // The person may scroll the tree while the source is on its way.
    place(true);
    code.setAttribute('aria-busy', 'true');
    try {
      const bytes = await object(slice.slice('source '.length), signal);
      if (signal.aborted || !code.isConnected) return;
      upload(bytes);
      if (run(5, canonical) !== 'ready') throw new Error('Invalid source data');
      remember(slice, bytes);
      code.querySelector('.lines').innerHTML = run(7);
    } catch (error) {
      if (signal.aborted || !code.isConnected) return;
      code.innerHTML = '<div class="source-status" role="alert">Could not load source. <button id="retry">Retry</button> <a href="#">Open the start page</a></div>';
      $('#retry').onclick = draw;
      console.error(error);
      return;
    } finally {
      code.removeAttribute('aria-busy');
    }
  }
  place(!waited);
  if (!kept) complete(code.querySelector('.lines'), signal);
  // What every definition lookup reads. It follows the source, so that the first click
  // on a name and the first search do not wait for it.
  settle(61, '', signal).catch(() => {});
}
const numbers = hash => (/:L(\d+)(?:-L(\d+))?$/.exec(hash) ?? []).slice(1).filter(Boolean).map(Number);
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
      extend(lines);
    });
  }));
}
// A long file ends in a link to the lines before or after those on the page. When one comes
// near the view, its lines take its place, so that reading on needs no click.
function extend(lines) {
  const code = lines.parentNode;
  const watch = new IntersectionObserver(entries => {
    for (const {target, isIntersecting} of entries) {
      if (!isIntersecting || !target.isConnected) continue;
      watch.unobserve(target);
      const html = run(16, target.dataset.more);
      if (!html) continue;
      // Lines added above the view move it down by their height: put it back.
      const height = code.scrollHeight, up = target === lines.firstElementChild;
      target.insertAdjacentHTML('afterend', html);
      target.remove();
      if (up) code.scrollTop += code.scrollHeight - height;
      observe();
    }
  }, {root:code, rootMargin:'1200px 0px'});
  const observe = () => lines.querySelectorAll(':scope > .page').forEach(link => watch.observe(link));
  observe();
}
// The name under a point of the code, unless it is a link already. In a comment, a string
// or a file that is not code, most words are prose: there, only a word written as a name
// is one.
function wordAt(x, y) {
  const at = document.caretPositionFromPoint?.(x, y), node = at?.offsetNode;
  const inside = node?.nodeType === Node.TEXT_NODE && node.parentElement;
  if (!inside || !inside.closest('#code code') || inside.closest('a,.kw,.type')) return null;
  const text = node.data, part = /[\w$]/;
  let start = at.offset, end = at.offset;
  while (start > 0 && part.test(text[start - 1])) start--;
  while (end < text.length && part.test(text[end])) end++;
  if (start === end || /\d/.test(text[start])) return null;
  const range = document.createRange();
  range.setStart(node, start);
  range.setEnd(node, end);
  // The nearest caret position can be beside the pointer, such as past the end of a line.
  const box = range.getBoundingClientRect();
  if (x < box.left || x > box.right || y < box.top || y > box.bottom) return null;
  const name = text.slice(start, end);
  const prose = $('#source').dataset.words !== 'names' || !!inside.closest('.comment,.string');
  // Prose refers to the code only where a word is written as a name of it: `task_struct`,
  // `schedule()`, `struct page`, or a word between backquotes.
  const written = /[a-z]/i.test(name) && (name.includes('_') || text[end] === '('
    || text[start - 1] === '`' && text[end] === '`'
    || /\b(struct|union|enum|typedef)\s+$/.test(text.slice(0, start)));
  if (prose && !written) return null;
  // A member of a structure has no definition in the index, but the lines that use it can
  // be listed.
  const member = !prose && /(->|\.)$/.test(text.slice(0, start));
  return {name, range, member};
}
// The path under a point of the code, as Wasm takes it: `<` or `"` and the path of an
// include directive, or a space and a path that other text writes, with the line after a
// colon when it names one. A word without a slash is a path only in prose, and only with
// the ending of a file name: in code it is the member of a structure.
function pathAt(x, y) {
  const at = document.caretPositionFromPoint?.(x, y), node = at?.offsetNode;
  const inside = node?.nodeType === Node.TEXT_NODE && node.parentElement;
  const code = inside && !inside.closest('a') && inside.closest('#code code');
  if (!code) return null;
  // A path can cross the pieces that the line is colored in.
  const nodes = [], text = code.textContent;
  let offset = 0, length = 0;
  for (const walk = document.createTreeWalker(code, NodeFilter.SHOW_TEXT); walk.nextNode();) {
    if (walk.currentNode === node) offset = length + at.offset;
    nodes.push([walk.currentNode, length]);
    length += walk.currentNode.length;
  }
  let start = offset, end = offset, kind = ' ';
  const include = /^\s*(#\s*include(_next)?|\/include\/|\.include)\s*[<"]/.exec(text);
  if (include && offset >= include[0].length) {
    start = include[0].length;
    kind = text[start - 1];
    end = start + text.slice(start).search(/[>"]|$/);
  } else {
    const part = /[\w.\/+-]/;
    while (start > 0 && part.test(text[start - 1])) start--;
    while (end < text.length && part.test(text[end])) end++;
    // The full stop of a sentence, and the root of the tree in a Makefile: `$(srctree)/`.
    while (end > start && text[end - 1] === '.') end--;
    if (text[start] === '/' && !/[)}]/.test(text[start - 1])) return null;
    while (text[start] === '/') start++;
  }
  const name = text.slice(start, end);
  const prose = $('#source').dataset.words !== 'names' || !!inside.closest('.comment,.string');
  if (name.length > 255 || !/[a-z]/i.test(name) || kind === ' ' && !name.includes('/') && !(prose && /\.[a-z]\w*$/i.test(name))) return null;
  const line = kind === ' ' && /^:\d{1,7}\b/.exec(text.slice(end)) || '';
  const range = document.createRange();
  const edge = (set, n) => {
    const [found, before] = nodes.findLast(([, before]) => before <= n);
    set.call(range, found, n - before);
  };
  edge(range.setStart, start);
  edge(range.setEnd, end + line.length);
  const box = range.getBoundingClientRect();
  if (x < box.left || x > box.right || y < box.top || y > box.bottom) return null;
  return {name: kind + name + line, range};
}
// Where the path that `pathAt` found leads in the commit on screen: the answer of Wasm,
// which is empty when the commit has no such file. Until that is known, a promise of it.
function linked({name}) {
  const {hash} = $('#source').dataset;
  const key = hash.split(':L')[0] + '\t' + name;
  if (!held.has(key)) {
    const answer = settle(65, hash + '\t' + name);
    held.set(key, answer);
    answer.then(to => held.set(key, to), () => held.delete(key));
  }
  return held.get(key);
}
// Opens the file that a path names, lists the files when it depends on the architecture,
// or shows the directory in the tree.
function follow(to, x, y) {
  if (!to.startsWith('dir ')) return choose(to, x, y);
  const dir = to.slice(4);
  for (const match of dir.matchAll(/\//g)) openFolder(dir.slice(0, match.index + 1));
  main.classList.remove('show-context', 'hide-tree');
  if (narrow.matches) main.classList.add('show-tree');
  const folder = document.querySelector('details[data-dir="' + CSS.escape(dir) + '"] > summary');
  folder?.scrollIntoView({block:'center'});
  folder?.focus();
}
// What the indexes of the commit on screen hold for a name: `defined` when one defines it,
// `used` when it is a member that files mention, or false. Until that is known, a promise
// of it.
const held = new Map();
function known({name, member}) {
  const key = $('#source').dataset.hash.split('/')[2] + (member ? ' .' : ' ') + name;
  if (!held.has(key)) {
    const answer = settle(63, name).then(async answer => answer === 'known' ? 'defined'
      : member && await settle(64, name) === 'known' && 'used');
    held.set(key, answer);
    // A lookup that failed is made again the next time.
    answer.then(how => held.set(key, how), () => held.delete(key));
  }
  return held.get(key);
}
// Underline the name under the pointer, to show that a click looks it up. A name is
// underlined only once an index is known to hold it: a local variable is not.
let pointing, pointer;
function point() {
  pointing = 0;
  const {target, x, y} = pointer;
  const code = target.isConnected && target.closest('#code code');
  // A path is looked up before the name that is part of it.
  let word = code && pathAt(x, y), how = word && linked(word);
  if (!how) {
    word = code && wordAt(x, y);
    how = word && known(word);
  }
  // Look again when the answer arrives, unless the pointer has moved on by then.
  if (how instanceof Promise) how.then(() => pointer.x === x && pointer.y === y && point(), () => {});
  if (how instanceof Promise || !how) word = null;
  main.classList.toggle('pointing', !!word);
  if (word) CSS.highlights.set('name', new Highlight(word.range));
  else CSS.highlights.delete('name');
}
main.addEventListener('mousemove', e => {
  pointer = {target:e.target, x:e.clientX, y:e.clientY};
  if (window.Highlight && !pointing) pointing = requestAnimationFrame(point);
});
// The definition candidates of `name` for the commit on screen, as the list Wasm draws:
// empty when there are none, `unavailable` when the commit has no definition index.
function definitions(name, signal) {
  return settle(50, name, signal);
}
// A click on a name opens its definition, or lists the candidates near the pointer when
// none of them is the obvious one.
let defining;
// Shows the thread of the mail that a commit links, or another version of
// the same patch series, below the commit. A second click hides it.
async function discussion(button) {
  const article = button.closest('article');
  const id = button.dataset.thread;
  let box = article.querySelector('.thread');
  if (box?.dataset.id === id) return box.remove();
  box?.remove();
  box = document.createElement('div');
  box.className = 'thread';
  box.dataset.id = id;
  box.innerHTML = '<p class="status" aria-busy="true">Reading the thread…</p>';
  article.append(box);
  try {
    const answer = await settle(59, id);
    // Another thread may have been looked up while this one was fetched.
    if (!box.isConnected) return;
    if (answer !== 'ready' || run(59, id) !== 'ready') throw new Error('Mail index unavailable');
    box.innerHTML = run(60);
  } catch (error) {
    if (!box.isConnected) return;
    box.innerHTML = '<p class="status" role="alert">Could not read the thread.</p>';
    console.error(error);
  }
}
// A link to a mail says what the mail index has for that mail: its sender, its date
// and its subject. Each mail costs two shards of the mail index, so a link is filled
// once it is on the screen and not before: the links of a folded list, of a panel that
// is scrolled away or of a hidden Context fetch nothing. The panels are drawn again as
// their data arrives; a mail that was read once is filled in again without a request.
const headers = new Map();
let heading = false;
const onScreen = new IntersectionObserver(entries => {
  for (const entry of entries) {
    if (!entry.isIntersecting) continue;
    entry.target.dataset.shown = '';
    onScreen.unobserve(entry.target);
  }
  mails();
});
async function mails() {
  if (heading || !document.body.classList.contains('threads')) return;
  heading = true;
  try {
    for (;;) {
      const link = main.querySelector('a[data-mail][data-shown]') || [...main.querySelectorAll('a[data-mail]')].find(a => headers.has(a.dataset.mail));
      if (!link) break;
      const id = link.dataset.mail;
      if (!headers.has(id)) {
        try {
          headers.set(id, await settle(70, id) === 'ready' ? run(71, id) : '');
        } catch (error) {
          // The link keeps its plain name, and is asked about again when the panel is drawn again.
          console.error(error);
        }
      }
      for (const a of main.querySelectorAll('a[data-mail]')) {
        if (a.dataset.mail !== id) continue;
        delete a.dataset.mail;
        // The answer is HTML that Wasm escaped.
        if (headers.get(id)) a.innerHTML = headers.get(id);
        else if (headers.has(id)) a.textContent += ' · not in the mail index';
      }
    }
  } finally {
    heading = false;
  }
}
new MutationObserver(() => {
  for (const a of main.querySelectorAll('a[data-mail]:not([data-shown])')) onScreen.observe(a);
  mails();
}).observe(main, {childList:true, subtree:true});
// Fills the Maintainers section: fetches the MAINTAINERS file of the commit
// when Wasm does not hold it yet.
let maintained = false;
async function maintainers(signal) {
  try {
    const answer = await settle(57, '', signal);
    if (signal?.aborted || !$('#maintainers')) return;
    if (answer === 'ready') $('#maintainers').outerHTML = run(58);
    else if ($('#maintainers .status')) $('#maintainers .status').textContent = 'This commit has no MAINTAINERS file.';
  } catch (error) {
    if (signal?.aborted || !$('#maintainers')) return;
    const status = $('#maintainers .status');
    if (!status) return console.error(error);
    status.textContent = 'Could not read MAINTAINERS.';
    status.role = 'alert';
    console.error(error);
  }
  $('#maintainers .status')?.removeAttribute('aria-busy');
}
// The Context section for the name whose references were asked for last,
// below the note and the definition candidates.
function references() {
  $('#uses')?.remove();
  const html = run(56);
  const above = $('#candidates') || $('#limited');
  if (above) above.insertAdjacentHTML('afterend', html);
  else $('.context').insertAdjacentHTML('afterbegin', html);
}
// Counts the lines that mention `name`; with `more`, reads the next files
// that mention it and lists their lines.
let referring;
async function refer(name, more) {
  referring?.abort();
  const {signal} = referring = new AbortController();
  try {
    if (more) run(55);
    const answer = await settle(54, name, signal);
    if (signal.aborted) return;
    if (answer === 'invalid') throw new Error('Index of uses does not fit the commit');
    if (answer === 'ready') references();
  } catch (error) {
    if (signal.aborted) return;
    references();
    notify('Could not load the references');
    console.error(error);
  }
}
async function define(name, x, y) {
  defining?.abort();
  defining = new AbortController();
  const {signal} = defining;
  let html;
  try {
    html = await definitions(name, signal);
  } catch (error) {
    if (!signal.aborted) {
      notify('Could not load definitions');
      console.error(error);
    }
    return;
  }
  if (signal.aborted || html === 'sample') return;
  if (html === 'unavailable') return notify('Definitions are not published for this commit');
  if (!html) return notify(`No definition of ${name} in the index`);
  choose(html, x, y);
}
// Opens the only link of a list from Wasm, or shows the list near the pointer.
function choose(html, x, y) {
  choices.innerHTML = html;
  if (choices.firstElementChild.hasAttribute('data-direct')) return choices.querySelector('a').click();
  choices.hidden = false;
  choices.style.left = Math.max(6, Math.min(x, innerWidth - choices.offsetWidth - 6)) + 'px';
  const below = y + 14 + choices.offsetHeight <= innerHeight;
  choices.style.top = Math.max(6, below ? y + 14 : y - 10 - choices.offsetHeight) + 'px';
  choices.scrollTop = 0;
}
let lookups = 0, pause;
// The path index arrives with the first search. Until then the list holds the other matches and is busy.
let paths, submit;
function search() {
  saved.hidden = true;
  const pending = run(13) !== 'ready';
  // Ask for the path index first, so that the requests are on their way while the list is drawn.
  if (pending) paths ??= settle(13).then(() => {
    if (results.hidden) return;
    search();
    // Enter was pressed while the paths were loading: open the best match for the same words.
    if (submit === query.value) results.querySelector('a')?.click();
  }, error => {
    results.ariaBusy = null;
    // The matches in file contents may have been added below the note.
    const note = $('#paths-status');
    if (note) {
      note.textContent = 'Could not load file paths. Type again to retry.';
      note.role = 'alert';
    }
    console.error(error);
  }).finally(() => paths = null);
  results.innerHTML = run(1, query.value);
  results.hidden = false;
  results.scrollTop = index = 0;
  results.querySelector('a')?.classList.add('chosen');
  // Wait for a pause in typing: every prefix of a Message-ID is one too.
  const turn = ++lookups, text = query.value;
  named(text.trim(), turn);
  clearTimeout(pause);
  pause = setTimeout(() => {
    lookup(text, turn);
    threaded(text, turn);
  }, 150);
  textual(text);
  results.ariaBusy = pending ? 'true' : null;
  if (pending) results.insertAdjacentHTML('beforeend', '<p class="source-status" id="paths-status" role="status">Searching file paths…</p>');
}
// The lines of the shown commit that contain the words in the search box,
// below the other matches. A search that the person typed past is dropped;
// one for the same words goes on while the list is drawn again.
const searching = '<p id="contents" class="source-status" role="status" aria-busy="true">Searching file contents…</p>';
let contents, sought, found, soon;
function textual(text) {
  if (text !== sought) {
    contents?.abort();
    clearTimeout(soon);
    sought = text;
    found = null;
    if (text.trim().length >= 3) soon = setTimeout(() => lines(text), 50);
  } else if (found !== null) {
    results.insertAdjacentHTML('beforeend', found);
  }
}
async function lines(text) {
  const {signal} = contents = new AbortController();
  const shown = () => !signal.aborted && sought === text && !results.hidden;
  try {
    let html = run(52, text);
    if (html === 'unavailable') return;
    if (html.startsWith('want\n')) {
      found = searching;
      if (shown()) results.insertAdjacentHTML('beforeend', found);
      html = await settle(52, text, signal);
    }
    if (signal.aborted) return;
    if (html === 'invalid') throw new Error('Text index does not fit the commit');
    found = html;
    if (!shown()) return;
    $('#contents')?.remove();
    results.insertAdjacentHTML('beforeend', html);
    if (!results.querySelector('.chosen')) results.querySelector('a')?.classList.add('chosen');
  } catch (error) {
    if (signal.aborted) return;
    // The same words are searched for again when they are typed again.
    sought = found = null;
    const note = $('#contents');
    if (note) {
      note.textContent = 'Could not search file contents. Type again to retry.';
      note.role = 'alert';
      note.ariaBusy = null;
    }
    console.error(error);
  }
}
// A name in the search box: list its definition candidates above the other matches, and below
// them the names that start with it. The names read more of the indexes, so they are asked for
// once the definitions and the file paths are here, and only if the same text is still typed:
// their bytes do not hold back the lists that come first.
function named(name, turn) {
  if (!/^[A-Za-z_$][\w$]*$/.test(name)) return;
  let last;
  const first = definitions(name);
  const longer = Promise.allSettled([first, paths]).then(() => turn === lookups ? settle(62, name) : '');
  [first, longer].forEach(async (list, below) => {
    let html;
    try {
      html = await list;
    } catch (error) {
      return console.error(error);
    }
    if (turn !== lookups || results.hidden || html[0] !== '<') return;
    const block = document.createElement('template');
    block.innerHTML = html;
    const rows = [...block.content.firstElementChild.childNodes];
    const links = new Set(rows.map(a => a.hash));
    for (const a of results.querySelectorAll('a')) if (links.has(a.hash)) a.remove();
    if (below && last?.isConnected) return last.after(...rows);
    if (!below) last = rows.at(-1);
    results.querySelector('.chosen')?.classList.remove('chosen');
    results.prepend(...rows);
    results.querySelector('a').classList.add('chosen');
    results.scrollTop = index = 0;
  });
}
// A commit ID, Message-ID or lore URL in the search box: show the commits
// and the files they changed above the ordinary matches.
async function lookup(text, turn) {
  const version = $('#source')?.dataset.hash.split('/')[2];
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
// A Message-ID or an archive link in the search box: the thread of the mail, when the
// mail index has it, whether or not a commit links the mail.
async function threaded(text, turn) {
  if (!document.body.classList.contains('threads') || !text.trim()) return;
  try {
    // The answer is empty for text that is no Message-ID. Another lookup may have taken
    // the place of this one in Wasm while its shards were fetched.
    if (await settle(59, text) !== 'ready' || turn !== lookups || results.hidden || run(59, text) !== 'ready') return;
    const thread = run(60);
    if (!thread.includes('<a ')) return;
    results.insertAdjacentHTML('afterbegin', `<h3>Thread of this mail</h3><div class="thread">${thread}</div>`);
    // The links moved down: the first one is the chosen one again.
    results.querySelector('.chosen')?.classList.remove('chosen');
    results.querySelector('a')?.classList.add('chosen');
    results.scrollTop = index = 0;
  } catch (error) {
    console.error(error);
  }
}
document.addEventListener('scroll', e => {
  if (e.target.id === 'code') e.target.classList.toggle('pan', e.target.scrollLeft > 0);
}, {capture:true, passive:true});
query.onfocus = query.oninput = () => {
  submit = null;
  search();
};
document.addEventListener('keydown', e => {
  if ($('dialog[open]') || e.isComposing || e.metaKey || e.ctrlKey || e.altKey) return;
  if (e.key === 'Escape') {
    dismiss();
    main.classList.remove('show-context','show-tree');
  } else if (e.key === '/' && e.target !== query) {
    e.preventDefault(); query.focus(); query.select();
  } else if (e.target === query) {
    const hits = results.querySelectorAll('a');
    if (e.key === 'Enter' && results.ariaBusy) return void (submit = query.value);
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
  saved.innerHTML = '<h3>Bookmarks</h3>' + (bookmarks().map(hash => run(3, hash)).join('') || '<p>No bookmarks</p>');
  saved.hidden = !open;
};
$('#helpButton').onclick = () => $('#guide').showModal();
main.onchange = e => {
  if (e.target.id === 'version') switchTo(e.target.value);
  if (e.target.id === 'outline' && e.target.value) location.hash = e.target.value;
};
document.addEventListener('click', async e => {
  if (e.target.dataset?.switch) return switchTo(e.target.dataset.switch);
  if (e.target.dataset?.thread) {
    if (!e.target.closest('#results')) return discussion(e.target);
    // Another version of the series, from the thread in the search results.
    query.value = e.target.dataset.thread;
    return search();
  }
  if (e.target.id === 'more-uses') {
    e.target.disabled = true;
    e.target.textContent = 'Reading files…';
    return refer($('#uses').dataset.name, true);
  }
  const target = e.target.closest('a,button');
  if (!e.target.closest('#search,#saved,#bookmarks,#choices') || target?.matches('.popup a')) dismiss();
  if (!target) {
    const plain = !e.button && !e.shiftKey && !e.ctrlKey && !e.metaKey && !e.altKey && getSelection().isCollapsed;
    const path = plain && pathAt(e.clientX, e.clientY);
    const to = path && await Promise.resolve(linked(path)).catch(() => '');
    if (to) return follow(to, e.clientX, e.clientY);
    const word = plain && wordAt(e.clientX, e.clientY);
    // A name is a link only when an index holds it.
    const how = word && await Promise.resolve(known(word)).catch(() => false);
    if (how === 'defined') define(word.name, e.clientX, e.clientY);
    if (how) refer(word.name);
    return;
  }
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
    case 'theme': {
      const dark = target.ariaChecked !== 'true';
      if (dark) delete document.documentElement.dataset.theme;
      else document.documentElement.dataset.theme = 'light';
      target.ariaChecked = dark;
      // Without storage the choice holds until the page is closed.
      try { localStorage.setItem('kex:theme', dark ? 'dark' : 'light'); } catch {}
      break;
    }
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
  const [{instance}, releases] = await Promise.all([
    WebAssembly.instantiateStreaming(fetch('kex.wasm')),
    fetch(site + 'releases').then(response => {
      if (!response.ok) throw new Error('Release list unavailable');
      return response.arrayBuffer();
    }),
  ]);
  wasm = instance.exports;
  upload(new Uint8Array(releases));
  if (run(11) !== 'ok') throw new Error('Invalid release list');
  // Threads are offered when the release list names a mail index.
  document.body.classList.toggle('threads', run(59) === 'ready');
  history.scrollRestoration = 'manual';
  window.onhashchange = draw;
  await draw();
} catch (error) {
  main.textContent = 'Could not load kex. Reload the page or check the WebAssembly build and the published data.';
  console.error(error);
}
