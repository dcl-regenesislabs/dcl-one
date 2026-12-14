// Run with node --test tools/preview-serve.test.mjs.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createServer } from 'node:net';
import { fileURLToPath } from 'node:url';
import { test } from 'node:test';

const SERVE = fileURLToPath(new URL('./serve.py', import.meta.url));
const PYTHON = process.env.PYTHON || (process.platform === 'win32' ? 'python' : 'python3');

// a port nothing listens on: the system picks one, and it is released at once
const freePort = () => new Promise((resolve, reject) => {
  const probe = createServer();
  probe.once('error', reject);
  probe.listen(0, '127.0.0.1', () => { const { port } = probe.address(); probe.close(() => resolve(port)); });
});

// starts serve.py on `port`; resolves when it prints its serving line or exits (its output read to the end), whichever first
function serve(t, port) {
  const child = spawn(PYTHON, [SERVE, String(port)], { stdio: ['ignore', 'pipe', 'pipe'] });
  t.after(() => child.kill());
  let out = '';
  return new Promise((resolve) => {
    const timer = setTimeout(() => resolve({ child, serving: false, exited: null, out }), 10000);
    const read = (chunk) => {
      out += chunk;
      if (/serving /.test(out)) { clearTimeout(timer); resolve({ child, serving: true, exited: null, out }); }
    };
    child.stdout.on('data', read);
    child.stderr.on('data', (chunk) => { out += chunk; });
    child.on('close', (code) => { clearTimeout(timer); resolve({ child, serving: false, exited: code, out }); });
  });
}

test('a second server on a port the first listens on fails with a clear message', async (t) => {
  const port = await freePort();
  const first = await serve(t, port);
  assert.equal(first.serving, true, first.out);
  const second = await serve(t, port);
  assert.equal(second.serving, false, second.out);
  assert.notEqual(second.exited, 0);
  assert.match(second.out, new RegExp(`port ${port} is already in use`));
  // the first keeps the port
  assert.equal(first.child.exitCode, null);
});

test('a port freed by a stopped server can be served again', async (t) => {
  const port = await freePort();
  const first = await serve(t, port);
  assert.equal(first.serving, true, first.out);
  first.child.kill();
  await new Promise((resolve) => first.child.once('exit', resolve));
  const again = await serve(t, port);
  assert.equal(again.serving, true, again.out);
});

test('a port another server listens on at a wildcard address is refused too', async (t) => {
  // as `python -m http.server` and most dev servers listen: every address, IPv4 and IPv6
  const other = createServer();
  await new Promise((resolve, reject) => { other.once('error', reject); other.listen(0, resolve); });
  t.after(() => other.close());
  const { port } = other.address();
  const ours = await serve(t, port);
  assert.equal(ours.serving, false, ours.out);
  assert.notEqual(ours.exited, 0);
  assert.match(ours.out, new RegExp(`port ${port} is already in use`));
});
