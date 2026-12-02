import fs from 'node:fs/promises';
import nodePath from 'node:path';

import { isInside } from './paths';

/**
 * Resolves `relativePath` against `base` and returns it only if the result stays inside
 * `base`.
 *
 * @throws if `relativePath` is absolute, resolves outside `base`, or reaches it through a
 * symbolic link that points outside `base` — including a link whose own target does not
 * exist.
 */
export async function resolveWithin(base: string, relativePath: string) {
  if (nodePath.isAbsolute(relativePath)) {
    throw new Error(`Path is not relative: ${relativePath}`);
  }

  const resolvedBase = nodePath.resolve(base);
  const resolved = nodePath.resolve(resolvedBase, relativePath);

  assertInside(resolvedBase, resolved, relativePath);

  const realBase = await realpathOrNull(resolvedBase);
  if (!realBase) {
    // `base` does not exist yet, so there are no links to follow and nothing further to
    // canonicalize against.
    return resolved;
  }

  assertInside(realBase, await realpathOfNearestAncestor(resolved, relativePath), relativePath);

  return resolved;
}

/**
 * Canonical path of `target` if it exists, else of its closest existing ancestor.
 *
 * Canonicalizing the deepest *existing* ancestor rather than `target` is what makes this
 * usable for paths being created: a new file has no `realpath`, but every directory on the
 * way to it does. `nodePath.resolve` has already collapsed any `..`, so a suffix that is
 * genuinely absent cannot climb back out of what this returns.
 *
 * @throws if a component is a symbolic link whose target does not exist. `realpath` reports
 * ENOENT both for that and for a path that is simply absent, so without `lstat` to tell them
 * apart the walk would climb past the link and ignore where it points — while `writeFile`
 * and `mkdir` do follow it. Rejecting is deliberate: such a link cannot be read from anyway,
 * and resolving one to decide whether its target would land inside `base` is more than any
 * scene needs.
 */
async function realpathOfNearestAncestor(target: string, original: string) {
  let current = target;

  for (;;) {
    const real = await realpathOrNull(current);
    if (real) return real;

    if (await isSymbolicLink(current)) {
      throw new Error(`Path is a broken symbolic link: ${original}`);
    }

    const parent = nodePath.dirname(current);
    if (parent === current) return current; // reached the filesystem root
    current = parent;
  }
}

async function isSymbolicLink(path: string) {
  try {
    return (await fs.lstat(path)).isSymbolicLink();
  } catch {
    return false;
  }
}

function assertInside(base: string, resolved: string, original: string) {
  if (!isInside(base, resolved)) {
    throw new Error(`Path is outside its allowed directory: ${original}`);
  }
}

async function realpathOrNull(path: string) {
  try {
    return await fs.realpath(path);
  } catch {
    return null;
  }
}
