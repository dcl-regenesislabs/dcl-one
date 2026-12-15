#!/usr/bin/env node
// Drives the preview page in headless Chrome over the DevTools protocol the way a host would: waits
// for the page's `load` (or `error`) message, posts controller requests through `postMessage`, and
// saves the canvas and the screenshot the page returned. Needs `?debug=1` on the url (the page then
// keeps its host messages in `window.__messages`) and a WebGPU-capable Chrome.
//
//   node tools/contract-check.mjs "<url>" [seconds] [outPrefix] [--scenario <file.json>]
//
// With `--scenario` the page is driven through the file's steps instead, and the exit code is 0 only
// when every expectation holds (see tools/scenarios/); a step that returns a PNG data url (a
// screenshot) saves it as `<outPrefix>-step<index>.png`. A scenario is
//   { "query": "<appended to the url>", "steps": [...], "expect": [{ "step": <index>, ... }] }
// (and an optional `"deviceScaleFactor"`, the screen's pixel ratio, 1 by default)
// with these steps, each of which has a result that the expectations read:
//   { "update": { } }                  posts an `update` message; no result
//   { "update": { }, "blob": "<repo path>", "category": "hat", "id": "<definition id>" }
//                                      the same, its `blob` option a wearable of that file for both
//                                      body shapes, in `category` (default `hat`), under `id`
//                                      (default the file's name); with `"emote": true` an emote of
//                                      that file. `window.__sentAt` is when the update was posted
//                                      (`performance.now()`), for a probe that times the answer
//   { "update": { }, "blobs": [{ "file": "<repo path>", "category": "hat", "id": "<id>", "bodyShape": "BaseMale" }] }
//                                      the same, its `blobs` option one such wearable per entry (for
//                                      both body shapes unless `bodyShape` names one). A step may
//                                      have both `blob` and `blobs`; `"broken": true` (on the step
//                                      for its `blob`, or on an entry, which then needs no `file`)
//                                      sends bytes that are not a model
//                                      With `"files": [...]` in place of `blob`'s path, the draft
//                                      holds every one of those files, its model the `.glb`
//                                      (an emote and its sound)
//   { "blobFrom": "<repo path>" }      a `blob:` url in the page for that file's bytes
//   { "drag": { "from": [x, y], "by": [dx, dy], "steps": 10, "holdMs": 300, "release": true } }
//                                      a left-button drag over the page: pressed at `from`
//                                      (fractions of the window), moved by `by` pixels in `steps`
//                                      moves a frame apart, held still `holdMs`, then let go (a
//                                      flick when `holdMs` is 0); no result
//   { "call": [ns, method, ...args] }  a controller request: its result, or the error it rejects with
//   { "probe": "<expression>" }        the expression's value in the page (it may return a promise)
//   { "waitMs": <ms> }                 pauses; no result
// and these expectations: `equals` (deep equality with the result), `resolves` (the call answered
// without an error, whatever its value), `rejects` (the call's error message contains the text),
// `sameAs` (the result equals another step's: two screenshots are the same bytes), `differsFrom`
// (the result is not another step's) and `alphaZero` (the result is a PNG data url whose listed
// pixels, any of `corners`, `bottomRow`, `edges` (all four borders) and `topFifth` (the top fifth
// of the rows), are fully transparent) and `alphaSome` (some of the listed pixels are not:
// something is drawn there).
//
// `CHROME_PATH` names the browser (default: Windows Chrome from WSL). Each console line that
// mentions a panic, an exception, an error or a command is printed at the end.
import { spawn, spawnSync } from 'node:child_process';
import { deepStrictEqual } from 'node:assert/strict';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const args = process.argv.slice(2);
const scenarioAt = args.indexOf('--scenario');
const scenarioFile = scenarioAt >= 0 ? args.splice(scenarioAt, 2)[1] : null;
if (scenarioAt >= 0 && !scenarioFile) {
  console.error('--scenario needs a file');
  process.exit(2);
}
const scenario = scenarioFile ? JSON.parse(readFileSync(scenarioFile, 'utf8')) : null;
const [pageUrl, secondsArg, outArg] = args;
if (!pageUrl) {
  console.error('usage: contract-check.mjs <url> [seconds] [outPrefix] [--scenario <file.json>]');
  process.exit(2);
}
const url = scenario?.query ? `${pageUrl}${pageUrl.includes('?') ? '&' : '?'}${scenario.query}` : pageUrl;
const seconds = Number(secondsArg || 30);
const out = outArg || 'contract-check';
const chromePath = process.env.CHROME_PATH || '/mnt/c/Program Files/Google/Chrome/Application/chrome.exe';
const port = Number(process.env.CDP_PORT || 9333);

const chrome = spawn(chromePath, [
  // HEADED=1 opens a real window (what the screen composites), otherwise headless
  ...(process.env.HEADED ? [] : ['--headless=new']),
  '--enable-unsafe-webgpu', '--no-first-run', '--no-default-browser-check',
  '--autoplay-policy=no-user-gesture-required',
  // a test browser never plays sound on the machine it runs on; UNMUTE=1 to listen
  ...(process.env.UNMUTE ? [] : ['--mute-audio']),
  // keep cross-origin iframes in the page's process, so their console reaches this one listener;
  // SITE_ISOLATION=1 keeps Chrome's default process-per-site instead (compositing then matches a
  // headed browser, but an iframe's console is not captured)
  ...(process.env.SITE_ISOLATION ? [] : ['--disable-features=site-per-process']),
  `--user-data-dir=${process.env.CHROME_PROFILE || 'C:\\Users\\Public\\dcl-preview-chrome-profile'}`,
  `--remote-debugging-port=${port}`, `--window-size=${process.env.WINDOW || '512,768'}`,
  // CHROME_EXTRA_ARGS: more flags, space-separated (for example a GPU backend selection)
  ...(process.env.CHROME_EXTRA_ARGS ? process.env.CHROME_EXTRA_ARGS.split(' ').filter(Boolean) : []),
  'about:blank',
], { stdio: 'ignore' });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const profile = process.env.CHROME_PROFILE || 'C:\\Users\\Public\\dcl-preview-chrome-profile';
// Windows Chrome launched from WSL outlives the killed launcher: end every process that uses this
// run's profile (and only those), and wait for it, so no browser keeps running after the check
const finish = (code) => {
  chrome.kill();
  if (process.platform === 'linux' && chromePath.startsWith('/mnt/')) {
    const dir = profile.split('\\').pop();
    const ps = `Get-CimInstance Win32_Process -Filter "Name='chrome.exe'" | Where-Object { $_.CommandLine -like '*${dir}*' } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }`;
    spawnSync('/mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe', ['-NoProfile', '-Command', ps], { stdio: 'ignore' });
  }
  process.exit(code);
};
process.on('SIGINT', () => finish(130));
process.on('SIGTERM', () => finish(143));

let targets;
for (let i = 0; i < 40 && !targets; i++) {
  try { targets = await (await fetch(`http://127.0.0.1:${port}/json`)).json(); } catch { await sleep(250); }
}
if (!targets) { console.error('no debugger on', port); finish(1); }
const ws = new WebSocket(targets.find((t) => t.type === 'page').webSocketDebuggerUrl);
await new Promise((r) => (ws.onopen = r));
let id = 0;
const pending = new Map();
const logs = [];
const send = (method, params = {}) => new Promise((res) => { const i = ++id; pending.set(i, res); ws.send(JSON.stringify({ id: i, method, params })); });
ws.onmessage = (m) => {
  const d = JSON.parse(m.data);
  if (d.id && pending.has(d.id)) { pending.get(d.id)(d.result); pending.delete(d.id); return; }
  if (d.method === 'Runtime.consoleAPICalled') logs.push(`[${d.params.type}] ${d.params.args.map((a) => a.value ?? a.description ?? '').join(' ').replace(/%c/g, '').replace(/ color: whitesmoke.*$/, '')}`);
  if (d.method === 'Runtime.exceptionThrown') logs.push(`[exception] ${d.params.exceptionDetails.text} ${d.params.exceptionDetails.exception?.description ?? ''}`);
};
await send('Runtime.enable'); await send('Page.enable'); await send('Network.enable');
await send('Network.setCacheDisabled', { cacheDisabled: true });
// a scenario's `deviceScaleFactor` (default 1) is the screen's pixel ratio
{ const [w, h] = (process.env.WINDOW || '512,768').split(',').map(Number); await send('Emulation.setDeviceMetricsOverride', { width: w, height: h, deviceScaleFactor: scenario?.deviceScaleFactor ?? 1, mobile: false }); }
// INIT_JS runs before the page's own scripts in every document (to hide `navigator.gpu`, say)
if (process.env.INIT_JS) await send('Page.addScriptToEvaluateOnNewDocument', { source: process.env.INIT_JS });
await send('Page.navigate', { url });
// TIMELINE (comma-separated seconds after navigation) captures the page at each, as
// `<outPrefix>-t<seconds>.png`: a host page's playback over time, whether or not it reports `load`
for (const t of (process.env.TIMELINE || '').split(',').filter(Boolean).map(Number)) {
  setTimeout(async () => {
    const shot = await send('Page.captureScreenshot', { format: 'png' });
    if (shot?.data) writeFileSync(`${out}-t${t}.png`, Buffer.from(shot.data, 'base64'));
  }, t * 1000);
}
const evaluate = async (expression) => (await send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true })).result?.value;

// PROBE_EARLY=1 starts PROBE_JS as soon as the page is evaluable instead of at the end, for a
// probe that waits for an event itself (the page's `load`, say) and records what follows it
let earlyProbe = null;
if (process.env.PROBE_EARLY && process.env.PROBE_JS) {
  await sleep(300);
  earlyProbe = evaluate(process.env.PROBE_JS);
}
const deadline = Date.now() + seconds * 1000;
let loaded = false;
while (Date.now() < deadline) {
  await sleep(500);
  // a host page without `window.__messages` (a real embedding site) just runs out the clock
  if (await evaluate("Array.isArray(window.__messages) && window.__messages.some(m => m.type === 'load' || m.type === 'error')")) { loaded = true; break; }
}
console.log('LOADED', loaded, 'after', Math.round((seconds * 1000 - (deadline - Date.now())) / 100) / 10, 's');

// a scenario's `blobFrom` paths are relative to the repository root
const repoRoot = (() => {
  for (let dir = dirname(fileURLToPath(import.meta.url)); ; dir = dirname(dir)) {
    if (existsSync(resolve(dir, '.git')) || dirname(dir) === dir) return dir;
  }
})();

// like `evaluate`, but an exception in the page throws, so the step fails with its message
async function evaluateStrict(expression) {
  const reply = await send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true });
  if (reply?.exceptionDetails) throw new Error(reply.exceptionDetails.exception?.description ?? reply.exceptionDetails.text);
  return reply?.result?.value;
}

// the result of one step: `{ value }`, or `{ error }` for a controller call that rejected
async function runStep(step) {
  if ('update' in step && ('blob' in step || 'files' in step || 'blobs' in step)) {
    // the update's `blob` option: a wearable whose one file is that repository file, in the shape
    // Sites' creators pages build for a draft (toWearableWithBlobs), its id the file's name, as each
    // draft has its own, or the step's `id` (an unsaved model file's is `<item id>:<hashes>`); its
    // `blobs` option several such drafts, worn together. A draft with `"broken": true` has bytes
    // that are not a model
    const entryOf = (entry) => {
      if (entry.files && !entry.files.some((path) => path.endsWith('.glb'))) throw new Error(`a draft's files need a .glb model: ${JSON.stringify(entry.files)}`);
      const paths = entry.files || [entry.file];
      const name = (paths.find((path) => path?.endsWith('.glb')) ?? paths[0])?.split('/').pop() ?? 'broken.glb';
      const bytes = entry.broken ? Buffer.from('glTF this is not a model').toString('base64')
        : readFileSync(resolve(repoRoot, entry.files ? paths.find((path) => path.endsWith('.glb')) : entry.file)).toString('base64');
      // the draft's other files (an emote's sound), beside its model
      const extra = (entry.files || []).filter((path) => !path.endsWith('.glb'))
        .map((path) => ({ key: path.split('/').pop(), bytes: readFileSync(resolve(repoRoot, path)).toString('base64') }));
      return { ...entry, name, bytes, extra, id: entry.id || name.replace(/\.[^.]*$/, '') };
    };
    const blob = 'blob' in step || 'files' in step
      ? entryOf({ file: step.blob, files: step.files, category: step.category, id: step.id, emote: step.emote, broken: step.broken }) : null;
    const blobs = (step.blobs || []).map(entryOf);
    await evaluateStrict(`(() => {
      const bytesOf = (b64) => fetch('data:application/octet-stream;base64,' + b64).then((r) => r.blob());
      const definition = (entry) => Promise.all([bytesOf(entry.bytes), ...(entry.extra || []).map((file) => bytesOf(file.bytes))]).then(([blob, ...others]) => {
        const representation = { bodyShapes: entry.bodyShape ? ['urn:decentraland:off-chain:base-avatars:' + entry.bodyShape]
          : ['urn:decentraland:off-chain:base-avatars:BaseMale', 'urn:decentraland:off-chain:base-avatars:BaseFemale'],
          mainFile: entry.name, contents: [{ key: entry.name, blob }, ...(entry.extra || []).map((file, i) => ({ key: file.key, blob: others[i] }))] };
        return entry.emote
          ? { id: entry.id, name: '', description: '', image: '', thumbnail: '', i18n: [], emoteDataADR74: { category: 'dance', tags: [], loop: false, representations: [representation] } }
          : { id: entry.id, name: '', description: '', image: '', thumbnail: '', i18n: [],
            data: { category: entry.category || 'hat', hides: [], replaces: [], removesDefaultHiding: [], tags: [],
              representations: [{ ...representation, overrideHides: [], overrideReplaces: [] }],
              blockVrmExport: false, outlineCompatible: true } };
      });
      const blob = ${JSON.stringify(blob)};
      return Promise.all([blob ? definition(blob) : null, Promise.all(${JSON.stringify(blobs)}.map(definition))]).then(([one, many]) => {
        const options = { ...${JSON.stringify(step.update)} };
        if (one) options.blob = one;
        if (${'blobs' in step}) options.blobs = many;
        window.__sentAt = performance.now();
        window.postMessage({ type: 'update', payload: { options } }, '*');
      });
    })()`);
    return {};
  }
  if ('update' in step) {
    await evaluateStrict(`window.postMessage({ type: 'update', payload: { options: ${JSON.stringify(step.update)} } }, '*')`);
    return {};
  }
  if ('blobFrom' in step) {
    const bytes = readFileSync(resolve(repoRoot, step.blobFrom)).toString('base64');
    return { value: await evaluateStrict(`fetch('data:application/octet-stream;base64,${bytes}').then((r) => r.blob()).then((b) => URL.createObjectURL(b))`) };
  }
  if ('call' in step) {
    const [namespace, method, ...params] = step.call;
    const reply = await evaluateStrict(`new Promise((done) => {
      const id = 'scenario' + Math.random().toString(36).slice(2);
      const listen = (e) => {
        if (e.data?.type !== 'controller_response' || e.data.payload?.id !== id) return;
        window.removeEventListener('message', listen);
        done(e.data.payload);
      };
      window.addEventListener('message', listen);
      window.postMessage({ type: 'controller_request', payload: { id, namespace: ${JSON.stringify(namespace)}, method: ${JSON.stringify(method)}, params: ${JSON.stringify(params)} } }, '*');
      setTimeout(() => done({ ok: false, error: 'no reply within 20 s' }), 20000);
    })`);
    return reply.ok ? { value: reply.result } : { error: reply.error };
  }
  if ('probe' in step) return { value: await evaluateStrict(step.probe) };
  if ('drag' in step) {
    const { from = [0.5, 0.5], by = [0, 0], steps = 10, holdMs = 300, release = true } = step.drag;
    const [w, h] = (process.env.WINDOW || '512,768').split(',').map(Number);
    const [x0, y0] = [w * from[0], h * from[1]];
    const mouse = (type, x, y, extra = {}) => send('Input.dispatchMouseEvent', { type, x, y, button: 'left', ...extra });
    await mouse('mouseMoved', x0, y0, { button: 'none' });
    await mouse('mousePressed', x0, y0, { buttons: 1, clickCount: 1 });
    for (let i = 1; i <= steps; i++) {
      await mouse('mouseMoved', x0 + (by[0] * i) / steps, y0 + (by[1] * i) / steps, { buttons: 1 });
      await sleep(16);
    }
    await sleep(holdMs);
    if (release) await mouse('mouseReleased', x0 + by[0], y0 + by[1], { buttons: 0, clickCount: 1 });
    return {};
  }
  if ('waitMs' in step) { await sleep(step.waitMs); return {}; }
  throw new Error(`unknown step ${JSON.stringify(step)}`);
}

// the alpha of a PNG data url's `corners`, `bottomRow`, `edges` and `topFifth` pixels, decoded in the page: the
// highest, and how many of those checked are not fully transparent
const PIXEL_SETS = ['corners', 'bottomRow', 'topFifth', 'edges'];
async function alphaOf(dataUrl, which) {
  if (typeof dataUrl !== 'string' || !dataUrl.startsWith('data:image/png')) throw new Error('not a PNG data url');
  // a misspelled set would check no pixel and pass
  const sets = [which].flat();
  const unknown = sets.filter((name) => !PIXEL_SETS.includes(name));
  if (!sets.length || unknown.length) throw new Error(`unknown pixel set ${JSON.stringify(unknown)}: use ${PIXEL_SETS.join(', ')}`);
  const seen = await evaluateStrict(`new Promise((done, fail) => {
    const img = new Image();
    img.onerror = () => fail(new Error('the PNG does not decode'));
    img.onload = () => {
      const c = document.createElement('canvas');
      c.width = img.width; c.height = img.height;
      const g = c.getContext('2d');
      g.drawImage(img, 0, 0);
      const { data } = g.getImageData(0, 0, c.width, c.height);
      const w = c.width, h = c.height, which = ${JSON.stringify(which)};
      const points = [];
      if (which.includes('corners')) points.push([0, 0], [w - 1, 0], [0, h - 1], [w - 1, h - 1]);
      if (which.includes('bottomRow')) for (let x = 0; x < w; x++) points.push([x, h - 1]);
      if (which.includes('topFifth')) for (let y = 0; y < Math.floor(h / 5); y++) for (let x = 0; x < w; x++) points.push([x, y]);
      if (which.includes('edges')) {
        for (let x = 0; x < w; x++) points.push([x, 0], [x, h - 1]);
        for (let y = 0; y < h; y++) points.push([0, y], [w - 1, y]);
      }
      let max = 0, count = 0;
      for (const [x, y] of points) { const a = data[(y * w + x) * 4 + 3]; if (a) count++; max = Math.max(max, a); }
      done({ max, count, checked: points.length });
    };
    img.src = ${JSON.stringify(dataUrl)};
  })`);
  if (!seen?.checked) throw new Error('no pixel was checked');
  return seen;
}

if (scenario) {
  let failures = 0;
  if (!loaded) { console.log('FAIL the page never reported load'); failures++; }
  const results = [];
  for (const [i, step] of scenario.steps.entries()) {
    try {
      results.push(loaded ? await runStep(step) : {});
    } catch (e) {
      failures++;
      results.push({ error: String(e?.message ?? e) });
      console.log(`FAIL step ${i} threw`, results[i].error);
    }
    console.log(`step ${i}`, JSON.stringify(step).slice(0, 100), '->', JSON.stringify(results[i]).slice(0, 300));
    // a screenshot a step returned is kept as `<outPrefix>-step<index>.png`
    const png = results[i].value;
    if (typeof png === 'string' && png.startsWith('data:image/png;base64,')) writeFileSync(`${out}-step${i}.png`, Buffer.from(png.split(',')[1], 'base64'));
  }
  for (const want of scenario.expect || []) {
    const got = results[want.step] || {};
    try {
      if ('equals' in want) deepStrictEqual(got.value, want.equals);
      if ('resolves' in want && !('value' in got)) throw new Error(`rejected with ${JSON.stringify(got.error)}`);
      if ('rejects' in want && !String(got.error ?? '').includes(want.rejects)) throw new Error(`rejected with ${JSON.stringify(got.error)}`);
      // two rejected steps have no value each: that is not the same picture
      if ('sameAs' in want && (got.value === undefined || got.value !== (results[want.sameAs] || {}).value)) {
        // a screenshot's data url runs to megabytes: only whether the two differ is printed
        const other = (results[want.sameAs] || {}).value;
        throw new Error(`differs from step ${want.sameAs} (${String(got.value).length} and ${String(other).length} characters)`);
      }
      if ('differsFrom' in want && (got.value === undefined || got.value === (results[want.differsFrom] || {}).value)) {
        throw new Error(`the same as step ${want.differsFrom}`);
      }
      if ('alphaZero' in want) {
        const seen = await alphaOf(got.value, want.alphaZero);
        if (seen.max !== 0) throw new Error(`alpha up to ${seen.max} at ${seen.count} of ${seen.checked} pixels`);
      }
      if ('alphaSome' in want) {
        const seen = await alphaOf(got.value, want.alphaSome);
        if (seen.count === 0) throw new Error(`all ${seen.checked} pixels are transparent`);
      }
      console.log('PASS step', want.step, JSON.stringify(want));
    } catch (e) {
      failures++;
      console.log('FAIL step', want.step, JSON.stringify(want), String(e?.message ?? e).slice(0, 200), 'got', JSON.stringify(got).slice(0, 300));
    }
  }
  const page = await send('Page.captureScreenshot', { format: 'png' });
  if (page?.data) writeFileSync(`${out}-page.png`, Buffer.from(page.data, 'base64'));
  console.log(failures ? `SCENARIO FAILED (${failures})` : 'SCENARIO PASSED');
  ws.close();
  finish(failures ? 1 : 0);
}

const requests = [
  { id: 'r1', namespace: 'scene', method: 'getMetrics', params: [] },
  { id: 'r2', namespace: 'emote', method: 'isPlaying', params: [] },
  { id: 'r3', namespace: 'scene', method: 'changeCameraPosition', params: [{ alpha: 0.6 }] },
  { id: 'r4', namespace: 'scene', method: 'getScreenshot', params: [256, 384] },
  { id: 'r5', namespace: 'emote', method: 'goTo', params: [1] },
];
// REQUESTS (json array) replaces the default requests; `{ "wait": ms }` items pause between them
const script = process.env.REQUESTS ? JSON.parse(process.env.REQUESTS) : requests;
for (const r of script) {
  if (r.wait) { await sleep(r.wait); continue; }
  await evaluate(`window.postMessage({ type: 'controller_request', payload: ${JSON.stringify(r)} }, '*')`);
}
await sleep(6000);
const messages = await evaluate("JSON.stringify((window.__messages || []).map(m => m.type === 'controller_response' && m.payload.ok && typeof m.payload.result === 'string' && m.payload.result.startsWith('data:image') ? { ...m, payload: { ...m.payload, result: `data:image… (${m.payload.result.length} chars)` } } : m))");
console.log('MESSAGES', messages);
const shot = await evaluate("((window.__messages || []).find(m => m.type === 'controller_response' && m.payload.id === 'r4') || {}).payload?.result?.split(',')[1] || ''");
if (shot) writeFileSync(`${out}-screenshot.png`, Buffer.from(shot, 'base64'));
const canvas = await evaluate("(() => { const c = document.querySelector('canvas'); return c ? c.toDataURL('image/png').split(',')[1] : ''; })()");
console.log('FRAMES', await evaluate("JSON.stringify([...document.querySelectorAll('iframe')].map(f => { const r = f.getBoundingClientRect(); return { src: f.src.slice(0, 120), w: Math.round(r.width), h: Math.round(r.height), display: getComputedStyle(f).display, visibility: getComputedStyle(f).visibility }; }))"));
if (canvas) writeFileSync(`${out}-canvas.png`, Buffer.from(canvas, 'base64'));
// `PROBE_JS` is evaluated in the page at the end and printed, for a host page's own state; the page
// itself is also captured (`<outPrefix>-page.png`), which shows a host's overlays even where WebGPU
// canvases come out black in headless mode
if (process.env.PROBE_JS) console.log('PROBE', await (earlyProbe ?? evaluate(process.env.PROBE_JS)));
const page = await send('Page.captureScreenshot', { format: 'png' });
if (page?.data) writeFileSync(`${out}-page.png`, Buffer.from(page.data, 'base64'));
console.log(logs.filter((l) => /panic|exception|ERROR|WARN|->|<-|emote "/.test(l)).join('\n'));
ws.close();
finish(0);
