import { existsSync, readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { describe, expect, it } from 'vitest';

import { CATEGORY_ICON_ART } from './categoryIconArt';

/** The explorer's category icons, when this package is built inside the dcl-one tree. */
function findExplorerIcons(): string | undefined {
  for (let dir = process.cwd(); dir !== dirname(dir); dir = dirname(dir)) {
    const folder = join(dir, 'library/ui/apps/hud/assets/category-icons');
    if (existsSync(folder)) return folder;
  }
  return undefined;
}

const EXPLORER = findExplorerIcons();

describe.skipIf(!EXPLORER)('category icon art', () => {
  it.each(Object.keys(CATEGORY_ICON_ART))('should be the explorer icon of %s', category => {
    const copy = readFileSync(join(__dirname, 'categoryIcons', `${category}.png`));
    expect(copy.equals(readFileSync(join(EXPLORER!, `${category}.png`)))).toBe(true);
  });
});
