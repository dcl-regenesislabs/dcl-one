import { describe, it, expect } from 'vitest';

import type { SdkContextValue } from '../../../lib/sdk/context';
import { sceneRunsScript } from './PlayerComponentNote';

const sdkWithScripts = (paths: string[]) =>
  ({
    components: { Script: {} },
    engine: {
      getEntitiesWith: () => paths.map((path, i) => [i, { value: [{ path, priority: 0 }] }]),
    },
  }) as unknown as SdkContextValue;

describe('sceneRunsScript', () => {
  it("should find a placed smart item's script by its file name", () => {
    const sdk = sdkWithScripts([
      'assets/Scripts/door.ts',
      'assets/asset-packs/locomotion_settings/locomotion-settings.ts',
    ]);
    expect(sceneRunsScript(sdk, 'locomotion-settings.ts')).toBe(true);
    expect(sceneRunsScript(sdk, 'block-actions.ts')).toBe(false);
  });

  it('should not take a file whose name only ends the same way', () => {
    const sdk = sdkWithScripts(['assets/Scripts/my-block-actions.ts']);
    expect(sceneRunsScript(sdk, 'block-actions.ts')).toBe(false);
  });
});
