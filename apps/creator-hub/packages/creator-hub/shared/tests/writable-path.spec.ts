import { describe, expect, it } from 'vitest';

import { isSceneContentPath } from '../writable-path';

describe('isSceneContentPath', () => {
  it.each([
    'assets/scene/main.composite',
    'scene.json',
    'SCENE_README.md',
    'src/ui/index.tsx',
    'bin/index.js',
    'assets/models/package.json',
    'custom/item-id/data.json',
    'assets\\scene\\main.composite',
    'assets/model~1.glb',
    'assets/música/canción.mp3',
    'assets/claude.md.png',
  ])('allows %s', path => {
    expect(isSceneContentPath(path)).toBe(true);
  });

  it.each([
    '',
    '.',
    'package.json',
    'PACKAGE.JSON',
    'package.json.',
    'package.json ',
    './package.json',
    'package-lock.json',
    'npm-shrinkwrap.json',
    'NPM-SHRINKWRAP.JSON',
    'bun.lock',
    'pnpm-lock.yaml',
    'yarn.lock',
    'tsconfig.json',
    '.npmrc',
    '.gitignore',
    '.git/config',
    '.vscode/settings.json',
    '.editor/project.json',
    'assets/.hidden/file.txt',
    'node_modules/example/index.js',
    'NODE_MODULES/example/index.js',
    'assets/node_modules/example.js',
    'node_modules\\example\\index.js',
    '../outside.txt',
    'assets/../../outside.txt',
    'package.json:stream',
    'package.j\u017Fon',
    'tscon\uFB01g.json',
    'node_module\u017F/example/index.js',
    '\uFF4E\uFF4F\uFF44\uFF45_modules/example.js',
    'CLAUDE.md',
    'src/claude.md',
    'src/CLAUDE.local.md',
    'AGENTS.md',
    'assets/agents.override.md',
    'GEMINI.md',
    'Gemini.md.',
    'CLAUDE.md/notes.txt',
  ])('refuses %s', path => {
    expect(isSceneContentPath(path)).toBe(false);
  });
});
