import fs from 'fs/promises';
import { realpath as realpathCallback } from 'fs';
import nodePath from 'path';
import { promisify } from 'util';
import { shell } from 'electron';

import { resolveWithin } from '/shared/resolve-within';
import { isSceneContentPath } from '/shared/writable-path';

type WriteFileData = Parameters<typeof fs.writeFile>[1];
type WriteFileOptions = Parameters<typeof fs.writeFile>[2];

export async function resolve(...paths: string[]) {
  return nodePath.resolve(...paths);
}

export { resolveWithin };

export async function readFile(path: string) {
  return fs.readFile(path);
}

/** Up to `length` bytes of the file from `offset`, read without loading the rest of it. */
export async function readFileRange(path: string, offset: number, length: number) {
  if (!Number.isSafeInteger(offset) || !Number.isSafeInteger(length) || offset < 0 || length < 0) {
    throw new Error(`Invalid byte range: ${offset}+${length}`);
  }
  const file = await fs.open(path, 'r');
  try {
    // Never allocate past the end of the file, whatever length was asked for.
    const count = Math.max(0, Math.min(length, (await file.stat()).size - offset));
    const buffer = Buffer.alloc(count);
    const { bytesRead } = await file.read(buffer, 0, count, offset);
    return buffer.subarray(0, bytesRead);
  } finally {
    await file.close();
  }
}

export async function writeFile(path: string, content: WriteFileData, options?: WriteFileOptions) {
  await fs.mkdir(nodePath.dirname(path), { recursive: true });
  await fs.writeFile(path, content, options);
}

export async function exists(path: string) {
  try {
    await fs.stat(path);
    return true;
  } catch (error) {
    return false;
  }
}

export async function rm(path: string, options?: { recursive?: boolean }) {
  await fs.rm(path, options);
}

export async function rename(oldPath: string, newPath: string) {
  await fs.rename(oldPath, newPath);
}

export async function readdir(path: string) {
  return fs.readdir(path);
}

export async function isDirectory(path: string) {
  try {
    const stats = await fs.stat(path);
    return stats.isDirectory();
  } catch (_) {
    return false;
  }
}

/**
 * Returns whether or not the provided directory is writable (can create files/folders inside it).
 * The directory should exist. If it doesn't, it will return false.
 */
export async function isWritable(path: string): Promise<boolean> {
  const testFilePath = nodePath.join(path, '.Test-Write' + Date.now());

  try {
    // Try to create the file and then delete it
    await fs.writeFile(testFilePath, '');
    await fs.rm(testFilePath);
    return true;
  } catch (error) {
    return false; // Permission denied, directory does't exist or some other error
  }
}

export async function mkdir(path: string, options?: { recursive?: boolean }) {
  await fs.mkdir(path, options);
}

export async function rmdir(path: string) {
  await fs.rmdir(path);
}

export async function stat(path: string) {
  return fs.stat(path);
}

export async function cp(src: string, dest: string, options?: { recursive?: boolean }) {
  await fs.cp(src, dest, options);
}

export async function openPath(path: string) {
  await shell.openPath(path);
}

/**
 * Reveals `path` in the OS file manager, selecting it without opening it.
 *
 * Preferred over `openPath` for any path this process did not choose itself: `openPath`
 * invokes the handler the OS registered for the path's type, and some types run on open. A
 * "is it a directory" test does not distinguish them, since a macOS bundle is a directory.
 */
export async function showItemInFolder(path: string) {
  shell.showItemInFolder(path);
}

const realpathNative = promisify(realpathCallback.native);

/**
 * `resolveWithin` for a path the Inspector creates, changes or deletes. The path is checked as
 * written and again as the file system stores it: a case-insensitive volume, a Windows short
 * name or a link inside `base` can reach a file under a different name.
 */
export async function resolveWritableWithin(base: string, relativePath: string) {
  const resolved = await resolveWithin(base, relativePath);
  const stored = nodePath.relative(
    await storedPath(nodePath.resolve(base)),
    await storedPath(resolved),
  );
  if (!isSceneContentPath(relativePath) || !isSceneContentPath(stored)) {
    throw new Error(`The editor cannot modify "${relativePath}"`);
  }
  return resolved;
}

// The nearest existing ancestor as the file system stores it, then the rest as written.
async function storedPath(target: string) {
  const rest: string[] = [];
  let current = target;
  for (;;) {
    try {
      return nodePath.join(await realpathNative(current), ...rest);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error;
      const parent = nodePath.dirname(current);
      if (parent === current) return target;
      rest.unshift(nodePath.basename(current));
      current = parent;
    }
  }
}
