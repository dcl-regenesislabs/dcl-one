// Run with node --experimental-vm-modules --test tools/preview-boot.test.mjs.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import { createContext, SourceTextModule, SyntheticModule } from 'node:vm';

const previewSource = await readFile(new URL('../web/preview.js', import.meta.url), 'utf8');
const cacheSource = await readFile(new URL('../../bevy-explorer/source/deploy/web/engine/content_cache.js', import.meta.url), 'utf8');

// tools/package.py writes the published build's content-hashed names into FILES.
const PACKAGED = { 'pkg/': './pkg.0123456789abcdef/', 'pkg-gl/': './pkg-gl.fedcba9876543210/' };

async function preview(backend, missingCache = false, files = null, initialise = async () => {}, query = '&disableDefaultEmotes=true', fetchFor = null, stored = {}) {
  const messages = [];
  const imports = [];
  const trims = [];
  const fetches = [];
  const commands = [];
  const listeners = {};
  // the view switcher and its buttons: a click runs the page's own listener; attributes are kept
  const button = () => ({
    clicks: [], attributes: {},
    addEventListener(type, listener) { if (type === 'click') this.clicks.push(listener); },
    setAttribute(name, value) { this.attributes[name] = String(value); },
    removeAttribute(name) { delete this.attributes[name]; },
    classList: { toggle() {} },
  });
  const elements = { switcher: button(), 'show-item': button(), 'show-avatar': button() };
  let started = false;
  let onEngineEvent = null;
  const window = {
    innerWidth: 700, innerHeight: 700,
    addEventListener(type, listener) { listeners[type] = listener; },
    postMessage(message) { messages.push(message); },
  };
  window.parent = window;
  const location = new URL(`https://preview.invalid/?backend=${backend}${query}`);
  const context = createContext({
    window, location, navigator: {}, URL, URLSearchParams, setTimeout, clearTimeout, performance,
    fetch: async (...args) => { fetches.push(args); return (fetchFor && await fetchFor(...args)) || { fetched: args }; },
    document: {
      body: { classList: { toggle() {} } },
      documentElement: { style: { setProperty() {} } },
      getElementById(id) { return elements[id] ?? null; },
    },
    console: { log() {}, warn() {}, error() {} },
    // the page's storage, as an earlier visit left it
    localStorage: {
      getItem: (key) => (key in stored ? stored[key] : null),
      setItem: (key, value) => { stored[key] = String(value); },
    },
  });
  const source = files ? previewSource.replace('const FILES = null;', `const FILES = ${JSON.stringify(files)};`) : previewSource;
  assert.notEqual(source.includes('const FILES = null;'), Boolean(files));
  const module = new SourceTextModule(source, {
    context,
    initializeImportMeta(meta) { meta.url = 'https://preview.invalid/preview.js'; },
    async importModuleDynamically(url) {
      imports.push(url);
      let dependency;
      if (url.endsWith('/content_cache.js')) {
        if (missingCache) throw new Error('cache helper unavailable');
        dependency = new SourceTextModule(cacheSource, { context });
      } else {
        assert.match(url, /\/dcl_avatar_preview\.js$/);
        dependency = new SyntheticModule(['default', 'start', 'preview_command'], function () {
          this.setExport('default', initialise);
          this.setExport('start', (canvas, baseDomain, onEvent) => {
            onEngineEvent = onEvent;
            assert.equal(typeof window.__contentCacheTrim, 'function');
            assert.equal(typeof window.__contentCacheTouch, 'function');
            trims.push(window.__contentCacheTrim(1024, false, []));
            started = true;
          });
          this.setExport('preview_command', (json) => { commands.push(JSON.parse(json)); });
        }, { context });
      }
      await dependency.link(() => assert.fail('unexpected static import'));
      await dependency.evaluate();
      return dependency;
    },
  });
  await module.link(() => assert.fail('unexpected static import'));
  await module.evaluate();
  // a host's `update` message; the page's listener is async, so wait for the apply it starts
  const update = async (options) => {
    await listeners.message({ data: { type: 'update', payload: { options } } });
    await new Promise((resolve) => setTimeout(resolve, 0));
  };
  // a host's controller request; the page answers with `controller_response`
  const request = (namespace, method, params = []) => {
    const id = `host${messages.length}`;
    listeners.message({ data: { type: 'controller_request', payload: { id, namespace, method, params } } });
    return id;
  };
  // a plain copy: the page's objects come from the test's own realm, which deepStrictEqual tells apart
  const response = (id) => {
    const reply = messages.find((message) => message.type === 'controller_response' && message.payload.id === id);
    return reply && JSON.parse(JSON.stringify(reply.payload));
  };
  const engine = (event) => onEngineEvent(JSON.stringify(event));
  const click = (id) => elements[id].clicks.forEach((listener) => listener());
  // the switcher as a visitor reads it: the view it marks and the button checked
  const switcher = () => ({
    view: elements.switcher.attributes['data-view'],
    item: elements['show-item'].attributes['aria-checked'],
    avatar: elements['show-avatar'].attributes['aria-checked'],
  });
  return { boot: () => module.namespace.boot({ canvas: '#preview' }), messages, commands, update, request, response, engine, click, switcher, stored, imports, trims, fetches, started: () => started };
}

for (const backend of ['webgpu', 'webgl2']) {
  test(`${backend} installs the cache page functions before starting without a service worker`, async () => {
    const page = await preview(backend);
    await page.boot();
    assert.equal(page.started(), true);
    assert.equal(await page.trims[0], null);
    const directory = backend === 'webgpu' ? 'pkg' : 'pkg-gl';
    assert.deepEqual(page.imports, [
      `https://preview.invalid/${directory}/content_cache.js`,
      `https://preview.invalid/${directory}/dcl_avatar_preview.js`,
    ]);
  });

  test(`${backend} loads the published build's content-hashed module`, async () => {
    const page = await preview(backend, false, PACKAGED);
    await page.boot();
    assert.equal(page.started(), true);
    const directory = PACKAGED[backend === 'webgpu' ? 'pkg/' : 'pkg-gl/'].slice(2);
    assert.deepEqual(page.imports, [
      `https://preview.invalid/${directory}content_cache.js`,
      `https://preview.invalid/${directory}dcl_avatar_preview.js`,
    ]);
  });
}

test('a missing cache helper reports a host error before starting the engine', async () => {
  const page = await preview('webgpu', true);
  await assert.rejects(page.boot(), /cache helper unavailable/);
  assert.equal(page.started(), false);
  assert.ok(page.messages.some(message => message.type === 'error'));
});

test('a failed module download is tried once more without the cache', async () => {
  const calls = [];
  const page = await preview('webgpu', false, null, async (source) => {
    calls.push(source);
    if (calls.length === 1) throw new TypeError('WebAssembly compilation aborted');
  });
  await page.boot();
  assert.equal(calls.length, 2);
  assert.equal(page.fetches.length, 1);
  const [url, options] = page.fetches[0];
  assert.equal(String(url), 'https://preview.invalid/pkg/dcl_avatar_preview_bg.wasm');
  assert.equal(options.cache, 'no-store');
  assert.deepEqual(Object.keys(options), ['cache']);
  assert.equal((await calls[1]).fetched, page.fetches[0]);
  assert.equal(page.started(), true);
  assert.equal(page.messages.some(message => message.type === 'error'), false);
});

test('the second failure is reported', async () => {
  let attempts = 0;
  const page = await preview('webgpu', false, null, async () => { attempts += 1; throw new TypeError('WebAssembly compilation aborted'); });
  await assert.rejects(page.boot(), /WebAssembly compilation aborted/);
  assert.equal(attempts, 2);
  assert.equal(page.started(), false);
  const errors = page.messages.filter(message => message.type === 'error');
  assert.equal(errors.length, 1);
  assert.match(errors[0].payload.message, /^renderer failed to start/);
});

// the emote commands the page sent to the engine, in order
const emoteCommands = (commands) => commands.filter(command => command.op === 'emote' || command.op === 'stopEmote');

test('an update replaces the one before it', async () => {
  const page = await preview('webgpu', false, null, async () => {}, '&emote=dance');
  await page.boot();
  await page.update({ emote: 'wave' });
  await page.update({});
  const emotes = emoteCommands(page.commands).filter(command => command.op === 'emote');
  assert.equal(emotes.length, 3);
  assert.match(emotes.at(-1).urn, /dance/);
});

test("an undefined key in an update clears the URL's value", async () => {
  const page = await preview('webgpu', false, null, async () => {}, '&emote=dance');
  await page.boot();
  const before = page.commands.length;
  await page.update({ emote: undefined });
  const after = page.commands.slice(before);
  // no emote resolves to none (`emoteUrn`), so the page stops the one playing and the avatar idles
  assert.equal(after.some(command => command.op === 'emote'), false);
  assert.equal(after.filter(command => command.op === 'stopEmote').length, 1);
});

test('turning the default emotes off stops the one playing', async () => {
  // the URL's emote is still named, but `disableDefaultEmotes` resolves it to none, so the page
  // stops the one playing and the avatar idles
  const page = await preview('webgpu', false, null, async () => {}, '&emote=dance');
  await page.boot();
  const before = page.commands.length;
  await page.update({ disableDefaultEmotes: true });
  const after = page.commands.slice(before);
  assert.equal(after.some(command => command.op === 'emote'), false);
  assert.equal(after.filter(command => command.op === 'stopEmote').length, 1);
});

test('metrics refuse while an update is being applied, and are asked of the engine once it is', async () => {
  // the profile lookup stays open until the test lets it answer: the update is still being applied
  let answerProfile;
  const profile = new Promise((resolve) => { answerProfile = resolve; });
  const fetchFor = async (url) => (String(url).includes('/lambdas/profiles/') ? profile : null);
  const page = await preview('webgpu', false, null, async () => {}, '&disableDefaultEmotes=true&profile=0x0000000000000000000000000000000000000001', fetchFor);
  const booted = page.boot();
  for (let wait = 0; !page.fetches.some(([url]) => String(url).includes('/lambdas/profiles/')); wait += 1) {
    if (wait > 100) assert.fail('the page never looked the profile up');
    await new Promise((resolve) => setTimeout(resolve, 0));
  }

  const during = page.request('scene', 'getMetrics');
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.deepEqual(page.response(during), { id: during, ok: false, error: 'The preview is reloading' });
  assert.equal(page.commands.some((command) => command.op === 'metrics'), false);

  answerProfile({ ok: true, json: async () => ({ avatars: [{ avatar: { bodyShape: 'urn:decentraland:off-chain:base-avatars:BaseMale', wearables: [] } }] }) });
  await booted;
  const after = page.request('scene', 'getMetrics');
  await new Promise((resolve) => setTimeout(resolve, 0));
  const asked = page.commands.find((command) => command.op === 'metrics');
  assert.ok(asked);
  page.engine({ type: 'metrics', id: asked.id, triangles: 540, materials: 1, textures: 1, meshes: 1, bodies: 1, entities: 1 });
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.deepEqual(page.response(after), { id: after, ok: true, result: { triangles: 540, materials: 1, textures: 1, meshes: 1, bodies: 1, entities: 1 } });
});

// the profile lookups of a page: the stock profiles answer with one avatar, `missing` as the fake
// catalyst answers for the address under test
const STOCK_AVATAR = { bodyShape: 'urn:decentraland:off-chain:base-avatars:BaseMale', wearables: ['urn:decentraland:off-chain:base-avatars:eyebrows_00'], skin: { color: { r: 0.5, g: 0.4, b: 0.3 } } };
const MISSING_ADDRESS = '0x0000000000000000000000000000000000000001';
const profileFetch = (missing, address = MISSING_ADDRESS) => async (url) => {
  const text = String(url);
  if (text.includes(`/lambdas/profiles/${address}`)) return missing(text);
  if (/\/lambdas\/profiles\/default\d+$/.test(text)) return { ok: true, json: async () => ({ avatars: [{ avatar: STOCK_AVATAR }] }) };
  return null;
};
const outfitOf = (commands) => commands.filter((command) => command.op === 'outfit');
// the stock profiles a page asked the catalyst for
const stockRequests = (page) => page.fetches.map(([url]) => String(url)).filter((url) => /\/lambdas\/profiles\/default\d+$/.test(url));
const notFound = () => ({ ok: false, status: 404 });
// the stock profiles a page drew for an id the catalyst does not know
const stockFor = async (address) => {
  const page = await preview('webgpu', false, null, async () => {}, `&disableDefaultEmotes=true&profile=${address}`, profileFetch(notFound, address));
  await page.boot();
  return stockRequests(page);
};

test('a profile that does not exist draws the default avatar', async () => {
  const reference = await preview('webgpu', false, null, async () => {}, '&disableDefaultEmotes=true&profile=default', profileFetch(() => ({ ok: false, status: 404 })));
  await reference.boot();
  for (const answer of [{ ok: false, status: 404 }, { ok: true, status: 200, json: async () => ({ avatars: [] }) }]) {
    const page = await preview('webgpu', false, null, async () => {}, `&disableDefaultEmotes=true&profile=${MISSING_ADDRESS}`, profileFetch(() => answer));
    await page.boot();
    assert.equal(outfitOf(page.commands).length, 1);
    assert.deepEqual(outfitOf(page.commands), outfitOf(reference.commands));
    assert.equal(page.messages.some((message) => message.type === 'error'), false);
    assert.equal(page.messages.some((message) => message.type === 'ready'), true);
    // the address was asked for first, then a stock profile
    const asked = stockRequests(page);
    assert.equal(asked.length, 1);
    const urls = page.fetches.map(([url]) => String(url));
    assert.ok(urls.findIndex((url) => url.includes(MISSING_ADDRESS)) < urls.findIndex((url) => /\/lambdas\/profiles\/default\d+$/.test(url)));
  }
});

test('the same missing address always draws the same stock profile', async () => {
  const first = await stockFor(MISSING_ADDRESS);
  assert.equal(first.length, 1);
  assert.deepEqual(await stockFor(MISSING_ADDRESS), first);
  // an address with hex letters: the pick ignores their case
  const lower = '0x00000000000000000000000000000000000000ab';
  assert.deepEqual(await stockFor(lower.replace('ab', 'AB')), await stockFor(lower));
  const others = new Set();
  for (let n = 2; n < 8; n += 1) others.add((await stockFor(`0x${String(n).padStart(40, '0')}`))[0]);
  assert.ok(others.size > 1, 'different addresses can draw different stock profiles');
});

test('a profile entity that does not exist draws a stock profile too', async () => {
  const page = await preview('webgpu', false, null, async () => {}, '&disableDefaultEmotes=true&profile=bafyexample', async (url) => {
    const text = String(url);
    if (text.includes('/content/contents/bafyexample')) return notFound();
    if (/\/lambdas\/profiles\/default\d+$/.test(text)) return { ok: true, json: async () => ({ avatars: [{ avatar: STOCK_AVATAR }] }) };
    return null;
  });
  await page.boot();
  assert.equal(stockRequests(page).length, 1);
  assert.equal(outfitOf(page.commands).length, 1);
  assert.equal(page.messages.some((message) => message.type === 'error'), false);
});

test('an id past the stock range falls back like any unknown id', async () => {
  for (const id of ['default0', 'default160', 'default999', 'typo']) {
    // the id itself looks like a stock profile's url: count only the profile drawn in its place
    assert.equal((await stockFor(id)).filter((url) => !url.endsWith(`/${id}`)).length, 1, id);
  }
});

test('a stock profile that is itself missing is an error, not another fallback', async () => {
  let stockAsked = 0;
  const page = await preview('webgpu', false, null, async () => {}, `&disableDefaultEmotes=true&profile=${MISSING_ADDRESS}`, async (url) => {
    const text = String(url);
    if (text.includes(`/lambdas/profiles/${MISSING_ADDRESS}`)) return notFound();
    if (/\/lambdas\/profiles\/default\d+$/.test(text)) {
      // a fallback that did not end would keep asking: fail instead of hanging
      if (stockAsked++ > 2) throw new Error('the fallback did not end');
      return notFound();
    }
    return null;
  });
  await page.boot();
  assert.equal(stockRequests(page).length, 1);
  assert.equal(page.messages.filter((message) => message.type === 'error').length, 1);
  assert.equal(outfitOf(page.commands).length, 0);
});

test('profile mode draws a stock profile for a profile that does not exist', async () => {
  const page = await preview('webgpu', false, null, async () => {}, `&disableDefaultEmotes=true&mode=profile&profile=${MISSING_ADDRESS}`, profileFetch(notFound));
  await page.boot();
  assert.equal(stockRequests(page).length, 1);
  assert.equal(outfitOf(page.commands).length, 1);
  assert.equal(page.messages.some((message) => message.type === 'error'), false);
});

test("the builder's body stays male when the profile does not exist", async () => {
  const female = { ...STOCK_AVATAR, bodyShape: 'urn:decentraland:off-chain:base-avatars:BaseFemale' };
  const page = await preview('webgpu', false, null, async () => {}, `&disableDefaultEmotes=true&mode=builder&profile=${MISSING_ADDRESS}`, async (url) => {
    const text = String(url);
    if (text.includes(`/lambdas/profiles/${MISSING_ADDRESS}`)) return notFound();
    if (/\/lambdas\/profiles\/default\d+$/.test(text)) return { ok: true, json: async () => ({ avatars: [{ avatar: female }] }) };
    return null;
  });
  await page.boot();
  assert.equal(stockRequests(page).length, 0);
  assert.equal(outfitOf(page.commands).length, 1);
  assert.equal(outfitOf(page.commands)[0].bodyShape, 'urn:decentraland:off-chain:base-avatars:BaseMale');
});

for (const [name, answer] of [['rejects', () => { throw new TypeError('network down'); }], ['answers 500', () => ({ ok: false, status: 500 })]]) {
  test(`a profile lookup that ${name} is still an error`, async () => {
    const page = await preview('webgpu', false, null, async () => {}, `&disableDefaultEmotes=true&profile=${MISSING_ADDRESS}`, profileFetch(answer));
    await page.boot();
    assert.equal(page.messages.filter((message) => message.type === 'error').length, 1);
    assert.equal(outfitOf(page.commands).length, 0);
  });
}

// one wearable on the catalyst, for both body shapes: the page has an item view
const HAT = 'urn:decentraland:off-chain:base-avatars:test_hat';
const hatFetch = async (url) => (String(url).endsWith('/content/entities/active')
  ? { ok: true, json: async () => [{ type: 'wearable', pointers: [HAT], metadata: { data: { category: 'hat', representations: [{ bodyShapes: ['urn:decentraland:off-chain:base-avatars:BaseMale', 'urn:decentraland:off-chain:base-avatars:BaseFemale'] }] } } }] }
  : null);

const tick = () => new Promise((resolve) => setTimeout(resolve, 0));
const views = (commands) => commands.filter((command) => ['view', 'screenshot'].includes(command.op))
  .map(({ op, item, instant }) => (op === 'view' ? { op, item, instant } : { op }));

// a booted page showing the hat, the avatar view last picked
async function hatPage(query, stored = { PreviewAvatarShown: '1' }) {
  const page = await preview('webgpu', false, null, async () => {}, `&disableDefaultEmotes=true&urn=${HAT}${query}`, hatFetch, stored);
  await page.boot();
  return page;
}

// the view the page opened on, its view and screenshot commands from a screenshot request on,
// and the request's answer (`failure` makes the engine refuse the capture)
async function screenshot(query, width, height, failure = null) {
  const page = await hatPage(query);
  const from = page.commands.length;
  const id = page.request('scene', 'getScreenshot', width == null ? [] : [width, height]);
  await tick();
  const asked = page.commands.find((command) => command.op === 'screenshot');
  page.engine(failure ? { type: 'requestFailed', id: asked.id, message: failure } : { type: 'screenshot', id: asked.id, png: 'AAAA' });
  await tick();
  return { sent: views(page.commands.slice(from)), response: page.response(id), opened: page.commands.slice(0, from).find((command) => command.op === 'view'), stored: page.stored };
}

test('a page without mode or type screenshots the item view whatever view was last picked', async () => {
  const shot = await screenshot('', 1024, 1024);
  // the stored choice still opens the avatar view on screen
  assert.deepEqual(shot.opened, { op: 'view', item: false });
  assert.deepEqual(shot.sent, [
    { op: 'view', item: true, instant: true },
    { op: 'screenshot' },
    { op: 'view', item: false, instant: true },
  ]);
  assert.equal(shot.response.result, 'data:image/png;base64,AAAA');
});

test('a refused screenshot still puts the view back', async () => {
  const shot = await screenshot('', 1024, 1024, 'The preview is reloading');
  assert.deepEqual(shot.sent, [
    { op: 'view', item: true, instant: true },
    { op: 'screenshot' },
    { op: 'view', item: false, instant: true },
  ]);
  assert.deepEqual([shot.response.ok, shot.response.error], [false, 'The preview is reloading']);
});

test('overlapping screenshots share one switch to the item view', async () => {
  const page = await hatPage('');
  const from = page.commands.length;
  const first = page.request('scene', 'getScreenshot', [1024, 1024]);
  const second = page.request('scene', 'getScreenshot', [512, 512]);
  await tick();
  const [a, b] = page.commands.filter((command) => command.op === 'screenshot');
  page.engine({ type: 'screenshot', id: a.id, png: 'AAAA' });
  await tick();
  // the first answer leaves the item view to the capture still in flight
  assert.deepEqual(views(page.commands.slice(from)), [{ op: 'view', item: true, instant: true }, { op: 'screenshot' }, { op: 'screenshot' }]);
  page.engine({ type: 'screenshot', id: b.id, png: 'BBBB' });
  await tick();
  assert.deepEqual(views(page.commands.slice(from)).at(-1), { op: 'view', item: false, instant: true });
  // both requests carry the same host id here (the helper numbers them by messages sent): the
  // answers, in order
  assert.equal(first, second);
  assert.deepEqual(page.messages.filter((message) => message.type === 'controller_response').map((message) => message.payload.result),
    ['data:image/png;base64,AAAA', 'data:image/png;base64,BBBB']);
});

test('a view change during a screenshot waits for it to end', async () => {
  const page = await hatPage('');
  const from = page.commands.length;
  const id = page.request('scene', 'getScreenshot', [1024, 1024]);
  await tick();
  // the visitor picks the item view, then the avatar view, and the host sends an update, all
  // while the capture is in flight: none of it reaches the engine before the capture answers
  page.click('show-item');
  page.click('show-avatar');
  await page.update({});
  const during = page.commands.slice(from);
  assert.deepEqual(views(during), [{ op: 'view', item: true, instant: true }, { op: 'screenshot' }]);
  assert.equal(during.some((command) => command.op === 'camera' && command.autoRotate === true), false);
  // the update's outfit and item wait too: the engine renders until the bones are at rest, and
  // nothing of the update may reach that image
  assert.equal(during.some((command) => ['outfit', 'item'].includes(command.op)), false);
  const asked = page.commands.find((command) => command.op === 'screenshot');
  page.engine({ type: 'screenshot', id: asked.id, png: 'AAAA' });
  await tick();
  assert.equal(page.response(id).ok, true);
  // then the view the page holds now, and the turn, then the update
  const after = page.commands.slice(from + during.length);
  assert.deepEqual(views(after)[0], { op: 'view', item: false, instant: true });
  assert.deepEqual(after.filter((command) => command.op === 'camera' && 'autoRotate' in command).map((command) => command.autoRotate).slice(0, 1), [true]);
  assert.ok(after.some((command) => command.op === 'outfit'));
  assert.ok(after.some((command) => command.op === 'item'));
});

test('an update during a sized capture of a page that names its view waits for the capture too', async () => {
  const page = await hatPage('&type=avatar');
  const from = page.commands.length;
  const id = page.request('scene', 'getScreenshot', [1024, 1024]);
  await tick();
  await page.update({ type: 'avatar', hair: 'ff0000' });
  await page.update({ type: 'avatar', hair: '00ff00' });
  assert.equal(page.commands.slice(from).some((command) => command.op === 'outfit'), false);
  const asked = page.commands.find((command) => command.op === 'screenshot');
  page.engine({ type: 'screenshot', id: asked.id, png: 'AAAA' });
  await tick();
  await tick();
  assert.equal(page.response(id).ok, true);
  // the latest update, once
  const outfits = page.commands.slice(from).filter((command) => command.op === 'outfit');
  assert.equal(outfits.length, 1);
  assert.match(String(outfits[0].hair), /00ff00/i);
});

test('a screenshot whose switch throws still lets later ones put the view back', async () => {
  const page = await hatPage('');
  const push = page.commands.push;
  page.commands.push = () => { throw new Error('engine gone'); };
  const failed = page.request('scene', 'getScreenshot', [1024, 1024]);
  await tick();
  page.commands.push = push;
  assert.equal(page.response(failed).ok, false);
  // the next one switches and switches back as usual
  const from = page.commands.length;
  page.request('scene', 'getScreenshot', [1024, 1024]);
  await tick();
  const asked = page.commands.slice(from).find((command) => command.op === 'screenshot');
  page.engine({ type: 'screenshot', id: asked.id, png: 'AAAA' });
  await tick();
  assert.deepEqual(views(page.commands.slice(from)), [
    { op: 'view', item: true, instant: true },
    { op: 'screenshot' },
    { op: 'view', item: false, instant: true },
  ]);
});

// an update the host sends while a capture is in flight, and the commands it gave once the capture ended
const outfitsAfter = (page, from) => page.commands.slice(from).filter((command) => command.op === 'outfit');

test('an update after a screenshot whose switch and restore threw is still applied', async () => {
  const page = await hatPage('');
  const push = page.commands.push;
  page.commands.push = () => { throw new Error('engine gone'); };
  const failed = page.request('scene', 'getScreenshot', [1024, 1024]);
  await tick();
  page.commands.push = push;
  assert.equal(page.response(failed).ok, false);
  // no capture is in flight any more: the update goes to the engine at once
  const from = page.commands.length;
  await page.update({ hair: '00ff00' });
  await tick();
  assert.equal(outfitsAfter(page, from).length, 1);
});

test('metrics are refused while an update waits for a capture', async () => {
  const page = await hatPage('');
  const shot = page.request('scene', 'getScreenshot', [1024, 1024]);
  await tick();
  await page.update({ hair: '00ff00' });
  const from = page.commands.length;
  const metrics = page.request('scene', 'getMetrics');
  await tick();
  assert.equal(page.commands.slice(from).some((command) => command.op === 'metrics'), false);
  assert.deepEqual([page.response(metrics).ok, page.response(metrics).error], [false, 'The preview is reloading']);
  const asked = page.commands.find((command) => command.op === 'screenshot');
  page.engine({ type: 'screenshot', id: asked.id, png: 'AAAA' });
  await tick();
  // the helper may give both requests the same host id: the capture's is the later answer
  const answers = page.messages.filter((message) => message.type === 'controller_response' && message.payload.id === shot);
  assert.equal(answers.at(-1).payload.result, 'data:image/png;base64,AAAA');
});

test('an update held during a capture the engine refuses is applied when the refusal comes', async () => {
  const page = await hatPage('');
  const from = page.commands.length;
  const shot = page.request('scene', 'getScreenshot', [1024, 1024]);
  await tick();
  await page.update({ hair: '00ff00' });
  assert.equal(outfitsAfter(page, from).length, 0);
  const asked = page.commands.find((command) => command.op === 'screenshot');
  page.engine({ type: 'requestFailed', id: asked.id, message: 'The preview is reloading' });
  await tick();
  await tick();
  assert.equal(page.response(shot).ok, false);
  assert.equal(outfitsAfter(page, from).length, 1);
});

test('an update held during a capture that times out is applied when it times out', async () => {
  // the page's 15 s request timer runs out at once here
  const realSetTimeout = globalThis.setTimeout;
  globalThis.setTimeout = (callback, ms, ...args) => realSetTimeout(callback, ms >= 15000 ? 5 : ms, ...args);
  let page;
  try {
    page = await hatPage('');
  } finally {
    globalThis.setTimeout = realSetTimeout;
  }
  const from = page.commands.length;
  const shot = page.request('scene', 'getScreenshot', [1024, 1024]);
  await page.update({ hair: '00ff00' });
  assert.equal(outfitsAfter(page, from).length, 0);
  await new Promise((resolve) => realSetTimeout(resolve, 30));
  assert.deepEqual([page.response(shot).ok, page.response(shot).error], [false, 'screenshot timed out']);
  assert.equal(outfitsAfter(page, from).length, 1);
});

test('an update with no options held during a capture is applied after it', async () => {
  const page = await hatPage('');
  const from = page.commands.length;
  page.request('scene', 'getScreenshot', [1024, 1024]);
  await tick();
  await page.update(null);
  assert.equal(outfitsAfter(page, from).length, 0);
  const asked = page.commands.find((command) => command.op === 'screenshot');
  page.engine({ type: 'screenshot', id: asked.id, png: 'AAAA' });
  await tick();
  await tick();
  assert.equal(outfitsAfter(page, from).length, 1);
});

test('a screenshot asked while an update waits reads the options the engine shows', async () => {
  // the page shows the hat in the avatar view; a capture switches to the item view and the host
  // asks for the avatar view by `type` meanwhile: a second capture asked before that update has
  // applied is of the item view still, and keeps it until it ends
  const page = await hatPage('');
  const from = page.commands.length;
  page.request('scene', 'getScreenshot', [1024, 1024]);
  await tick();
  await page.update({ type: 'avatar' });
  page.request('scene', 'getScreenshot', [512, 512]);
  await tick();
  const [a, b] = page.commands.filter((command) => command.op === 'screenshot');
  page.engine({ type: 'screenshot', id: a.id, png: 'AAAA' });
  await tick();
  // the second capture still holds the item view
  assert.deepEqual(views(page.commands.slice(from)), [{ op: 'view', item: true, instant: true }, { op: 'screenshot' }, { op: 'screenshot' }]);
  page.engine({ type: 'screenshot', id: b.id, png: 'BBBB' });
  await tick();
  await tick();
  assert.deepEqual(views(page.commands.slice(from)).slice(3, 4), [{ op: 'view', item: false, instant: true }]);
  assert.equal(outfitsAfter(page, from).length, 1);
});

test('a sized capture asked while an update is being applied starts once its commands are sent', async () => {
  // the update's profile lookup stays open until the test lets it answer
  let answerProfile;
  const profile = new Promise((resolve) => { answerProfile = resolve; });
  const fetchFor = async (url) => (String(url).includes('/lambdas/profiles/') ? profile : hatFetch(url));
  const page = await preview('webgpu', false, null, async () => {}, `&disableDefaultEmotes=true&urn=${HAT}`, fetchFor, { PreviewAvatarShown: '1' });
  await page.boot();
  const from = page.commands.length;
  await page.update({ profile: MISSING_ADDRESS });
  const id = page.request('scene', 'getScreenshot', [1024, 1024]);
  await tick();
  // nothing of the capture yet: the update's outfit and item are still to come
  assert.equal(page.commands.slice(from).some((command) => ['screenshot', 'view', 'outfit'].includes(command.op)), false);
  answerProfile({ ok: true, json: async () => ({ avatars: [{ avatar: STOCK_AVATAR }] }) });
  for (let wait = 0; !page.commands.some((command) => command.op === 'screenshot'); wait += 1) {
    if (wait > 100) assert.fail('the capture never started');
    await tick();
  }
  const sent = page.commands.slice(from).map((command) => command.op);
  assert.ok(sent.includes('outfit') && sent.includes('item') && sent.lastIndexOf('item') < sent.indexOf('screenshot'));
  const asked = page.commands.find((command) => command.op === 'screenshot');
  page.engine({ type: 'screenshot', id: asked.id, png: 'AAAA' });
  await tick();
  assert.equal(page.response(id).ok, true);
});

test('a sized capture waits for every update in flight, the latest finishing first', async () => {
  // update A's profile lookup stays open; update B, sent after it, has none and finishes first
  let answerProfile;
  const profile = new Promise((resolve) => { answerProfile = resolve; });
  const fetchFor = async (url) => (String(url).includes(`/lambdas/profiles/${MISSING_ADDRESS}`) ? profile : hatFetch(url));
  const page = await preview('webgpu', false, null, async () => {}, `&disableDefaultEmotes=true&urn=${HAT}`, fetchFor, { PreviewAvatarShown: '1' });
  await page.boot();
  await page.update({ profile: MISSING_ADDRESS });
  await page.update({});
  for (let wait = 0; wait < 20; wait += 1) await tick();
  const id = page.request('scene', 'getScreenshot', [1024, 1024]);
  // the page keeps turning: a timer still runs while the capture waits for A
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.equal(page.commands.some((command) => command.op === 'screenshot'), false);
  answerProfile({ ok: true, json: async () => ({ avatars: [{ avatar: STOCK_AVATAR }] }) });
  for (let wait = 0; !page.commands.some((command) => command.op === 'screenshot'); wait += 1) {
    if (wait > 100) assert.fail('the capture never started');
    await tick();
  }
  const asked = page.commands.find((command) => command.op === 'screenshot');
  page.engine({ type: 'screenshot', id: asked.id, png: 'AAAA' });
  await tick();
  assert.equal(page.response(id).ok, true);
});

test('a sized capture waits for an update in flight no longer than a request does', async () => {
  // the page's 15 s timers run out at once here, and the update's profile lookup never answers
  const realSetTimeout = globalThis.setTimeout;
  globalThis.setTimeout = (callback, ms, ...args) => realSetTimeout(callback, ms >= 15000 ? 5 : ms, ...args);
  try {
    const fetchFor = async (url) => (String(url).includes('/lambdas/profiles/') ? new Promise(() => {}) : hatFetch(url));
    const page = await preview('webgpu', false, null, async () => {}, `&disableDefaultEmotes=true&urn=${HAT}`, fetchFor, { PreviewAvatarShown: '1' });
    await page.boot();
    await page.update({ profile: MISSING_ADDRESS });
    page.request('scene', 'getScreenshot', [1024, 1024]);
    await new Promise((resolve) => realSetTimeout(resolve, 30));
    assert.ok(page.commands.some((command) => command.op === 'screenshot'));
  } finally {
    globalThis.setTimeout = realSetTimeout;
  }
});

test('the stored view stays in a screenshot of a page that names its view, or one without a size', async () => {
  for (const [query, width, height] of [['&type=avatar', 1024, 1024], ['&mode=marketplace', 1024, 1024], ['', undefined, undefined]]) {
    const shot = await screenshot(query, width, height);
    assert.deepEqual(shot.sent, [{ op: 'screenshot' }], query || 'no size');
  }
});

test("the creators' thumbnail editor, with no switcher, opens on the item and captures it as framed", async () => {
  // its mount: no mode, no type, the framing under its own zoom (which hides the page's controls)
  const shot = await screenshot('&disableBackground=true&disableAutoRotate=true&projection=perspective&zoom=50&wheelZoom=2', 1024, 1024);
  assert.deepEqual(shot.opened, { op: 'view', item: true });
  assert.deepEqual(shot.sent, [{ op: 'screenshot' }]);
  assert.equal(shot.stored.PreviewAvatarShown, '1');
});

test('a page with a switcher opens on the stored view and follows the visitor', async () => {
  const page = await hatPage('');
  assert.deepEqual(views(page.commands).at(-1), { op: 'view', item: false, instant: undefined });
  page.click('show-item');
  assert.deepEqual(views(page.commands).at(-1), { op: 'view', item: true, instant: undefined });
  assert.equal(page.stored.PreviewAvatarShown, '0');
  const disabled = await hatPage('&disableSwitcher=true');
  assert.deepEqual(views(disabled.commands).at(-1), { op: 'view', item: true, instant: undefined });
});

// the page's storage, recording every value the page writes to it
function recordedStore(initial) {
  const writes = [];
  const store = new Proxy({ ...initial }, { set(target, key, value) { writes.push(value); target[key] = value; return true; } });
  return { store, writes };
}

// a sized capture's request, answered (or refused) by `answer` once it reaches the engine
async function capture(page, answer = (asked) => ({ type: 'screenshot', id: asked.id, png: 'AAAA' }), during = async () => {}) {
  const from = page.commands.length;
  const id = page.request('scene', 'getScreenshot', [1024, 1024]);
  await tick();
  await during();
  const asked = page.commands.slice(from).find((command) => command.op === 'screenshot');
  page.engine(answer(asked));
  await tick();
  return { id, sent: views(page.commands.slice(from)) };
}

test('a view picked on the switcher survives a sized capture', async () => {
  const { store, writes } = recordedStore({ PreviewAvatarShown: '0' });
  const page = await hatPage('', store);
  assert.deepEqual(views(page.commands).at(-1), { op: 'view', item: true, instant: undefined });
  page.click('show-avatar');
  assert.deepEqual(writes, ['1']);
  let onScreen;
  const shot = await capture(page, undefined, async () => { onScreen = page.switcher(); });
  // the capture switches to the item and comes back to the picked view
  assert.deepEqual(shot.sent, [
    { op: 'view', item: true, instant: true },
    { op: 'screenshot' },
    { op: 'view', item: false, instant: true },
  ]);
  // the switcher keeps marking the visitor's view through the capture's frames, and writes nothing
  assert.deepEqual(onScreen, { view: 'avatar', item: 'false', avatar: 'true' });
  assert.deepEqual(page.switcher(), { view: 'avatar', item: 'false', avatar: 'true' });
  assert.deepEqual(writes, ['1']);
  // the pick still holds: an update that keeps `type` opens on it, whatever the storage now says
  store.PreviewAvatarShown = '0';
  writes.length = 0;
  await page.update({});
  assert.deepEqual(views(page.commands).at(-1), { op: 'view', item: false, instant: undefined });
  assert.deepEqual(writes, []);
});

test('a click during a capture is applied once after it and sets the pick', async () => {
  const { store, writes } = recordedStore({ PreviewAvatarShown: '1' });
  const page = await hatPage('', store);
  let held;
  const shot = await capture(page, undefined, async () => {
    page.click('show-item');
    page.click('show-item');
    // the switcher follows the visitor at once; the engine keeps the capture's view
    held = { sent: views(page.commands), switcher: page.switcher() };
  });
  assert.deepEqual(held.switcher, { view: 'item', item: 'true', avatar: 'false' });
  assert.deepEqual(shot.sent, [
    { op: 'view', item: true, instant: true },
    { op: 'screenshot' },
    { op: 'view', item: true, instant: true },
  ]);
  // one pick, stored once
  assert.deepEqual(writes, ['0']);
  // the pick holds over the storage on the next update that keeps `type`
  store.PreviewAvatarShown = '1';
  await page.update({});
  assert.deepEqual(views(page.commands).at(-1), { op: 'view', item: true, instant: undefined });
});

test('a click held by a refused capture is still applied', async () => {
  const { store, writes } = recordedStore({ PreviewAvatarShown: '0' });
  const page = await hatPage('', store);
  page.click('show-avatar');
  page.click('show-item');
  writes.length = 0;
  // the item view is up: put the avatar back first so the capture has a switch to make
  page.click('show-avatar');
  const shot = await capture(page, (asked) => ({ type: 'requestFailed', id: asked.id, message: 'The preview is reloading' }),
    async () => { page.click('show-item'); });
  assert.equal(page.response(shot.id).ok, false);
  assert.deepEqual(shot.sent.at(-1), { op: 'view', item: true, instant: true });
  assert.deepEqual(writes, ['1', '0']);
  store.PreviewAvatarShown = '1';
  await page.update({});
  assert.deepEqual(views(page.commands).at(-1), { op: 'view', item: true, instant: undefined });
});

test('a page with no switcher opens on the item over a stored avatar view, and stores nothing', async () => {
  const { store, writes } = recordedStore({ PreviewAvatarShown: '1' });
  const page = await hatPage('&disableSwitcher=true', store);
  assert.deepEqual(views(page.commands).at(-1), { op: 'view', item: true, instant: undefined });
  const before = views(page.commands).length;
  await page.update({});
  assert.equal(views(page.commands).length, before + 1);
  assert.deepEqual(views(page.commands).at(-1), { op: 'view', item: true, instant: undefined });
  assert.deepEqual(writes, []);
});

test("a view picked on the Shop's item page holds across an update that keeps `type`", async () => {
  const { store } = recordedStore({ PreviewAvatarShown: '1' });
  const page = await hatPage('&mode=marketplace', store);
  assert.deepEqual(page.switcher(), { view: 'avatar', item: 'false', avatar: 'true' });
  page.click('show-item');
  assert.deepEqual(page.switcher(), { view: 'item', item: 'true', avatar: 'false' });
  // another page stores the avatar view meanwhile; this one keeps the pick
  store.PreviewAvatarShown = '1';
  const before = views(page.commands).length;
  await page.update({ mode: 'marketplace', background: '000000' });
  assert.equal(views(page.commands).length, before + 1);
  assert.deepEqual(views(page.commands).at(-1), { op: 'view', item: true, instant: undefined });
  assert.deepEqual(page.switcher(), { view: 'item', item: 'true', avatar: 'false' });
  // asking for another `type` drops it
  await page.update({ mode: 'marketplace', type: 'avatar' });
  assert.deepEqual(views(page.commands).at(-1), { op: 'view', item: false, instant: undefined });
});

test('a view picked during a sized capture holds over the update held by it', async () => {
  // the page names its view: the capture keeps the view on screen, so the click reaches the engine
  // at once, while the update sent meanwhile (same item, same `type`) waits for the capture's end
  const { store, writes } = recordedStore({ PreviewAvatarShown: '0' });
  const page = await hatPage('&type=wearable', store);
  assert.deepEqual(views(page.commands).at(-1), { op: 'view', item: true, instant: undefined });
  let during;
  const from = page.commands.length;
  const shot = await capture(page, undefined, async () => {
    page.click('show-avatar');
    await page.update({ type: 'wearable', hair: '00ff00' });
    during = page.commands.slice(from);
  });
  assert.equal(during.some((command) => command.op === 'outfit'), false);
  assert.equal(page.response(shot.id).ok, true);
  await tick();
  // the held update applied after the capture, on the picked view rather than the page's `type`
  const after = page.commands.slice(from + during.length);
  assert.ok(after.some((command) => command.op === 'outfit'));
  assert.deepEqual(views(page.commands).at(-1), { op: 'view', item: false, instant: undefined });
  assert.deepEqual(page.switcher(), { view: 'avatar', item: 'false', avatar: 'true' });
  assert.deepEqual(writes, ['1']);
});

test("spring bone params go to the engine under the item's urn and resolve once it holds them", async () => {
  const page = await preview('webgpu');
  await page.boot();
  const tick = () => new Promise((resolve) => setTimeout(resolve, 0));
  const params = { Hair_springBone_1: { stiffness: 4, gravityPower: 0, gravityDir: [0, -1, 0], drag: 0.5, isRoot: true } };
  // a draft the creators pages sent by definition, and a published item by urn
  for (const [item, urn] of [
    ['3f1c2a9e-0000-4000-8000-000000000001', 'urn:decentraland:off-chain:base-avatars:preview-3f1c2a9e-0000-4000-8000-000000000001'],
    ['urn:decentraland:matic:collections-v2:0xabc:0', 'urn:decentraland:matic:collections-v2:0xabc:0'],
  ]) {
    const from = page.commands.length;
    const id = page.request('physics', 'setSpringBonesParams', [item, params]);
    await tick();
    const asked = page.commands.slice(from).find((command) => command.op === 'springBones');
    assert.deepEqual({ urn: asked.urn, params: asked.params }, { urn, params });
    assert.equal(page.response(id), undefined);
    page.engine({ type: 'springBones', id: asked.id });
    await tick();
    assert.deepEqual(page.response(id), { id, ok: true });
  }
  // params that are not by bone name never reach the engine
  const from = page.commands.length;
  const id = page.request('physics', 'setSpringBonesParams', ['item', [params]]);
  await tick();
  assert.equal(page.commands.slice(from).some((command) => command.op === 'springBones'), false);
  assert.equal(page.response(id).ok, false);
});

test('spring bone params reach an item sent with an unsaved model file, whose id extends the one the host names', async () => {
  const page = await preview('webgpu');
  await page.boot();
  const tick = () => new Promise((resolve) => setTimeout(resolve, 0));
  const item = '3f1c2a9e-0000-4000-8000-000000000002';
  // the item editor sends a picked file as `<item id>:<content hashes>`
  const hair = (id) => ({ id, name: '', description: '', image: '', thumbnail: '', i18n: [],
    data: { category: 'hair', hides: [], replaces: [], removesDefaultHiding: [], tags: [],
      representations: [{ bodyShapes: ['urn:decentraland:off-chain:base-avatars:BaseMale'], mainFile: 'hair.glb',
        contents: [{ key: 'hair.glb', url: 'https://files.invalid/hair.glb' }], overrideHides: [], overrideReplaces: [] }] } });
  await page.update({ blob: hair(`${item}:bafkreihash1`) });
  // another item whose id only begins the same way
  await page.update({ blob: hair(`${item}0:bafkreihash2`) });
  const registered = page.commands.filter((command) => command.op === 'collectible').map((command) => command.urn);
  const unsaved = `urn:decentraland:off-chain:base-avatars:preview-${item}-bafkreihash1`;
  assert.ok(registered.includes(unsaved));
  const params = { Hair_springBone_1: { stiffness: 1, gravityPower: 1, gravityDir: [0, -1, 0], drag: 0.5, isRoot: true } };
  const from = page.commands.length;
  const id = page.request('physics', 'setSpringBonesParams', [item, params]);
  await tick();
  const asked = page.commands.slice(from).filter((command) => command.op === 'springBones');
  assert.deepEqual(asked.map((command) => command.urn).sort(), [`urn:decentraland:off-chain:base-avatars:preview-${item}`, unsaved].sort());
  // it answers once the engine holds them under every urn
  page.engine({ type: 'springBones', id: asked[0].id });
  await tick();
  assert.equal(page.response(id), undefined);
  page.engine({ type: 'springBones', id: asked[1].id });
  await tick();
  assert.deepEqual(page.response(id), { id, ok: true });
});

test('spring bone params reach a definition sent after the call, whatever the case of its id', async () => {
  const page = await preview('webgpu');
  await page.boot();
  const item = '3f1c2a9e-0000-4000-8000-00000000000a';
  const hair = (id) => ({ id, name: '', description: '', image: '', thumbnail: '', i18n: [],
    data: { category: 'hair', hides: [], replaces: [], removesDefaultHiding: [], tags: [],
      representations: [{ bodyShapes: ['urn:decentraland:off-chain:base-avatars:BaseMale'], mainFile: 'hair.glb',
        contents: [{ key: 'hair.glb', url: 'https://files.invalid/hair.glb' }], overrideHides: [], overrideReplaces: [] }] } });
  const params = { Hair_springBone_1: { stiffness: 2, gravityPower: 0, gravityDir: [0, -1, 0], drag: 0.4, isRoot: true } };
  // the host names the item in upper case before any file of it was sent
  const id = page.request('physics', 'setSpringBonesParams', [item.toUpperCase(), params]);
  await tick();
  const first = page.commands.find((command) => command.op === 'springBones');
  page.engine({ type: 'springBones', id: first.id });
  await tick();
  assert.deepEqual(page.response(id), { id, ok: true });
  // then the creator picks a model file, and another: each new definition gets the params
  for (const hash of ['bafkreihash3', 'bafkreihash4']) {
    const from = page.commands.length;
    await page.update({ blob: hair(`${item}:${hash}`) });
    const urn = `urn:decentraland:off-chain:base-avatars:preview-${item}-${hash}`;
    const sent = page.commands.slice(from).filter((command) => command.op === 'springBones');
    assert.deepEqual(sent.map((command) => [command.urn, command.params]), [[urn, params]]);
  }
  // an item whose id only begins the same way does not
  let from = page.commands.length;
  await page.update({ blob: hair(`${item}0:bafkreihash5`) });
  assert.equal(page.commands.slice(from).some((command) => command.op === 'springBones'), false);
  // the latest call wins when the model is sent again, whichever id was named first
  const stiffness = (value) => ({ Hair_springBone_1: { ...params.Hair_springBone_1, stiffness: value } });
  const other = '3f1c2a9e-0000-4000-8000-00000000000b';
  for (const [named, value] of [[`${other}:bafkreihash6`, 1], [other, 2], [`${other}:bafkreihash6`, 3]]) {
    const before = page.commands.length;
    const call = page.request('physics', 'setSpringBonesParams', [named, stiffness(value)]);
    await tick();
    for (const command of page.commands.slice(before).filter((command) => command.op === 'springBones')) page.engine({ type: 'springBones', id: command.id });
    await tick();
    assert.equal(page.response(call).ok, true);
  }
  from = page.commands.length;
  await page.update({ blob: hair(`${other}:bafkreihash6`) });
  const replayed = page.commands.slice(from).filter((command) => command.op === 'springBones');
  assert.equal(replayed.at(-1).params.Hair_springBone_1.stiffness, 3);
});
