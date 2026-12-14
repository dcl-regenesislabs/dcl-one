import { describe, it, expect } from 'vitest';

import { BUILT_IN_EMOTES } from './emotes';

describe('BUILT_IN_EMOTES', () => {
  it('should name each animation once', () => {
    const names = BUILT_IN_EMOTES.map($ => $.value);
    expect(new Set(names).size).toBe(names.length);
  });

  // The Bevy explorer drops a bare emote name that is not all letters and digits, so a name like
  // `fistpump_short` would never play.
  it.each(BUILT_IN_EMOTES.map($ => $.value))(
    'should name %s in a form the explorers play',
    name => {
      expect(name).toMatch(/^[A-Za-z0-9]+$/);
    },
  );
});
