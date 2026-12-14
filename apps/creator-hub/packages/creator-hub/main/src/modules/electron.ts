import path from 'path';
import fs from 'fs/promises';
import {
  app,
  BrowserWindow,
  clipboard,
  dialog,
  type OpenDialogOptions,
  type SaveDialogOptions,
  shell,
} from 'electron';
import log from 'electron-log/main';
import { getDefaultScenesPath } from '/shared/paths';
import type { Env } from '/shared/types/env';
import type { DeploymentLogEntry, RendererErrorLogEntry } from '/shared/types/ipc';

/** Where the environment override came from: an `--env` launch argument or the app settings. */
export type EnvSource = 'argument' | 'setting';

let envOverride: { env: Env; source: EnvSource } | null = null;

export function setEnvOverride(value: Env | null, source: EnvSource = 'argument') {
  envOverride = value ? { env: value, source } : null;
}

export function getEnvOverride(): Env | null {
  return envOverride?.env ?? null;
}

/** Whether an `--env` launch argument picked the environment, which the settings can't change. */
export function isEnvFromArgument(): boolean {
  return envOverride?.source === 'argument';
}

export function getHome() {
  return app.getPath('home');
}

/** Where new scenes go unless the user picks another folder. */
export function getDefaultScenesPathForUser() {
  return getDefaultScenesPath(getHome());
}

export function getUserDataPath() {
  return app.getPath('userData');
}

export function getAppDataPath() {
  return app.getPath('appData');
}

export function getAppHomeLegacy() {
  return path.join(getHome(), '.decentraland');
}

export async function getWorkspaceConfigPath(_path: string) {
  const editorHomePath = path.join(_path, '.editor');
  try {
    await fs.stat(_path);
  } catch (error) {
    await fs.mkdir(editorHomePath, { recursive: true });
  }
  return editorHomePath;
}

export async function showOpenDialog(opts: Partial<OpenDialogOptions>): Promise<string[]> {
  const window = BrowserWindow.getFocusedWindow();
  if (!window) return [];

  const { filePaths } = await dialog.showOpenDialog(window, opts);
  return filePaths;
}

export async function showSaveDialog(opts: Partial<SaveDialogOptions>): Promise<string | null> {
  const window = BrowserWindow.getFocusedWindow();
  if (!window) return null;

  const { canceled, filePath } = await dialog.showSaveDialog(window, opts);
  return canceled || !filePath ? null : filePath;
}

const EXTERNAL_SCHEMES = new Set(['https:', 'mailto:', 'decentraland:']);
const LOOPBACK_HOSTS = new Set(['localhost', '127.0.0.1']);

const isOpenable = ({ protocol, hostname }: URL) =>
  EXTERNAL_SCHEMES.has(protocol) || (protocol === 'http:' && LOOPBACK_HOSTS.has(hostname));

/** Opens an https, mailto, `decentraland://` or loopback http link with the OS; rejects any other. */
export async function openExternal(url: string) {
  if (!URL.canParse(url) || !isOpenable(new URL(url))) {
    throw new Error('Refused to open a link outside the allowed schemes');
  }
  await shell.openExternal(url);
}

/**
 * Opens a `decentraland://` link in the installed desktop client. Resolves false when no app
 * handles the scheme: macOS and Linux then do nothing at all, so the caller can fall back to
 * the web.
 */
export async function openDeepLink(url: string): Promise<boolean> {
  if (!url.startsWith('decentraland://')) throw new Error('Not a decentraland:// link');
  if (!app.getApplicationNameForProtocol(url)) return false;
  await shell.openExternal(url);
  return true;
}

export async function getAppVersion() {
  return app.getVersion();
}

export async function copyToClipboard(text: string) {
  await clipboard.writeText(text);
}

// A dialog opened in one window by a press in another (the detached chat's Record button) is
// otherwise behind the window the user is looking at.
export async function focusWindow(sender: Electron.WebContents) {
  const window = BrowserWindow.fromWebContents(sender);
  if (!window || window.isDestroyed()) return;
  if (window.isMinimized()) window.restore();
  window.focus();
}

export async function logDeployment(entry: DeploymentLogEntry): Promise<void> {
  if (entry.outcome === 'published') {
    log.info(
      `[Deploy] Published "${entry.title}" to ${entry.target} at ${entry.baseParcel}: ${entry.rootCID}`,
    );
  } else if (entry.outcome === 'status') {
    const message = `[Deploy] Asset bundle status of ${entry.rootCID} from ${entry.registry}: ${entry.result}`;
    if (entry.result === 'polling' || entry.result === 'complete') log.info(message);
    else log.warn(message);
  } else {
    log.warn(`[Deploy] Publish failed: ${entry.error}`);
  }
}

/** Enough for a stack and a component stack; a renderer can't flood the log through it. */
const RENDERER_ERROR_MAX_LENGTH = 8000;

const cap = (text: string) =>
  text.length > RENDERER_ERROR_MAX_LENGTH
    ? `${text.slice(0, RENDERER_ERROR_MAX_LENGTH)}… [${text.length - RENDERER_ERROR_MAX_LENGTH} more characters]`
    : text;

export async function logRendererError(entry: RendererErrorLogEntry): Promise<void> {
  const boundary = cap(String(entry.boundary));
  const error = cap(String(entry.error));
  const componentStack = entry.componentStack && cap(String(entry.componentStack));
  log.error(`[ErrorBoundary:${boundary}] ${error}${componentStack ? `\n${componentStack}` : ''}`);
}

/** Picks up an identity through the desktop process, which has no browser Origin. */
export async function fetchAuthIdentity(baseUrl: string, id: string, verifier: string) {
  const url = new URL(baseUrl);
  const path = url.pathname.replace(/\/+$/, '');
  const relayHost = /^auth-api\.decentraland\.(org|zone|today)$/.test(url.hostname) && !path;
  const oneGateway = url.hostname === 'dcl.dev' && path === '/auth-api';
  if (
    url.protocol !== 'https:' ||
    url.port ||
    url.username ||
    url.password ||
    url.search ||
    url.hash ||
    !(relayHost || oneGateway) ||
    !/^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i.test(id) ||
    !/^[a-zA-Z0-9_-]{43}$/.test(verifier)
  ) {
    throw new Error('Invalid identity pickup');
  }
  url.pathname = `${path}/identities/${id}`;
  const response = await fetch(url, {
    headers: { 'x-identity-verifier': verifier },
    redirect: 'error',
    signal: AbortSignal.timeout(15_000),
  });
  return { status: response.status, body: response.ok ? await response.text() : '' };
}
