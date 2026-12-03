import { resolve } from 'path';
import { defineConfig } from 'vitest/config';

export default defineConfig({
  assetsInclude: ['**/*.glb', '**/*.gltf'],
  // Specs parse with oxc directly, never through the browser wasm fallback.
  define: { INSPECTOR_DEV_PARSER: 'false' },
  test: {
    globals: true,
    environment: 'happy-dom',
    // happy-dom 21 gives an iframe a window only when page loading is on. Specs read `contentWindow`.
    environmentOptions: { happyDOM: { settings: { enableIframePageLoading: true } } },
    setupFiles: ['./test/setup.ts'],
    include: ['src/**/*.spec.ts', 'src/**/*.spec.tsx'],
    exclude: ['e2e/**/*.spec.ts'],
    testTimeout: 10000,
  },
  resolve: {
    alias: [
      { find: '@', replacement: resolve(__dirname, './src') },
      { find: '@atoms', replacement: resolve(__dirname, '../creator-hub/renderer/src/atoms') },
      // The `@dcl/one-ui` entry gives this React 18 host its icon set only, as in build.js.
      {
        find: /^@dcl\/one-ui$/,
        replacement: resolve(__dirname, '../../../../library/ui/foundations/icons/index.ts'),
      },
      { find: '@dcl/one-ui', replacement: resolve(__dirname, '../../../../library/ui') },
    ],
    // The atom and library sources sit outside this package and must use the React installed here.
    dedupe: ['react', 'react-dom'],
  },
  optimizeDeps: {
    exclude: [
      '@babylonjs/core',
      '@babylonjs/gui',
      '@babylonjs/inspector',
      '@babylonjs/loaders',
      '@babylonjs/materials',
    ],
  },
  ssr: {
    noExternal: ['@dcl/gltf-validator-ts'],
  },
});
