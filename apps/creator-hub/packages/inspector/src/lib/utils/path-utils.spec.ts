import {
  getRelativeResourcePath,
  getResourcesBasePath,
  isSafeResourcePath,
  normalizeScenePath,
} from './path-utils';

describe('path-utils', () => {
  describe('getResourcesBasePath', () => {
    it('should return the common directory prefix for multiple resources in subfolders', () => {
      const resources = [
        'scene/assets/pack/subfolder/model.glb',
        'scene/assets/pack/subfolder/texture.png',
      ];
      expect(getResourcesBasePath(resources)).toBe('scene/assets/pack/subfolder');
    });

    it('should return the common directory prefix for resources in different subfolders', () => {
      const resources = ['scene/assets/pack/sub1/model.glb', 'scene/assets/pack/sub2/texture.png'];
      expect(getResourcesBasePath(resources)).toBe('scene/assets/pack');
    });

    it('should return the parent directory for a single file', () => {
      const resources = ['scene/assets/pack/model.glb'];
      expect(getResourcesBasePath(resources)).toBe('scene/assets/pack');
    });

    it('should return empty string for empty array', () => {
      expect(getResourcesBasePath([])).toBe('');
    });
  });

  describe('getRelativeResourcePath', () => {
    it('should return relative path when file is under base', () => {
      expect(
        getRelativeResourcePath('scene/assets/pack/subfolder/model.glb', 'scene/assets/pack'),
      ).toBe('subfolder/model.glb');
    });

    it('should return filename only when file is in base directory', () => {
      expect(getRelativeResourcePath('scene/assets/pack/model.glb', 'scene/assets/pack')).toBe(
        'model.glb',
      );
    });

    it('should return filename when path is not under base', () => {
      expect(getRelativeResourcePath('other/path/model.glb', 'scene/assets/pack')).toBe(
        'model.glb',
      );
    });

    it('should return filename when base is empty', () => {
      expect(getRelativeResourcePath('scene/assets/pack/model.glb', '')).toBe('model.glb');
    });
  });

  describe('normalizeScenePath', () => {
    describe('when a path climbs out of its folder with "/"', () => {
      it('should resolve the ".." segments', () => {
        expect(normalizeScenePath('assets/models/../textures/./bark.png')).toBe(
          'assets/textures/bark.png',
        );
      });
    });

    describe('when a path climbs out of its folder with "\\"', () => {
      it('should resolve the ".." segments as it does for "/"', () => {
        expect(normalizeScenePath('custom/foo/..\\other_item\\tex.png')).toBe(
          'custom/other_item/tex.png',
        );
      });
    });

    describe('when a decoded glTF URI uses "\\" to climb out of a custom item', () => {
      it('should return a path with no ".." or "\\" left', () => {
        const uri = decodeURIComponent('..%5Cother_item%5Ctex.png');

        const path = normalizeScenePath(`custom/foo/${uri}`);

        expect(path).toBe('custom/other_item/tex.png');
        expect(isSafeResourcePath(path)).toBe(true);
      });
    });

    describe('when a path climbs above the project root', () => {
      it('should drop the segments above the root', () => {
        expect(normalizeScenePath('assets/../../../etc/passwd')).toBe('etc/passwd');
      });
    });

    describe('when a path is absolute', () => {
      it('should make it relative to the project root', () => {
        expect(normalizeScenePath('/assets/models/tree.glb')).toBe('assets/models/tree.glb');
      });
    });
  });

  describe('isSafeResourcePath', () => {
    describe('when the path is relative and uses "/"', () => {
      it('should accept it', () => {
        expect(isSafeResourcePath('assets/models/tree.glb')).toBe(true);
      });
    });

    describe('when the path is a decoded encoded-backslash traversal', () => {
      it('should refuse it', () => {
        expect(isSafeResourcePath('custom/foo/..\\other_item\\tex.png')).toBe(false);
      });
    });

    describe('when the path uses "\\" as its separator', () => {
      it('should refuse it', () => {
        expect(isSafeResourcePath('assets\\models\\tex.png')).toBe(false);
      });
    });

    describe('when the path is absolute', () => {
      it.each(['/etc/passwd', 'C:/Users/me/tex.png', 'c:tex.png'])('should refuse %s', path => {
        expect(isSafeResourcePath(path)).toBe(false);
      });
    });

    describe('when the path has a ".." segment', () => {
      it.each(['../tex.png', 'assets/../custom/other_item/tex.png', 'assets/..'])(
        'should refuse %s',
        path => {
          expect(isSafeResourcePath(path)).toBe(false);
        },
      );
    });

    describe('when a file name only contains ".."', () => {
      it('should accept it', () => {
        expect(isSafeResourcePath('assets/models/tree..v2.glb')).toBe(true);
      });
    });

    describe('when the path is empty', () => {
      it('should refuse it', () => {
        expect(isSafeResourcePath('')).toBe(false);
      });
    });
  });
});
