import { describe, expect, it } from 'vitest';
import { Font } from '@dcl/ecs';

import { getDataSourceDefault, getDataSourceOptions } from './dataSources';

describe('getDataSourceDefault', () => {
  it('should fall back to Sans Serif for fonts, one of the font options', () => {
    const value = getDataSourceDefault('fonts');
    expect(value).toBe(Font.F_SANS_SERIF);
    expect(getDataSourceOptions('fonts').map(option => option.value)).toContain(value);
  });

  it.each([undefined, 'colors', 'shapes', 'unknown'])('should have no default for %j', kind => {
    expect(getDataSourceDefault(kind)).toBeUndefined();
  });
});
