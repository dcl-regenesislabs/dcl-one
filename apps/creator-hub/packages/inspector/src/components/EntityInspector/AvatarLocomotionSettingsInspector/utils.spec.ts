import { existsSync, readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';

import { LOCOMOTION_GROUPS, setLocomotionSetting } from './utils';

describe('setLocomotionSetting', () => {
  it('should set a typed number', () => {
    expect(setLocomotionSetting({ jumpHeight: 1 }, 'runSpeed', '12.5')).toEqual({
      jumpHeight: 1,
      runSpeed: 12.5,
    });
  });

  it('should unset an emptied field so the default applies', () => {
    expect(setLocomotionSetting({ runSpeed: 12, jumpHeight: 1 }, 'runSpeed', ' ')).toEqual({
      jumpHeight: 1,
    });
  });

  it('should clamp a negative number to 0, as explorers do', () => {
    expect(setLocomotionSetting({}, 'walkSpeed', '-3')).toEqual({ walkSpeed: 0 });
  });

  it('should ignore text that is not a number', () => {
    expect(setLocomotionSetting({ walkSpeed: 2 }, 'walkSpeed', 'abc')).toBeNull();
  });
});

/** The Bevy explorer's source, when this package is built inside the dcl-one tree. */
function findExplorerFile(relative: string): string | undefined {
  for (let dir = process.cwd(); dir !== dirname(dir); dir = dirname(dir)) {
    const file = join(dir, 'rendering/bevy-explorer/source', relative);
    if (existsSync(file)) return file;
  }
  return undefined;
}

const STRUCTS_RS = findExplorerFile('crates/common/src/structs.rs');

describe.skipIf(!STRUCTS_RS)('the defaults shown in grey', () => {
  const source = STRUCTS_RS ? readFileSync(STRUCTS_RS, 'utf8') : '';
  const defaults = source.slice(source.indexOf('impl Default for PrimaryUser'));
  const explorerDefault = (field: string) =>
    Number(new RegExp(`${field}:\\s*([0-9.]+)`).exec(defaults)?.[1]);
  const fallback = (key: string) =>
    LOCOMOTION_GROUPS.flatMap($ => $.fields).find($ => $.key === key)?.fallback;

  it.each([
    ['walkSpeed', 'walk_speed'],
    ['jogSpeed', 'jog_speed'],
    ['runSpeed', 'run_speed'],
    ['jumpHeight', 'jump_height'],
    ['runJumpHeight', 'run_jump_height'],
  ])('should show the explorer default for %s', (key, field) => {
    expect(fallback(key)).toBe(explorerDefault(field));
  });
});
