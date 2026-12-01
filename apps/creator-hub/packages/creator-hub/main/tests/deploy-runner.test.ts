import { mkdtemp, mkdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import {
  DEPLOY_TOKEN_ENV,
  parseDeployRunnerLine,
  type DeployRunnerEvent,
} from '../src/modules/deploy-runner-protocol';

// What the fake `sdk-commands` below records, and the error it throws when one is set.
type FakeCli = { calls: [string, string[]][]; fail?: { name: string; message: string } };
const globals = globalThis as typeof globalThis & { __fakeSdkCommands?: FakeCli };

// The two files the runner loads from the scene's `@dcl/sdk-commands`.
const COMPONENTS = 'exports.initComponents = async () => ({ fake: true });\n';
const RUN_COMMAND = `exports.runSdkCommand = async (components, command, args) => {
  const cli = globalThis.__fakeSdkCommands;
  cli.calls.push([command, args]);
  if (cli.fail) {
    const error = new Error(cli.fail.message);
    error.name = cli.fail.name;
    throw error;
  }
};
`;

describe('deploy runner', () => {
  let scene: string;
  let lines: string[];
  let exit: ReturnType<typeof vi.fn>;
  let cli: FakeCli;

  // Runs src/deploy-runner.ts as the Hub would, in the scene folder, and returns its outcome line.
  async function runRunner(argv: string[], env: Record<string, string> = {}) {
    vi.spyOn(process, 'cwd').mockReturnValue(scene);
    vi.spyOn(process, 'argv', 'get').mockReturnValue(['node', 'deploy-runner.js', ...argv]);
    for (const [key, value] of Object.entries(env)) vi.stubEnv(key, value);
    vi.resetModules();
    await import('../src/deploy-runner');
    let event: DeployRunnerEvent | null = null;
    await vi.waitFor(() => {
      event = lines.map(parseDeployRunnerLine).find(Boolean) ?? null;
      expect(event).not.toBeNull();
    });
    return event!;
  }

  beforeEach(async () => {
    scene = await mkdtemp(join(tmpdir(), 'deploy-runner-'));
    const dist = join(scene, 'node_modules', '@dcl', 'sdk-commands', 'dist');
    await mkdir(join(dist, 'components'), { recursive: true });
    await writeFile(join(dist, 'components', 'index.js'), COMPONENTS);
    await writeFile(join(dist, 'run-command.js'), RUN_COMMAND);
    cli = { calls: [] };
    globals.__fakeSdkCommands = cli;
    lines = [];
    vi.spyOn(process.stdout, 'write').mockImplementation(((
      chunk: string,
      callback?: () => void,
    ) => {
      lines.push(String(chunk));
      callback?.();
      return true;
    }) as typeof process.stdout.write);
    exit = vi.fn();
    vi.spyOn(process, 'exit').mockImplementation(exit as unknown as typeof process.exit);
  });

  afterEach(async () => {
    vi.restoreAllMocks();
    vi.unstubAllEnvs();
    delete globals.__fakeSdkCommands;
    await rm(scene, { recursive: true, force: true });
  });

  describe('when the deploy server starts', () => {
    let event: DeployRunnerEvent;

    beforeEach(async () => {
      event = await runRunner(['--dir', '/scene', '--programmatic'], {
        [DEPLOY_TOKEN_ENV]: 'token-example-123',
      });
    });

    it("should run the scene's deploy command with the runner's arguments and the token", () => {
      expect(cli.calls).toEqual([
        ['deploy', ['--dir', '/scene', '--programmatic', '--deploy-token', 'token-example-123']],
      ]);
    });

    it('should print the ready line and stay alive on the server', () => {
      expect({ event, exited: exit.mock.calls.length }).toEqual({
        event: { kind: 'ready' },
        exited: 0,
      });
    });
  });

  describe('when the Hub sends no token', () => {
    beforeEach(async () => {
      await runRunner(['--programmatic']);
    });

    it('should run the deploy command without one', () => {
      expect(cli.calls).toEqual([['deploy', ['--programmatic']]]);
    });
  });

  describe('when the deploy command fails', () => {
    let event: DeployRunnerEvent;

    beforeEach(async () => {
      cli.fail = { name: 'DEPLOY_MISSING_TARGET_CONTENT', message: 'No target content.' };
      event = await runRunner(['--programmatic']);
    });

    it('should print the error with its name, then exit with code 1', () => {
      expect({ event, exit: exit.mock.calls }).toEqual({
        event: {
          kind: 'failed',
          error: { name: 'DEPLOY_MISSING_TARGET_CONTENT', message: 'No target content.' },
        },
        exit: [[1]],
      });
    });
  });
});
