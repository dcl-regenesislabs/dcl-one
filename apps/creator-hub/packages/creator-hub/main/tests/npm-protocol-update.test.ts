import fs from 'fs';
import os from 'os';
import path from 'path';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const mocks = vi.hoisted(() => ({ run: vi.fn() }));
vi.mock('electron-log/main', () => ({
  default: { info: vi.fn(), warn: vi.fn(), error: vi.fn() },
}));
vi.mock('../src/modules/bin', () => ({ run: mocks.run, StreamError: class extends Error {} }));

import { updateUnguardedProtocol } from '../src/modules/npm';

const ENCODER = 'out-js/decentraland/kernel/comms/rfc5/ws_comms.gen.js';
const UNGUARDED = 'for (const v of message.recipients) {\n';
const GUARDED =
  'for (const v of (_a = message.recipients) !== null && _a !== void 0 ? _a : []) {\n';
const NPM_FLAGS = ['--fetch-retries=0', '--no-audit', '--no-fund', '--loglevel', 'error'];

function writePackage(dir: string, name: string, files: Record<string, string> = {}) {
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(dir, 'package.json'), JSON.stringify({ name, version: '1.0.0' }));
  for (const [file, content] of Object.entries(files)) {
    fs.mkdirSync(path.dirname(path.join(dir, file)), { recursive: true });
    fs.writeFileSync(path.join(dir, file), content);
  }
}

// An npm run that ends when finish() or kill() is called; as in bin.ts, kill() settles wait()
// without an error.
function npmRun({ onWait, fails = false }: { onWait?: () => void; fails?: boolean } = {}) {
  let settle: () => void = () => undefined;
  const ended = new Promise<void>(done => (settle = done));
  return {
    wait: vi.fn(() => {
      onWait?.();
      return fails ? Promise.reject(new Error('network')) : ended;
    }),
    kill: vi.fn(async () => settle()),
    finish: () => settle(),
  };
}

// An npm run that has already finished.
function finishedRun() {
  const npm = npmRun();
  npm.finish();
  return npm;
}

describe('updateUnguardedProtocol', () => {
  let project: string;
  let protocolDir: string;

  function npmCalls() {
    return mocks.run.mock.calls.map(([, , options]) => options.args);
  }

  beforeEach(() => {
    vi.clearAllMocks();
    project = fs.mkdtempSync(path.join(os.tmpdir(), 'protocol-update-'));
    writePackage(project, 'scene');
    protocolDir = path.join(project, 'node_modules/@dcl/protocol');
  });

  afterEach(() => {
    vi.useRealTimers();
    fs.rmSync(project, { recursive: true, force: true });
  });

  describe('when the preview relays through mini-comms', () => {
    beforeEach(() => {
      writePackage(path.join(project, 'node_modules/@dcl/sdk-commands'), '@dcl/sdk-commands');
      writePackage(path.join(project, 'node_modules/@dcl/mini-comms'), '@dcl/mini-comms');
    });

    describe('and its protocol throws on a missing recipients field', () => {
      beforeEach(() => writePackage(protocolDir, '@dcl/protocol', { [ENCODER]: UNGUARDED }));

      it('should update @dcl/protocol in the scene', async () => {
        mocks.run.mockImplementation(finishedRun);

        await expect(updateUnguardedProtocol(project)).resolves.toBe(true);

        expect(mocks.run).toHaveBeenCalledExactlyOnceWith('npm', 'npm', {
          args: ['update', '@dcl/protocol', ...NPM_FLAGS],
          cwd: project,
        });
      });

      it('should leave the scene as it is when npm fails', async () => {
        mocks.run.mockReturnValue(npmRun({ fails: true }));

        await expect(updateUnguardedProtocol(project)).resolves.toBe(false);

        expect(npmCalls()).toEqual([['update', '@dcl/protocol', ...NPM_FLAGS]]);
      });

      it('should stop npm after 30 seconds', async () => {
        vi.useFakeTimers();
        const update = npmRun();
        mocks.run.mockReturnValue(update);

        const result = updateUnguardedProtocol(project);
        await vi.waitFor(() => expect(mocks.run).toHaveBeenCalled());
        await vi.advanceTimersByTimeAsync(30_000);

        await expect(result).resolves.toBe(false);
        expect(update.kill).toHaveBeenCalledTimes(1);
        expect(npmCalls()).toEqual([['update', '@dcl/protocol', ...NPM_FLAGS]]);
      });

      it('should reinstall the scene when the stopped update left no protocol', async () => {
        vi.useFakeTimers();
        const update = npmRun({ onWait: () => fs.rmSync(protocolDir, { recursive: true }) });
        mocks.run.mockReturnValueOnce(update).mockImplementationOnce(finishedRun);

        const result = updateUnguardedProtocol(project);
        await vi.waitFor(() => expect(mocks.run).toHaveBeenCalled());
        await vi.advanceTimersByTimeAsync(30_000);

        await expect(result).resolves.toBe(false);
        expect(npmCalls()).toEqual([
          ['update', '@dcl/protocol', ...NPM_FLAGS],
          ['install', ...NPM_FLAGS],
        ]);
      });
    });

    describe('and its protocol is missing', () => {
      it('should reinstall the scene from its lock file', async () => {
        mocks.run.mockImplementation(finishedRun);

        await expect(updateUnguardedProtocol(project)).resolves.toBe(false);

        expect(npmCalls()).toEqual([['install', ...NPM_FLAGS]]);
      });
    });

    describe('and its protocol encodes a missing recipients field', () => {
      beforeEach(() => writePackage(protocolDir, '@dcl/protocol', { [ENCODER]: GUARDED }));

      it('should leave the scene alone', async () => {
        await expect(updateUnguardedProtocol(project)).resolves.toBe(false);
        expect(mocks.run).not.toHaveBeenCalled();
      });
    });
  });

  describe('when the mini-comms and protocol are nested under sdk-commands', () => {
    beforeEach(() => {
      const sdkCommands = path.join(project, 'node_modules/@dcl/sdk-commands');
      writePackage(sdkCommands, '@dcl/sdk-commands');
      const miniComms = path.join(sdkCommands, 'node_modules/@dcl/mini-comms');
      writePackage(miniComms, '@dcl/mini-comms');
      writePackage(path.join(miniComms, 'node_modules/@dcl/protocol'), '@dcl/protocol', {
        [ENCODER]: UNGUARDED,
      });
    });

    it('should update @dcl/protocol in the scene', async () => {
      mocks.run.mockImplementation(finishedRun);

      await expect(updateUnguardedProtocol(project)).resolves.toBe(true);
      expect(npmCalls()).toEqual([['update', '@dcl/protocol', ...NPM_FLAGS]]);
    });
  });

  describe('when sdk-commands relays with its own encoder', () => {
    beforeEach(() => {
      writePackage(path.join(project, 'node_modules/@dcl/sdk-commands'), '@dcl/sdk-commands', {
        'dist/commands/start/server/rooms.js': '',
      });
      writePackage(path.join(project, 'node_modules/@dcl/mini-comms'), '@dcl/mini-comms');
      writePackage(protocolDir, '@dcl/protocol', { [ENCODER]: UNGUARDED });
    });

    it('should leave the scene alone', async () => {
      await expect(updateUnguardedProtocol(project)).resolves.toBe(false);
      expect(mocks.run).not.toHaveBeenCalled();
    });
  });

  describe('when the scene has no sdk-commands', () => {
    it('should leave the scene alone', async () => {
      await expect(updateUnguardedProtocol(project)).resolves.toBe(false);
      expect(mocks.run).not.toHaveBeenCalled();
    });
  });
});
