import { constants as fsConstants } from 'node:fs';
import fs from 'node:fs/promises';
import path from 'node:path';

import { leavesBase } from '/shared/paths';
import { resolveWithin } from '/shared/resolve-within';
import { isSceneContentPath } from '/shared/writable-path';

// Reversibility layer, borrowing Genesis-Plaza dedup.cjs's pattern: pristine originals are
// mirrored into a single `.optimize/backup/` dir tracked by a manifest, and that dir is
// excluded from the deploy bundle via a marker-delimited `.dclignore` block that revert can
// strip exactly. The newly created sidecar textures are NOT ignored — they must deploy.

export const OPTIMIZE_DIR = '.optimize';
// Where externalized textures go, under the inspector-managed `assets/` folder so they show in
// Local Assets. Not dot-prefixed: these files must deploy, unlike the backup. Scenes optimized
// before the move keep their folder — the manifest records which one a scene uses.
// GLBs reach it through `../` URIs; the Bevy explorer resolves those only from
// decentraland/bevy-explorer commit 7546497 on (older builds render such models with just their
// emissive map). That is a client bug, fixed there — don't work around it by relocating textures.
export const TEXTURES_DIR = 'assets/optimized-textures';
export const LEGACY_TEXTURES_DIR = 'optimized-textures';
const BACKUP_SUBDIR = 'backup';
const MANIFEST_NAME = 'manifest.json';
const DCLIGNORE = '.dclignore';
const DCLIGNORE_MARKER = '# --- creator-hub optimize backup (auto-generated, do not edit) ---';
const DCLIGNORE_END_MARKER = '# --- end of creator-hub optimize block ---';
// Entry count of the block as written before the end marker existed, so those can still be
// stripped exactly.
const LEGACY_BLOCK_LINES = 3;
const MANIFEST_VERSION = 1;

// What a run left on disk for one GLB, so the next run can tell "still my output, same options"
// from a file the creator re-exported. Re-processing an already-optimized GLB rewrites it with a
// fraction-of-a-percent size change (re-serialization, not rounding) and costs a full pass.
export type OutputRecord = {
  size: number;
  mtimeMs: number;
  options: string; // hash of the OptimizeOptions the output was produced with
};

export type OptimizeManifest = {
  version: number;
  createdAt: number;
  updatedAt: number; // last run that wrote this manifest
  texturesDir: string; // project-relative posix dir the sidecars live in (see TEXTURES_DIR)
  // Options hash the sidecars currently on disk were produced with, so the next run can tell its
  // own reusable output from a previous run's, which was encoded to different sizes/format.
  // Null in manifests written before this field existed — treated as "not reusable".
  optionsKey: string | null;
  modifiedGlbs: string[]; // project-relative posix paths of GLBs overwritten in place
  createdFiles: string[]; // project-relative posix paths of sidecar textures written
  // project-relative posix paths of original textures moved into the backup because a
  // sidecar superseded them (absent in manifests written before this field existed)
  removedFiles: string[];
  outputs: Record<string, OutputRecord>; // keyed by the GLB's project-relative posix path
};

const toPosix = (value: string) => value.split(path.sep).join('/');

// Every path the manifest names is joined onto the project (or its backup mirror) and then
// copied to or deleted, so each one must resolve inside that root.
export function resolveInside(root: string, relPath: string): string {
  const rootAbs = path.resolve(root);
  const abs = path.resolve(rootAbs, relPath);
  const rel = path.relative(rootAbs, abs);
  if (!rel || leavesBase(rel)) {
    throw new Error(`Refusing to touch "${relPath}": it resolves outside the project`);
  }
  return abs;
}

/**
 * `resolveInside`, then checked on disk: no folder on the way may be a link that leaves the
 * project, and the entry itself may not be a link, because copying to or deleting it would
 * follow the link. `root` is the project or a folder inside it (such as the backup mirror).
 */
export async function resolveOnDisk(
  projectPath: string,
  root: string,
  relPath: string,
): Promise<string> {
  const abs = resolveInside(root, relPath);
  await resolveWithin(projectPath, path.relative(path.resolve(projectPath), abs));
  if (await isLink(abs)) {
    throw new Error(`Refusing to touch "${relPath}": it is a link`);
  }
  return abs;
}

async function isLink(abs: string): Promise<boolean> {
  try {
    return (await fs.lstat(abs)).isSymbolicLink();
  } catch {
    return false;
  }
}

const IMAGE_EXTENSIONS = /\.(png|jpe?g|webp|ktx2|avif|gif|bmp)$/i;

const isPathList = (value: unknown, accepts: (path: string) => boolean): value is string[] =>
  Array.isArray(value) &&
  value.every(item => typeof item === 'string' && isSceneContentPath(item) && accepts(item));

// The manifest is a file inside the scene, so its shape is checked rather than trusted, and each
// list may only name the kind of file the optimizer itself records there.
function isValidManifest(manifest: OptimizeManifest): boolean {
  const { texturesDir } = manifest;
  return (
    (texturesDir === TEXTURES_DIR || texturesDir === LEGACY_TEXTURES_DIR) &&
    isPathList(manifest.modifiedGlbs, rel => rel.toLowerCase().endsWith('.glb')) &&
    isPathList(manifest.createdFiles, rel => rel.startsWith(`${texturesDir}/`)) &&
    isPathList(manifest.removedFiles, rel => IMAGE_EXTENSIONS.test(rel)) &&
    isOutputMap(manifest.outputs)
  );
}

function isOutputMap(value: unknown): value is Record<string, OutputRecord> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return false;
  return Object.values(value).every(
    record =>
      typeof record === 'object' &&
      record !== null &&
      typeof record.size === 'number' &&
      typeof record.mtimeMs === 'number' &&
      typeof record.options === 'string',
  );
}

export function optimizeDir(projectPath: string): string {
  return path.join(projectPath, OPTIMIZE_DIR);
}

function backupDir(projectPath: string): string {
  return path.join(optimizeDir(projectPath), BACKUP_SUBDIR);
}

// The manifest, or null when there is none or it cannot be used.
export async function readManifest(projectPath: string): Promise<OptimizeManifest | null> {
  return loadManifest(projectPath).catch(() => null);
}

// The manifest, or null when there is none; throws when one exists but cannot be used.
export async function loadManifest(projectPath: string): Promise<OptimizeManifest | null> {
  const file = await resolveOnDisk(projectPath, optimizeDir(projectPath), MANIFEST_NAME);
  let text: string;
  try {
    text = await fs.readFile(file, 'utf8');
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return null;
    throw error;
  }
  const manifest = JSON.parse(text) as Partial<OptimizeManifest> &
    Pick<OptimizeManifest, 'version' | 'createdAt'>;
  // Fields added after the first manifests shipped default to what those runs did.
  const read: OptimizeManifest = {
    modifiedGlbs: [],
    createdFiles: [],
    ...manifest,
    updatedAt: manifest.updatedAt ?? manifest.createdAt,
    texturesDir: manifest.texturesDir ?? LEGACY_TEXTURES_DIR,
    removedFiles: manifest.removedFiles ?? [],
    optionsKey: manifest.optionsKey ?? null,
    outputs: manifest.outputs ?? {},
  };
  if (!isValidManifest(read)) throw new Error('The optimize manifest is not valid');
  return read;
}

// Returns the manifest as written (with this write's `updatedAt`); the input is left untouched.
export async function writeManifest(
  projectPath: string,
  manifest: OptimizeManifest,
): Promise<OptimizeManifest> {
  const written = { ...manifest, updatedAt: Date.now() };
  await resolveOnDisk(projectPath, projectPath, OPTIMIZE_DIR);
  await fs.mkdir(optimizeDir(projectPath), { recursive: true });
  const file = await resolveOnDisk(projectPath, optimizeDir(projectPath), MANIFEST_NAME);
  await fs.writeFile(file, JSON.stringify(written, null, 2), 'utf8');
  return written;
}

export function createManifest(): OptimizeManifest {
  return {
    version: MANIFEST_VERSION,
    createdAt: Date.now(),
    updatedAt: Date.now(),
    texturesDir: TEXTURES_DIR,
    modifiedGlbs: [],
    createdFiles: [],
    removedFiles: [],
    optionsKey: null,
    outputs: {},
  };
}

export async function hasBackup(projectPath: string): Promise<boolean> {
  return (await readManifest(projectPath)) !== null;
}

// Mirror an original file into the backup dir, once. `relPath` is project-relative posix.
export async function backupFile(projectPath: string, relPath: string): Promise<void> {
  const source = await resolveOnDisk(projectPath, projectPath, relPath);
  const dest = await resolveOnDisk(projectPath, backupDir(projectPath), relPath);
  try {
    await fs.access(dest);
    return; // already backed up (idempotent across re-runs before a revert)
  } catch {
    // not yet backed up
  }
  await fs.mkdir(path.dirname(dest), { recursive: true });
  await fs.copyFile(source, dest, fsConstants.COPYFILE_EXCL);
}

// Move a project file into the backup (same relative path), so revert can put it back.
export async function stashFile(projectPath: string, relPath: string): Promise<void> {
  await backupFile(projectPath, relPath);
  await fs.rm(await resolveOnDisk(projectPath, projectPath, relPath), { force: true });
}

export async function ensureDclignoreBlock(projectPath: string): Promise<void> {
  const file = await resolveOnDisk(projectPath, projectPath, DCLIGNORE);
  let existing = '';
  try {
    existing = await fs.readFile(file, 'utf8');
  } catch {
    // no .dclignore yet — create one
  }
  if (existing.includes(DCLIGNORE_MARKER)) return;

  const prefix = existing.length > 0 && !existing.endsWith('\n') ? '\n' : '';
  const block = [DCLIGNORE_MARKER, OPTIMIZE_DIR, `${OPTIMIZE_DIR}/**`, DCLIGNORE_END_MARKER].join(
    '\n',
  );
  await fs.writeFile(file, `${existing}${prefix}${block}\n`, 'utf8');
}

export async function stripDclignoreBlock(projectPath: string): Promise<void> {
  const file = await resolveOnDisk(projectPath, projectPath, DCLIGNORE);
  let text: string;
  try {
    text = await fs.readFile(file, 'utf8');
  } catch {
    return;
  }
  const markerIdx = text.indexOf(DCLIGNORE_MARKER);
  if (markerIdx === -1) return;

  // Everything from the marker through the end marker goes; a block written before the end
  // marker existed is exactly LEGACY_BLOCK_LINES long. A preceding newline goes with it.
  let start = markerIdx;
  if (start > 0 && text[start - 1] === '\n') start -= 1;
  const lines = text.slice(markerIdx).split('\n');
  const endIdx = lines.indexOf(DCLIGNORE_END_MARKER);
  const removed = lines.slice(0, endIdx === -1 ? LEGACY_BLOCK_LINES : endIdx + 1).join('\n');
  const rest = text.slice(markerIdx + removed.length);
  const cleaned = text.slice(0, start) + rest;

  if (cleaned.trim().length === 0) {
    await fs.rm(file, { force: true });
  } else {
    await fs.writeFile(file, cleaned, 'utf8');
  }
}

// Restore originals from backup, delete created sidecars, strip the .dclignore block, and
// remove the .optimize dir. Returns the count of restored GLBs.
export async function revertFromManifest(
  projectPath: string,
  manifest: OptimizeManifest,
): Promise<number> {
  // Every entry is checked before the first byte moves, so an invalid manifest fails the whole
  // revert instead of restoring half the scene and then throwing.
  if (!isValidManifest(manifest)) throw new Error('The optimize manifest is not valid');
  await resolveOnDisk(projectPath, projectPath, OPTIMIZE_DIR);
  await resolveOnDisk(projectPath, projectPath, DCLIGNORE);
  const modified = await Promise.all(
    manifest.modifiedGlbs.map(rel => resolvePair(projectPath, rel)),
  );
  const created = await Promise.all(
    manifest.createdFiles.map(rel => resolveOnDisk(projectPath, projectPath, rel)),
  );
  const removed = await Promise.all(
    manifest.removedFiles.map(rel => resolvePair(projectPath, rel)),
  );
  const texturesDir = await resolveOnDisk(projectPath, projectPath, manifest.texturesDir);

  let restored = 0;
  for (const { backup, target } of modified) {
    if (await restoreFile(backup, target)) restored++;
  }

  for (const abs of created) {
    await fs.rm(abs, { force: true });
  }

  for (const { backup, target } of removed) {
    await restoreFile(backup, target);
  }

  await stripDclignoreBlock(projectPath);
  await fs.rm(optimizeDir(projectPath), { recursive: true, force: true });
  // rmdir only succeeds on an empty dir, so a folder the creator also put files in is preserved.
  await fs.rmdir(texturesDir).catch(() => {});
  return restored;
}

async function resolvePair(
  projectPath: string,
  rel: string,
): Promise<{ backup: string; target: string }> {
  return {
    backup: await resolveOnDisk(projectPath, backupDir(projectPath), rel),
    target: await resolveOnDisk(projectPath, projectPath, rel),
  };
}

// False when there is nothing in the backup for this entry (skipped, not an error).
async function restoreFile(backup: string, target: string): Promise<boolean> {
  let stat;
  try {
    stat = await fs.lstat(backup);
  } catch {
    return false;
  }
  if (!stat.isFile()) throw new Error(`Refusing to restore "${backup}": it is not a file`);
  await fs.mkdir(path.dirname(target), { recursive: true });
  await fs.copyFile(backup, target);
  return true;
}

export { toPosix };
