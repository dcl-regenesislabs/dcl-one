import fs from 'fs/promises';
import os from 'os';
import path from 'path';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import { readFileRange, resolveWithin, resolveWritableWithin } from '../../src/services/fs';

describe('resolveWithin', () => {
  let base: string;
  let outside: string;

  beforeEach(async () => {
    const root = await fs.mkdtemp(path.join(os.tmpdir(), 'resolve-within-'));
    base = path.join(root, 'project');
    outside = path.join(root, 'outside');
    await fs.mkdir(path.join(base, 'assets', 'scene'), { recursive: true });
    await fs.mkdir(outside, { recursive: true });
    await fs.writeFile(path.join(outside, 'secret.txt'), 'secret');
  });

  afterEach(async () => {
    await fs.rm(path.dirname(base), { recursive: true, force: true });
  });

  describe('when given a path inside the base directory', () => {
    it('should resolve a nested relative path', async () => {
      await expect(resolveWithin(base, 'assets/scene/main.composite')).resolves.toBe(
        path.join(base, 'assets', 'scene', 'main.composite'),
      );
    });

    it('should resolve a file that does not exist yet', async () => {
      await expect(resolveWithin(base, 'bin/index.js')).resolves.toBe(
        path.join(base, 'bin', 'index.js'),
      );
    });

    it('should treat an empty path as the base directory itself', async () => {
      await expect(resolveWithin(base, '')).resolves.toBe(base);
    });

    it('should treat "." as the base directory itself', async () => {
      await expect(resolveWithin(base, '.')).resolves.toBe(base);
    });

    it('should allow a relative path that stays inside the base', async () => {
      await expect(resolveWithin(base, 'assets/../scene.json')).resolves.toBe(
        path.join(base, 'scene.json'),
      );
    });
  });

  describe('when given a path outside the base directory', () => {
    it('should reject an absolute path', async () => {
      await expect(resolveWithin(base, '/etc/passwd')).rejects.toThrow('not relative');
    });

    it('should reject a path above the base', async () => {
      await expect(resolveWithin(base, '../outside/secret.txt')).rejects.toThrow('outside');
    });

    it('should reject a path far above the base', async () => {
      await expect(resolveWithin(base, '../../../../../../etc/passwd')).rejects.toThrow('outside');
    });

    it('should reject a sibling directory sharing the base as a string prefix', async () => {
      await fs.mkdir(`${base}-other`, { recursive: true });
      await expect(resolveWithin(base, '../project-other/x.txt')).rejects.toThrow('outside');
    });
  });

  describe('when the path traverses a symlink pointing outside the base', () => {
    beforeEach(async () => {
      await fs.symlink(outside, path.join(base, 'link'));
    });

    it('should reject reaching a file through the symlink', async () => {
      await expect(resolveWithin(base, 'link/secret.txt')).rejects.toThrow('outside');
    });

    it('should reject the symlink itself', async () => {
      await expect(resolveWithin(base, 'link')).rejects.toThrow('outside');
    });

    // The create case: the target has no realpath of its own yet, so only canonicalizing
    // the target itself would let these through.
    it('should reject a file that does not exist yet through the symlink', async () => {
      await expect(resolveWithin(base, 'link/new-file.txt')).rejects.toThrow('outside');
    });

    it('should reject a directory that does not exist yet through the symlink', async () => {
      await expect(resolveWithin(base, 'link/newdir')).rejects.toThrow('outside');
    });

    it('should reject a deep path that does not exist yet through the symlink', async () => {
      await expect(resolveWithin(base, 'link/a/b/c.txt')).rejects.toThrow('outside');
    });
  });

  describe('when the path is a symlink whose own target does not exist', () => {
    // `realpath` reports ENOENT for this exactly as it does for an absent path, so a walk
    // that climbs past it loses the redirect — while `writeFile` and `mkdir` follow it.
    beforeEach(async () => {
      await fs.mkdir(path.join(outside, 'nested'), { recursive: true });
      await fs.symlink(path.join(outside, 'nested', 'target.txt'), path.join(base, 'link.txt'));
    });

    it('should reject it even though the target does not exist', async () => {
      await expect(resolveWithin(base, 'link.txt')).rejects.toThrow('broken symbolic link');
    });

    it('should not let a write reach the symlink target', async () => {
      const target = path.join(outside, 'nested', 'target.txt');

      await expect(resolveWithin(base, 'link.txt')).rejects.toThrow();

      await expect(fs.access(target)).rejects.toThrow();
    });
  });

  describe('when a path inside the base does not exist yet', () => {
    it('should still allow it', async () => {
      await expect(resolveWithin(base, 'assets/scene/brand-new.composite')).resolves.toBe(
        path.join(base, 'assets', 'scene', 'brand-new.composite'),
      );
    });

    it('should allow a whole new directory tree', async () => {
      await expect(resolveWithin(base, 'a/b/c/d.txt')).resolves.toBe(
        path.join(base, 'a', 'b', 'c', 'd.txt'),
      );
    });
  });
});

describe('readFileRange', () => {
  let file: string;

  beforeEach(async () => {
    const root = await fs.mkdtemp(path.join(os.tmpdir(), 'read-file-range-'));
    file = path.join(root, 'model.glb');
    await fs.writeFile(file, '0123456789');
  });

  afterEach(async () => {
    await fs.rm(path.dirname(file), { recursive: true, force: true });
  });

  describe('when the range lies inside the file', () => {
    it('should return only those bytes', async () => {
      expect((await readFileRange(file, 2, 3)).toString()).toBe('234');
    });
  });

  describe('when the range runs past the end of the file', () => {
    it('should return the bytes up to the end, without allocating the rest', async () => {
      const bytes = await readFileRange(file, 8, 64 * 1024 * 1024);

      expect(bytes.toString()).toBe('89');
      expect(bytes.buffer.byteLength).toBeLessThan(1024 * 1024);
    });

    it('should return no bytes when it starts past the end', async () => {
      expect((await readFileRange(file, 20, 4)).length).toBe(0);
    });
  });

  describe('when the range is not a pair of non-negative integers', () => {
    it('should reject it', async () => {
      await expect(readFileRange(file, -1, 4)).rejects.toThrow('Invalid byte range');
      await expect(readFileRange(file, 0, 1.5)).rejects.toThrow('Invalid byte range');
    });
  });

  describe('when the file does not exist', () => {
    it('should reject', async () => {
      await expect(readFileRange(`${file}.missing`, 0, 4)).rejects.toThrow();
    });
  });
});

describe('resolveWritableWithin', () => {
  let base: string;

  beforeEach(async () => {
    base = await fs.mkdtemp(path.join(os.tmpdir(), 'resolve-writable-'));
    await fs.mkdir(path.join(base, 'assets'), { recursive: true });
    await fs.mkdir(path.join(base, 'node_modules', 'example'), { recursive: true });
    await fs.writeFile(path.join(base, 'package.json'), '{}');
  });

  afterEach(async () => {
    await fs.rm(base, { recursive: true, force: true });
  });

  it('should resolve a scene file, existing or new', async () => {
    await expect(resolveWritableWithin(base, 'assets/model.glb')).resolves.toBe(
      path.join(base, 'assets', 'model.glb'),
    );
    await expect(resolveWritableWithin(base, 'assets/new/model.glb')).resolves.toBe(
      path.join(base, 'assets', 'new', 'model.glb'),
    );
  });

  it.each(['package.json', 'PACKAGE.JSON', 'package.j\u017Fon', 'node_modules/example/index.js'])(
    'should refuse %s',
    async relativePath => {
      await expect(resolveWritableWithin(base, relativePath)).rejects.toThrow(/cannot modify/);
    },
  );

  it('should refuse a file reached through a link inside the project', async () => {
    await fs.symlink(path.join(base, 'package.json'), path.join(base, 'assets', 'config.json'));
    await fs.symlink(path.join(base, 'node_modules'), path.join(base, 'assets', 'deps'));

    await expect(resolveWritableWithin(base, 'assets/config.json')).rejects.toThrow(
      /cannot modify/,
    );
    await expect(resolveWritableWithin(base, 'assets/deps/example/index.js')).rejects.toThrow(
      /cannot modify/,
    );
  });
});
