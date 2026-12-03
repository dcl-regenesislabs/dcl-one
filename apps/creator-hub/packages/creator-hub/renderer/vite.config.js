import { join } from 'node:path';
import { sentryVitePlugin } from '@sentry/vite-plugin';
import react from '@vitejs/plugin-react';
import { searchForWorkspaceRoot } from 'vite';
import { configDefaults } from 'vitest/config';
import vendors from '../.electron-vendors.cache.json' with { type: 'json' };
import { rendererExpose } from '../preload/expose-plugin.js';

const PACKAGE_ROOT = import.meta.dirname;
const PACKAGE_DIR = join(PACKAGE_ROOT, '..');
const SHOP_SRC = join(PACKAGE_ROOT, '../../../../../library/shop').replaceAll('\\', '/');
const WEB_CORE_SRC = join(PACKAGE_ROOT, '../../../../../library/web-core').replaceAll('\\', '/');
const CREATOR_UI = join(PACKAGE_ROOT, '../../../../../library/ui/apps/creatorHub.ts').replaceAll(
  '\\',
  '/',
);
const ATLAS_SRC = join(PACKAGE_ROOT, '../../../../../library/ui/components/ParcelAtlas').replaceAll(
  '\\',
  '/',
);
const TOOLTIP_SRC = join(PACKAGE_ROOT, '../../../../../library/ui/components/Tooltip').replaceAll(
  '\\',
  '/',
);

// The renderer tests run in UTC, so a date that code makes in local time does not depend on the
// zone of the machine. This file runs before Vitest starts a worker, which is where Vitest says to
// set the zone: a worker thread does not apply a `TZ` that a setup file or `test.env` gives it.
if (process.env.VITEST) process.env.TZ = 'UTC';

/**
 * @type {import('vite').UserConfig}
 * @see https://vitejs.dev/config/
 */
const config = {
  mode: process.env.MODE,
  root: PACKAGE_ROOT,
  envDir: PACKAGE_DIR,
  resolve: {
    alias: [
      { find: '/@/', replacement: join(PACKAGE_ROOT, 'src').replaceAll('\\', '/') + '/' },
      {
        find: '/shared/',
        replacement: join(PACKAGE_ROOT, '../shared').replaceAll('\\', '/') + '/',
      },
      { find: '/assets/', replacement: join(PACKAGE_ROOT, 'assets').replaceAll('\\', '/') + '/' },
      {
        find: '#store',
        replacement: join(PACKAGE_ROOT, 'src', 'modules', 'store').replaceAll('\\', '/') + '/',
      },
      { find: '@shop', replacement: SHOP_SRC },
      { find: '@web-core', replacement: WEB_CORE_SRC },
      // Only components supported by this React 18 renderer belong in its UI entry.
      { find: /^@dcl\/one-ui$/, replacement: CREATOR_UI },
    ],
    // The library sources sit outside this workspace and must use the React installed here.
    dedupe: ['react', 'react-dom'],
  },
  base: '',
  server: {
    fs: {
      strict: true,
      allow: [
        searchForWorkspaceRoot(PACKAGE_ROOT),
        SHOP_SRC,
        WEB_CORE_SRC,
        TOOLTIP_SRC,
        ATLAS_SRC,
        CREATOR_UI,
      ],
    },
  },
  build: {
    sourcemap: true,
    target: `chrome${vendors.chrome}`,
    outDir: 'dist',
    assetsDir: '.',
    rolldownOptions: {
      input: [join(PACKAGE_ROOT, 'index.html')],
    },
    emptyOutDir: true,
    reportCompressedSize: false,
  },
  test: {
    environment: 'happy-dom',
    // CSS modules are injected into the test document, so a spec can read their computed styles.
    css: { include: /\.module\.css$/ },
    setupFiles: ['./tests/setupTests.ts'],
    include: ['./src/**/*.{test,spec}.{js,mjs,cjs,ts,mts,cts,jsx,tsx}'],
    // These atom tests use @testing-library/jest-dom and @testing-library/user-event, which this
    // workspace does not install yet.
    exclude: [
      ...configDefaults.exclude,
      './src/atoms/{Address,Alert,AvatarFace,Button,Checkbox,Chip,Collapse,Dialog,IconButton,LineChart,Menu,Popover,ProgressBar,Radio,Select,Slider,Spinner,StackedBarChart,Tabs,Text,TextField,Toast,Toggle}.test.tsx',
    ],
  },
  plugins: [
    react(),
    rendererExpose({
      preloadEntry: join(PACKAGE_ROOT, '../preload/src/index.ts'),
    }),
    sentryVitePlugin({
      org: 'decentraland',
      project: 'creator-hub',
      disable: process.env.MODE === 'development' || process.env.DRY_RUN,
    }),
  ],
};

export default config;
