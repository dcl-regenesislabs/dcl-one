import fs from 'fs';
import type * as FsPromises from 'fs/promises';
import os from 'os';
import path from 'path';
import { pathToFileURL } from 'url';
import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';

const { openExternal, openInEditor, projectDir, diskCalls } = vi.hoisted(() => ({
  openExternal: vi.fn(async () => undefined),
  openInEditor: vi.fn(async () => undefined),
  projectDir: { current: null as string | null },
  diskCalls: vi.fn(),
}));

// The real file system, with every call recorded, so a test can tell that a refused link never
// reached the disk.
vi.mock('fs/promises', async importOriginal => {
  const real = await importOriginal<typeof FsPromises>();
  const realpath = (target: string) => {
    diskCalls('realpath', target);
    return real.realpath(target);
  };
  const stat = (target: string) => {
    diskCalls('stat', target);
    return real.stat(target);
  };
  return { ...real, realpath, stat, default: { ...real, realpath, stat } };
});
vi.mock('electron', () => ({ shell: { openExternal } }));
vi.mock('../src/modules/code', () => ({ open: openInEditor }));
vi.mock('../src/modules/mcp-discovery', () => ({ getOpenProjectDir: () => projectDir.current }));
import { openProjectFile, resolveSceneLink } from '../src/modules/ai-open-file';

describe('openProjectFile', () => {
  let tmp: string;
  let scene: string;

  beforeAll(() => {
    tmp = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'ai-open-file-')));
    scene = path.join(tmp, 'my scene');
    fs.mkdirSync(path.join(scene, 'design'), { recursive: true });
    fs.mkdirSync(path.join(scene, 'promote'));
    fs.writeFileSync(path.join(scene, 'design', 'gdd.md'), '# GDD');
    fs.writeFileSync(path.join(scene, 'design', 'play test.md'), '# Notes');
    fs.writeFileSync(path.join(scene, 'promote', 'index.html'), '<html></html>');
    fs.writeFileSync(path.join(tmp, 'outside.md'), 'secret');
    fs.symlinkSync(path.join(tmp, 'outside.md'), path.join(scene, 'design', 'link.md'));
  });

  afterAll(() => fs.rmSync(tmp, { recursive: true, force: true }));

  beforeEach(() => {
    projectDir.current = scene;
    openExternal.mockClear();
    openInEditor.mockClear();
    diskCalls.mockClear();
  });

  it('should open a document of the scene in the code editor', async () => {
    await openProjectFile('design/gdd.md');
    expect(openInEditor).toHaveBeenCalledExactlyOnceWith(path.join(scene, 'design', 'gdd.md'));
    expect(openExternal).not.toHaveBeenCalled();
  });

  it('should open a page of the scene in the browser', async () => {
    const page = path.join(scene, 'promote', 'index.html');
    await openProjectFile('promote/index.html');
    expect(openExternal).toHaveBeenCalledExactlyOnceWith(pathToFileURL(page).href);
    expect(openInEditor).not.toHaveBeenCalled();
  });

  it('should accept an encoded path, an absolute path and a file URL', async () => {
    const notes = path.join(scene, 'design', 'play test.md');
    await openProjectFile('design/play%20test.md#top');
    await openProjectFile(notes);
    await openProjectFile(pathToFileURL(notes).href);
    expect(openInEditor.mock.calls).toEqual([[notes], [notes], [notes]]);
  });

  it('should refuse a path outside the scene', async () => {
    await expect(openProjectFile('../outside.md')).rejects.toThrow();
    await expect(openProjectFile(path.join(tmp, 'outside.md'))).rejects.toThrow();
    expect(openInEditor).not.toHaveBeenCalled();
  });

  it('should refuse a link inside the scene that leads out of it', async () => {
    await expect(openProjectFile('design/link.md')).rejects.toThrow();
    expect(openInEditor).not.toHaveBeenCalled();
  });

  it('should refuse a folder and a missing file', async () => {
    await expect(openProjectFile('design')).rejects.toThrow();
    await expect(openProjectFile('design/missing.md')).rejects.toThrow();
    expect(openInEditor).not.toHaveBeenCalled();
  });

  it('should refuse a link to another machine without touching the disk', async () => {
    for (const link of [
      '//evil.example/share/gdd.md',
      '\\\\evil.example\\share\\gdd.md',
      'file://evil.example/share/gdd.md',
      'file:////evil.example/share/gdd.md',
      '%2F%2Fevil.example/share/gdd.md',
    ]) {
      await expect(openProjectFile(link)).rejects.toThrow('Refused');
    }
    expect(diskCalls).not.toHaveBeenCalled();
    expect(openInEditor).not.toHaveBeenCalled();
    expect(openExternal).not.toHaveBeenCalled();
  });

  it('should refuse while no scene is open', async () => {
    projectDir.current = null;
    await expect(openProjectFile('design/gdd.md')).rejects.toThrow('No scene is open');
  });
});

describe('resolveSceneLink', () => {
  describe('when the rules are Windows ones', () => {
    const scene = 'C:\\Users\\creator\\my scene';
    const resolve = (link: string) => resolveSceneLink(scene, link, path.win32);

    it('should resolve a relative path, an absolute path and a file URL inside the scene', () => {
      const gdd = 'C:\\Users\\creator\\my scene\\design\\gdd.md';
      expect(resolve('design/gdd.md')).toBe(gdd);
      expect(resolve('design\\gdd.md')).toBe(gdd);
      expect(resolve(gdd)).toBe(gdd);
      expect(resolve('file:///C:/Users/creator/my%20scene/design/gdd.md')).toBe(gdd);
      // The URL standard reads `localhost` in a file URL as no host.
      expect(resolve('file://localhost/C:/Users/creator/my%20scene/design/gdd.md')).toBe(gdd);
    });

    it.each([
      ['a UNC path', '\\\\evil.example\\share\\gdd.md'],
      ['a UNC path written with slashes', '//evil.example/share/gdd.md'],
      ['a UNC path with mixed slashes', '\\/evil.example/share/gdd.md'],
      ['a UNC path starting with a slash and a backslash', '/\\evil.example\\share\\gdd.md'],
      ['an encoded UNC path', '%5C%5Cevil.example%5Cshare%5Cgdd.md'],
      ['a long UNC path', '\\\\?\\UNC\\evil.example\\share\\gdd.md'],
      ['a device path to a share', '\\\\.\\UNC\\evil.example\\share\\gdd.md'],
      ['a long path into the scene', '\\\\?\\C:\\Users\\creator\\my scene\\design\\gdd.md'],
      ['a file URL that names a host', 'file://evil.example/share/gdd.md'],
      ['a file URL whose path is a UNC path', 'file:////evil.example/share/gdd.md'],
      ['a path above the scene', '..\\outside.md'],
      ['a path on another drive', 'D:\\design\\gdd.md'],
      ['a sibling folder sharing the prefix', 'C:\\Users\\creator\\my scene-other\\gdd.md'],
    ])('should refuse %s', (_name, link) => {
      expect(resolve(link)).toBeNull();
    });
  });

  describe('when the rules are POSIX ones', () => {
    const scene = '/home/creator/my scene';
    const resolve = (link: string) => resolveSceneLink(scene, link, path.posix);

    it('should resolve a path inside the scene', () => {
      expect(resolve('design/gdd.md')).toBe('/home/creator/my scene/design/gdd.md');
    });

    it.each([
      ['a path starting with two slashes', '//evil.example/share/gdd.md'],
      ['a file URL that names a host', 'file://evil.example/share/gdd.md'],
      ['a path above the scene', '../outside.md'],
      ['a path with a NUL character', 'design/gdd.md\0'],
    ])('should refuse %s', (_name, link) => {
      expect(resolve(link)).toBeNull();
    });
  });
});
