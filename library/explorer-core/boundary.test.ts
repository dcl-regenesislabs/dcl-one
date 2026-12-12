// library/explorer-core is the Explorer page's core: the engine contract (protocol and generated
// bindings), the drivers, sign-in, shell messaging, analytics and the server reads both HUD hosts
// share. The HUD UI (library/ui/apps/hud) is built on it, never the other way round. What this file
// holds it to:
//
// - it holds TypeScript modules and the commerce receipt contract shared with the Rust engine;
// - its modules import only the core itself, the host module (`@hud-host`) and the `@noble` hashing and
//   curves; its tests and `test/` helpers also `vitest` and `node:`. Anything else, such as React, the HUD UI (`@hud/*`) or a
//   host's own alias, needs adding here on purpose.

import { readdirSync, readFileSync, statSync } from 'node:fs'
import { dirname, join, relative, resolve, sep } from 'node:path'
import { describe, expect, it } from 'vitest'

const ROOT = __dirname

function walk(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name)
    // Forward slashes on every platform, so the `test/` match below holds on Windows too.
    return statSync(path).isDirectory() ? walk(path) : [relative(ROOT, path).split(sep).join('/')]
  })
}

const all = walk(ROOT)
const isTest = (file: string): boolean => /\.test\.tsx?$/.test(file)
const sources = all.filter((file) => file !== 'README.md')
const modules = sources.filter((file) => !isTest(file))

// Static imports and re-exports, dynamic imports and require, read from the raw source: a
// commented-out import counts too, which can only fail the check.
function specifiers(source: string): string[] {
  return [
    ...source.matchAll(/^\s*(?:import|export)\s+(?:[^'";]*?\sfrom\s+)?['"]([^'"]+)['"]/gm),
    ...source.matchAll(/\bimport\(\s*['"]([^'"]+)['"]\s*\)/g),
    ...source.matchAll(/\brequire\(\s*['"]([^'"]+)['"]\s*\)/g)
  ].map((m) => m[1] as string)
}

const PACKAGES = [/^@hud-host$/, /^@noble\/(hashes|curves)\/[\w./-]+$/]
const TEST_PACKAGES = [/^vitest$/, /^node:\w+$/]

describe('library/explorer-core', () => {
  it('holds TypeScript modules, the shared commerce receipt contract and the start-up realm cases', () => {
    expect(modules.filter((file) => !file.endsWith('.ts'))).toEqual(['features/shop/commerceWire.json', 'lib/trustedRealmCases.json'])
  })

  it.each(sources)('%s imports only the core and the allowed packages', (file) => {
    const testCode = isTest(file) || file.startsWith('test/')
    const allowed = testCode ? [...PACKAGES, ...TEST_PACKAGES] : PACKAGES
    const wrong = specifiers(readFileSync(join(ROOT, file), 'utf8')).filter((spec) => {
      if (spec.startsWith('.')) return !resolve(dirname(join(ROOT, file)), spec).startsWith(ROOT + sep)
      return !allowed.some((pattern) => pattern.test(spec))
    })
    expect(wrong).toEqual([])
  })
})
