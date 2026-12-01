import { beforeEach, describe, expect, it, vi } from 'vitest';

const mocks = vi.hoisted(() => ({ openExternal: vi.fn() }));

vi.mock('electron', () => ({ shell: { openExternal: mocks.openExternal } }));
vi.mock('electron-log/main', () => ({ default: { warn: vi.fn() } }));

import { openExternal } from '../src/modules/electron';

describe('openExternal', () => {
  beforeEach(() => {
    mocks.openExternal.mockReset().mockResolvedValue(undefined);
  });

  describe('when the renderer asks for a web, mail or desktop client link', () => {
    it.each([
      'https://etherscan.io/tx/0xa',
      'mailto:support@example.com',
      'decentraland://?position=1,2&dclenv=org',
      'http://localhost:8000',
      'http://127.0.0.1:8000',
    ])('should open %s', async url => {
      await openExternal(url);
      expect(mocks.openExternal).toHaveBeenCalledWith(url);
    });
  });

  describe('when the link has any other scheme or does not parse', () => {
    it.each([
      'file:///etc/passwd',
      'http://example.com',
      'http://localhost.example.com',
      'javascript:alert(1)',
      'smb://host/share',
      'not a url',
    ])('should refuse %s without opening it', async url => {
      await expect(openExternal(url)).rejects.toThrow();
      expect(mocks.openExternal).not.toHaveBeenCalled();
    });
  });
});
