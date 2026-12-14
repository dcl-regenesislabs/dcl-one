import { searchForWorkspaceRoot } from 'vite'
import { configDefaults, defineConfig } from 'vitest/config'
import react from '@vitejs/plugin-react'
import { SHARED_ALIASES, SHARED_DEDUPE, SHARED_TREES } from './vite.shared.ts'

// The shared HUD UI's and the Explorer page core's tests too, including those that need this app's packages.
const TESTS = ['src/**/*.test.{ts,tsx}', '../../../../library/ui/apps/hud/**/*.test.{ts,tsx}', '../../../../library/explorer-core/**/*.test.{ts,tsx}']
// Tests that need what a context of its own does not have: Node's Web Crypto and streams, a package Node loads as
// CommonJS, or the classes of Node's own objects (in a context, an error from `fetch` is not `instanceof TypeError`
// and parsed JSON does not pass `toStrictEqual`). Each runs in a process of its own; a file under library/ is listed
// by its path from here.
const NODE_REALM = ['src/test/bridgeHashing.test.ts', 'src/test/editorScene.test.ts', 'src/test/serviceWorkerContentCache.test.ts']

// Deterministic integration tests (tier 1): render the real session/components with a
// fake bridge driver, assert every domain's wire API calls + response handling. No engine.
// The real-engine e2e (tier 2) lives under e2e/ and runs via Playwright, not Vitest.
export default defineConfig({
  plugins: [react(), {
    name: 'scene-system-modules',
    // The scene runtime supplies the `~system/*` virtual modules. Tests provide their methods with vi.mock.
    resolveId(id) { return id.startsWith('~system/') ? id : null }
  }],
  resolve: { alias: SHARED_ALIASES, dedupe: SHARED_DEDUPE },
  // The shared sources live outside this app (vite.shared.ts), like in vite.config.ts.
  server: { fs: { allow: [searchForWorkspaceRoot(process.cwd()), ...SHARED_TREES] } },
  test: {
    environment: 'jsdom',
    globals: true,
    // jsdom's localStorage, not Node's own (on by default from Node 25): .nvmrc pins 24, the repo's Nix shell has a newer one.
    execArgv: ['--no-experimental-webstorage'],
    setupFiles: ['./src/test/setup.ts'],
    css: false,
    sequence: { hooks: 'list' },
    // A worker that holds more than this after a file is replaced: the contexts of the files it ran stay in memory.
    // Vitest reads the limit here, not from a project.
    vmMemoryLimit: '512MB',
    projects: [
      // Each file runs in a context of its own inside a worker that stays: the worker loads jsdom once, not once a file.
      { extends: true, test: { name: 'hud', pool: 'vmThreads', include: TESTS, exclude: [...configDefaults.exclude, ...NODE_REALM] } },
      { extends: true, test: { name: 'node', include: NODE_REALM } }
    ]
  }
})
