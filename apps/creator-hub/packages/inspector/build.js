#!/usr/bin/env node
const child_process = require('child_process');
const http = require('http');
const path = require('path');
const fs = require('fs');
const esbuild = require('esbuild');
const { ABOUT_FILE_PARTS, ABOUT_URL_PATH, rewriteAboutOrigin } = require('./bevy-agent-realm.js');
const { getNotBundledModules } = require('./build-externals.js');

const WATCH_MODE = process.argv.includes('--watch');
const PRODUCTION = process.argv.includes('--production');

const externalModulesArray = getNotBundledModules();

// The Creator Hub atoms and the library/ui components are bundled from source. Their files sit
// outside this package, so `react` is pinned to the copy installed here: one React per bundle.
const SHARED_ALIAS = {
  '@atoms': path.resolve(__dirname, '../creator-hub/renderer/src/atoms'),
  '@dcl/one-ui': path.resolve(__dirname, '../../../../library/ui'),
  react: path.dirname(require.resolve('react/package.json')),
  'react-dom': path.dirname(require.resolve('react-dom/package.json')),
};

// This React 18 host takes only the foundations (icons, tokens) from the `@dcl/one-ui` entry: the
// full entry also carries the sites and Shop apps, whose assets and styles this bundle doesn't load
// (Tooltip comes by its own path). `tsconfig.json`, `tsconfig.shared.json` and `vitest.config.js`
// map the bare name the same way; extend them with any new export.
const ONE_UI_FOUNDATIONS = path.resolve(__dirname, '../../../../library/ui/foundations/index.ts');
const oneUiFoundationsPlugin = {
  name: 'one-ui-foundations',
  setup(build) {
    build.onResolve({ filter: /^@dcl\/one-ui$/ }, () => ({ path: ONE_UI_FOUNDATIONS }));
  },
};

async function main() {
  // A one-shot build runs the type checker beside the bundles: it reads the sources only.
  const typeChecker = WATCH_MODE ? undefined : runTypeChecker();
  typeChecker?.catch(() => {}); // reported by the `await` at the end of this function

  const context = await esbuild.context({
    entryPoints: ['src/index.tsx'],
    bundle: true,
    platform: 'browser',
    outfile: 'public/bundle.js',
    alias: SHARED_ALIAS,
    plugins: [oneUiFoundationsPlugin],
    sourcemap: 'linked',
    minify: PRODUCTION,
    loader: {
      '.png': 'dataurl',
      '.svg': 'dataurl',
      '.eot': 'dataurl',
      '.woff': 'dataurl',
      '.woff2': 'dataurl',
      '.ttf': 'dataurl',
      '.glb': 'dataurl',
      // Only the dev-only code parser imports a .wasm; inlining it as bytes
      // keeps it out of `public/` (nothing extra to serve or publish), and out
      // of production bundles entirely (the importing module is dead code).
      '.wasm': 'binary',
    },
    banner: {
      // prepend hot-reload script to the bundle when in development mode
      js: PRODUCTION
        ? ''
        : `;(() => {${fs.readFileSync(path.resolve(__dirname, './hot-reload.js'), 'utf-8')}})();`,
    },
    define: { ...getEnvVars(), INSPECTOR_DEV_PARSER: JSON.stringify(!PRODUCTION) },
  });

  if (WATCH_MODE) {
    await context.watch();
    // esbuild serves the bundle + public/ on an internal port, fronted by the
    // isolation proxy below (esbuild's serve() can't set response headers).
    // `port: 0` keeps that internal port EPHEMERAL: esbuild otherwise defaults
    // to 8000, which is the port a developer is most likely to ask for via
    // VITE_INSPECTOR_PORT — and the proxy would then lose the race to its own
    // upstream and fail to bind.
    const internal = await context.serve({ servedir: 'public', port: 0 });
    const publicPort = await serveWithCrossOriginIsolation(internal.host, internal.port);
    console.log(`> Serving on http://localhost:${publicPort}`);
  } else {
    console.time('> Building browser bundle');
    await context.rebuild();
    await context.dispose();
    console.timeEnd('> Building browser bundle');
  }

  await buildCommonJsDistributable();
  await buildAnsiDistributable();
  await (typeChecker ?? runTypeChecker());
}

/**
 * Merges `overrides` over `upstream`, dropping every casing of each overridden name.
 *
 * Node lowercases the header names it receives, so spreading capitalized overrides on top of
 * them emits BOTH spellings as two header lines rather than replacing anything. The browser
 * joins those into `credentialless, credentialless`, fails to parse it as a structured field and
 * falls back to `unsafe-none` — isolation silently off, with headers that read as if it were on.
 * esbuild does not currently send these, so this only matters the day something upstream does.
 */
function withIsolationHeaders(upstream, overrides) {
  const overridden = new Set(Object.keys(overrides).map(name => name.toLowerCase()));
  const kept = Object.entries(upstream).filter(([name]) => !overridden.has(name.toLowerCase()));
  return { ...Object.fromEntries(kept), ...overrides };
}

// Reverse-proxy in front of esbuild's dev server that adds the cross-origin
// isolation headers on every response (esbuild's serve() can't set headers).
// Without cross-origin isolation the browser refuses SharedArrayBuffer, so the
// bevy-explorer engine wasm (served from public/bevy-engine) won't boot.
// Resolves with the public port it bound.
//
// COEP is `credentialless`, not `require-corp`: the engine loads cross-origin
// subresources (CDN scripts, and at runtime scene assets) that don't all send
// CORP. `require-corp` would block those; `credentialless` still yields
// crossOriginIsolated (so SharedArrayBuffer works) while fetching cross-origin
// no-cors subresources without credentials. This matches what the engine's own
// service worker sets (see bevy-engine/service_worker.js + its issue #807 note).
function serveWithCrossOriginIsolation(upstreamHost, upstreamPort) {
  const server = http.createServer((req, res) => {
    if (serveAgentAbout(req, res)) return;
    const proxyReq = http.request(
      {
        host: upstreamHost,
        port: upstreamPort,
        method: req.method,
        path: req.url,
        headers: req.headers,
      },
      proxyRes => {
        res.writeHead(
          proxyRes.statusCode ?? 502,
          withIsolationHeaders(proxyRes.headers, {
            'Cross-Origin-Opener-Policy': 'same-origin',
            'Cross-Origin-Embedder-Policy': 'credentialless',
            // Lets the isolated top document embed the engine's own subresources.
            'Cross-Origin-Resource-Policy': 'cross-origin',
          }),
        );
        proxyRes.pipe(res);
      },
    );
    proxyReq.on('error', () => {
      res.writeHead(502).end('bad gateway');
    });
    req.pipe(proxyReq);
  });
  return new Promise((resolve, reject) => {
    // Honour VITE_INSPECTOR_PORT — the SAME variable the Creator Hub reads to
    // decide where to point its inspector iframe, so one value wires both sides.
    // Without it the port is ephemeral, which is unusable as an iframe target;
    // that is why pointing the Hub at a dev inspector used to mean aiming at
    // esbuild's own port instead, which serves the bundle but none of the
    // cross-origin isolation below — and the Bevy engine then can't boot.
    const requested = Number(process.env.VITE_INSPECTOR_PORT) || 0;
    server.once('error', err => {
      if (err.code === 'EADDRINUSE' && requested) {
        reject(
          new Error(
            `VITE_INSPECTOR_PORT=${requested} is already in use. Most often that is a ` +
              'previous watch server that outlived its terminal — find it with ' +
              `\`lsof -nP -iTCP:${requested} -sTCP:LISTEN\` and kill it. Or unset the ` +
              'variable to serve on a random port (the Creator Hub can then only load a ' +
              'prebuilt inspector).',
          ),
        );
        return;
      }
      reject(err);
    });
    server.listen(requested, upstreamHost, () => resolve(server.address().port));
  });
}

// Serve the Bevy editor-agent's realm manifest with this server's origin patched
// in, the way the Creator Hub's inspector server does. The export bakes a
// placeholder because neither server knows its port until launch; esbuild's
// static handler would send it through verbatim, and the engine would then fetch
// the agent's content from a host called `__ORIGIN__`.
//
// The origin comes from the request's own Host header rather than the bound
// port, so it stays right however the browser reached us.
//
// Returns true when it handled the request.
function serveAgentAbout(req, res) {
  const url = (req.url || '').split('?')[0];
  if (url !== ABOUT_URL_PATH) return false;
  let contents;
  try {
    contents = fs.readFileSync(path.resolve(__dirname, 'public', ...ABOUT_FILE_PARTS), 'utf8');
  } catch {
    return false; // not exported (Bevy never built) — let the proxy 404 it
  }
  res.writeHead(200, {
    'Content-Type': 'application/json',
    'Cross-Origin-Opener-Policy': 'same-origin',
    'Cross-Origin-Embedder-Policy': 'credentialless',
    'Cross-Origin-Resource-Policy': 'cross-origin',
  });
  res.end(rewriteAboutOrigin(contents, req.headers.host));
  return true;
}

async function buildCommonJsDistributable() {
  const context = await esbuild.context({
    entryPoints: ['src/tooling-entrypoint.ts'],
    bundle: true,
    platform: 'node',
    outfile: 'dist/tooling-entrypoint.js',
    sourcemap: 'both',
    minify: PRODUCTION,
    define: { INSPECTOR_DEV_PARSER: 'false' },
    external: externalModulesArray,
    loader: {
      '.glb': 'dataurl',
    },
  });

  if (WATCH_MODE) {
    await context.watch();
  } else {
    console.time('> Building NodeJs bundle');
    await context.rebuild();
    await context.dispose();
    console.timeEnd('> Building NodeJs bundle');
  }
}

main().catch(err => {
  process.exitCode = 1;
  console.error(err);
  process.exit(1);
});

// The debug-console line renderer, as browser ESM for the Creator Hub's detached console
// window. `packages: 'external'` keeps React out of it: a second React copy inside the file
// would break hooks in the host app.
async function buildAnsiDistributable() {
  const context = await esbuild.context({
    entryPoints: ['src/ansi-entrypoint.ts'],
    bundle: true,
    platform: 'browser',
    format: 'esm',
    packages: 'external',
    outfile: 'dist/ansi-entrypoint.js',
    sourcemap: 'linked',
    minify: PRODUCTION,
  });

  if (WATCH_MODE) {
    await context.watch();
  } else {
    console.time('> Building ANSI line bundle');
    await context.rebuild();
    await context.dispose();
    console.timeEnd('> Building ANSI line bundle');
  }
}

/** Runs tsc with `args`. The promise settles when the process ends. */
function runTsc(args) {
  return new Promise((resolve, reject) => {
    const tsc = path.join(path.dirname(require.resolve('typescript/package.json')), 'bin', 'tsc');
    const ts = child_process.spawn('node', [tsc, ...args]);
    ts.stdout.pipe(process.stdout);
    ts.stderr.pipe(process.stderr);
    ts.on('error', reject);
    ts.on('close', code => {
      if (code !== 0) {
        reject(new Error(`Typechecker exited with code ${code}.`));
        return;
      }
      resolve(code);
    });
  });
}

async function runTypeChecker() {
  console.time('> Running typechecker');
  // tsconfig.json reads the types of the shared files from this referenced project.
  await runTsc(['-p', 'tsconfig.shared.json']);

  if (WATCH_MODE) {
    // Runs until the build stops and prints its own errors.
    runTsc(['-p', 'tsconfig.json', '--watch']).catch(() => {});
    return;
  }

  await runTsc(['-p', 'tsconfig.json']);
  console.timeEnd('> Running typechecker');
}

function getEnvVars() {
  const envVars = {};
  if (fs.existsSync('.env')) process.loadEnvFile();

  for (const env in process.env) {
    // Skip environment variables with invalid characters for JavaScript identifiers
    // This includes parentheses, spaces, and other special characters
    if (/^[a-zA-Z_$][a-zA-Z0-9_$]*$/.test(env)) {
      envVars[`process.env.${env}`] = JSON.stringify(process.env[env] ?? true);
    }
  }

  return envVars;
}
