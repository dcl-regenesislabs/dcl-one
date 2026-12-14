import { existsSync, readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { describe, expect, it } from 'vitest';

import { DESIGN_ICON_SOURCES } from './designIcons';

/** The design system's icons in library/ui, when this package is built inside the dcl-one tree. */
function findLibraryIcons(): string | undefined {
  for (let dir = process.cwd(); dir !== dirname(dir); dir = dirname(dir)) {
    const folder = join(dir, 'library/ui/foundations/icons');
    if (existsSync(folder)) return folder;
  }
  return undefined;
}

const LIBRARY = findLibraryIcons();
const OURS = readFileSync(join(__dirname, 'designIcons.tsx'), 'utf8');

/** The source of one exported component, up to the next export. */
function block(source: string, name: string): string {
  const start = source.indexOf(`export const ${name} `);
  const end = source.indexOf('\nexport const ', start + 1);
  return source.slice(start, end < 0 ? undefined : end);
}

const drawings = (source: string) => [...source.matchAll(/ d="([^"]+)"/g)].map($ => $[1]);

describe.skipIf(!LIBRARY)('design icons', () => {
  it.each(Object.entries(DESIGN_ICON_SOURCES))(
    'should draw %s as the design system does',
    (name, [file, component]) => {
      const library = block(readFileSync(join(LIBRARY!, file), 'utf8'), component);
      const ours = drawings(block(OURS, name));
      expect(ours.length).toBeGreaterThan(0);
      for (const d of ours) expect(library).toContain(d);
    },
  );
});
