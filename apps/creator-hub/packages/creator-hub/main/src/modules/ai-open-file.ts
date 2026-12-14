// Opens a file the assistant linked in a reply, or one the creator picked in the Local Assets
// panel. A link is text a model wrote and the panel's path comes from the inspector iframe, so
// the only thing either can name is a file inside the scene open in the editor: a page goes to
// the browser, anything else to the creator's code editor, which shows a file and never runs it.
import fs from 'fs/promises';
import path from 'path';
import { fileURLToPath, pathToFileURL } from 'url';
import { shell } from 'electron';

import * as code from './code';
import { getOpenProjectDir } from './mcp-discovery';
import { isInside } from './static-server';

const BROWSER_EXTENSIONS = new Set(['.html', '.htm']);

const REFUSED = 'Refused to open a path that is not a file of the open scene';

/**
 * A path that starts with two separators, in any mix of `/` and `\`. On Windows that is a share
 * on another machine (`\\host\share`, `//host/share`) or a device path (`\\?\UNC\host\share`,
 * `\\.\`), and opening one connects to that machine, sending the user's Windows credentials.
 */
const REMOTE_PATH = /^[\\/]{2}/;

/** The path `link` names, or null for a `file:` URL that names a host or doesn't parse. */
function linkToPath(link: string, windows: boolean): string | null {
  if (/^file:/i.test(link)) {
    let url: URL;
    try {
      url = new URL(link);
    } catch {
      return null;
    }
    // `file://host/share/x` is a share on that machine.
    if (url.host !== '') return null;
    try {
      return fileURLToPath(url, { windows });
    } catch {
      return null;
    }
  }
  const target = link.split(/[?#]/)[0];
  try {
    return decodeURIComponent(target);
  } catch {
    return target;
  }
}

/**
 * The file of the scene in `projectDir` that `link` names, or null when it names nothing inside
 * the scene. It reads the text only and touches no file, so a link to another machine is refused
 * before anything can connect to it. `paths` is the path module whose rules apply, the platform's
 * by default (`path.win32` checks the Windows rules on any platform).
 */
export function resolveSceneLink(
  projectDir: string,
  link: string,
  paths: path.PlatformPath = path,
): string | null {
  const target = linkToPath(link, paths === path.win32);
  if (target === null || target.includes('\0') || REMOTE_PATH.test(target)) return null;
  const file = paths.resolve(projectDir, target);
  return isInside(projectDir, file, paths) ? file : null;
}

export async function openProjectFile(link: string): Promise<void> {
  const projectDir = getOpenProjectDir();
  if (projectDir === null) throw new Error('No scene is open');
  const target = resolveSceneLink(projectDir, link);
  if (target === null) throw new Error(REFUSED);
  // Only a path inside the scene reaches the disk. Symlinks are resolved on both sides and
  // checked again, so a link inside the scene can't lead out of it.
  const [root, file] = await Promise.all([fs.realpath(projectDir), fs.realpath(target)]);
  if (!isInside(root, file) || !(await fs.stat(file)).isFile()) throw new Error(REFUSED);
  if (BROWSER_EXTENSIONS.has(path.extname(file).toLowerCase())) {
    await shell.openExternal(pathToFileURL(file).href);
    return;
  }
  await code.open(file);
}
