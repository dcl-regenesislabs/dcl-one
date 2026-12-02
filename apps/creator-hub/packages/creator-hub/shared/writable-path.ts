// Files at the project root that package managers and build tools read as configuration.
const PROTECTED_ROOT_FILES = new Set([
  'package.json',
  'package-lock.json',
  'npm-shrinkwrap.json',
  'yarn.lock',
  'pnpm-lock.yaml',
  'pnpm-workspace.yaml',
  'bun.lockb',
  'bun.lock',
  'tsconfig.json',
]);

// Instructions that the AI assistants read from any folder of the project.
const AGENT_INSTRUCTION_FILES = new Set([
  'agents.md',
  'agents.override.md',
  'claude.md',
  'claude.local.md',
  'gemini.md',
]);

/**
 * The name a case-insensitive file system would match: compatibility forms folded (NFKC), case
 * folded both ways so letters whose lower case is plain ASCII only through their upper case fold
 * too, and the trailing dots and spaces Windows ignores removed.
 */
export function canonicalSegment(segment: string): string {
  return segment
    .normalize('NFKC')
    .toUpperCase()
    .toLowerCase()
    .replace(/[. ]+$/, '');
}

/**
 * Whether `relativePath` (relative to the project, `/` or `\` separated) is scene content that
 * the Inspector or a scene export may create, change or delete. Dot folders, dependencies,
 * package configuration and AI assistant instructions are left to Creator Hub itself.
 */
export function isSceneContentPath(relativePath: string): boolean {
  const segments = relativePath
    .replace(/\\/g, '/')
    .split('/')
    .filter(segment => segment !== '' && segment !== '.');
  if (segments.length === 0) return false;

  for (const segment of segments) {
    if (segment.includes(':')) return false;
    const name = canonicalSegment(segment);
    if (
      name === '' ||
      name.startsWith('.') ||
      name === 'node_modules' ||
      AGENT_INSTRUCTION_FILES.has(name)
    ) {
      return false;
    }
  }

  return !(segments.length === 1 && PROTECTED_ROOT_FILES.has(canonicalSegment(segments[0])));
}
