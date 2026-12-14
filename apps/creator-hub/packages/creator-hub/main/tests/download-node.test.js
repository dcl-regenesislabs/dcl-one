import { createHash } from 'node:crypto';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { buffer } from 'node:stream/consumers';
import { zip } from '@dcl/zip-extract/write.js';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import downloadNode from '../../scripts/download-node.js';

describe('packaging the Windows Node runtime', () => {
  let appDir;

  beforeEach(async () => {
    appDir = await fs.mkdtemp(path.join(os.tmpdir(), 'hub-win-node-'));
    vi.stubEnv('PATH', '');
  });

  function serveArchive(makeArchive) {
    let archive;
    vi.stubGlobal('fetch', async url => {
      const version = new URL(url).pathname.split('/').at(-2);
      const name = `node-${version}-win-x64.zip`;
      archive ??= makeArchive(path.basename(name, '.zip'));
      const bytes = await archive;
      const digest = createHash('sha256').update(bytes).digest('hex');
      return new Response(url.endsWith(name) ? bytes : `${digest}  ${name}\n`);
    });
  }

  afterEach(async () => {
    vi.unstubAllGlobals();
    vi.unstubAllEnvs();
    await fs.rm(appDir, { recursive: true, force: true });
  });

  it('installs Node and its npm tree without an archive tool on PATH', async () => {
    serveArchive(folder =>
      buffer(
        zip([
          { name: `${folder}/node.exe`, content: 'node' },
          { name: `${folder}/node_modules/npm/bin/npx-cli.js`, content: 'npx' },
        ]),
      ),
    );

    await downloadNode({ appDir, arch: 'x64', electronPlatformName: 'win32' });

    expect(await fs.readFile(path.join(appDir, 'node-bin/node.exe'), 'utf8')).toBe('node');
    expect(
      await fs.readFile(path.join(appDir, 'node-bin/node_modules/npm/bin/npx-cli.js'), 'utf8'),
    ).toBe('npx');
  });

  it('rejects an unreadable archive before installing a binary', async () => {
    serveArchive(() => Buffer.from('invalid ZIP'));
    await expect(
      downloadNode({ appDir, arch: 'x64', electronPlatformName: 'win32' }),
    ).rejects.toThrow('Not a zip archive');
    expect(await fs.readdir(path.join(appDir, 'node-bin')).catch(() => [])).toEqual([]);
  });
});
