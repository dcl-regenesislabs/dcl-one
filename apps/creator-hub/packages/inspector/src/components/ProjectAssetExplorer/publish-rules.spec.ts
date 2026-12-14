import { createUnpublishedTest, getPublishIgnorePatterns } from '../../lib/logic/project-files';
import { createPublishRulesLookup } from './publish-rules';

const FOLDERS = new Set(['assets', 'assets/models', 'prototypes']);

function lookup(dclIgnore: string, selection: string[]) {
  return createPublishRulesLookup({
    dclIgnore,
    selection,
    isUnpublished: createUnpublishedTest(getPublishIgnorePatterns(dclIgnore)),
    toRule: path =>
      path.startsWith('builtin:') ? undefined : FOLDERS.has(path) ? `${path}/` : path,
  });
}

describe('createPublishRulesLookup', () => {
  describe('when a row outside the selection asks', () => {
    it('should answer for that row alone', () => {
      const get = lookup('', ['assets/a.glb', 'assets/b.glb']);
      expect(get('assets/c.glb')).toEqual({ published: false, rules: '/assets/c.glb\n' });
    });

    it('should name a folder with a trailing slash', () => {
      const get = lookup('', []);
      expect(get('assets/models')).toEqual({ published: false, rules: '/assets/models/\n' });
    });
  });

  describe('when a row of a multiple selection asks', () => {
    it('should answer for the whole selection', () => {
      const get = lookup('', ['assets/a.glb', 'assets/b.glb']);
      expect(get('assets/a.glb')).toEqual({
        published: false,
        rules: '/assets/a.glb\n/assets/b.glb\n',
      });
    });

    it('should bring the selection back from a row that is left out', () => {
      const get = lookup('/assets/a.glb\n', ['assets/a.glb', 'assets/b.glb']);
      expect(get('assets/a.glb')).toEqual({ published: true, rules: '\n' });
      expect(get('assets/b.glb')).toEqual({
        published: false,
        rules: '/assets/a.glb\n/assets/b.glb\n',
      });
    });
  });

  describe('when no edit can change the row', () => {
    it('should answer undefined', () => {
      const get = lookup('', ['design/gdd.md']);
      expect(get('builtin:wave')).toBeUndefined();
      expect(get('design/gdd.md')).toBeUndefined();
    });
  });

  describe('when every row of a large selection asks', () => {
    const selection = Array.from({ length: 2000 }, (_, i) => `assets/models/model-${i}.glb`);

    it('should work the rules out once and give every row the same answer', () => {
      const get = lookup('', selection);
      const started = performance.now();
      const answers = selection.map(get);
      const elapsed = performance.now() - started;
      // Rows that each worked the selection out again made this take minutes.
      expect(elapsed).toBeLessThan(3000);
      expect(new Set(answers).size).toBe(1);
      expect(answers[0]?.rules.split('\n').filter(Boolean)).toHaveLength(selection.length);
    });
  });
});
