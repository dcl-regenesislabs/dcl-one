// Sites compiles this host with its own packages (apps/sites/node_modules, and apps/node_modules in the Nix build),
// so the versions this package tests against must be the ones Sites ships: every runtime dependency is one Sites
// has, and every package both declare is pinned to the same version.
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, it } from 'vitest'

type Manifest = { dependencies?: Record<string, string>; devDependencies?: Record<string, string> }

const read = (path: string): Manifest => JSON.parse(readFileSync(join(__dirname, path), 'utf8')) as Manifest
const all = (m: Manifest): Record<string, string> => ({ ...m.devDependencies, ...m.dependencies })

/** What keeps this package from testing what Sites builds: a runtime package Sites lacks, or a different pin. */
export function versionIssues(own: Manifest, sites: Manifest): string[] {
  const theirs = all(sites)
  const missing = Object.keys(own.dependencies ?? {}).filter((name) => !(name in theirs)).map((name) => `${name}: not a dependency of apps/sites`)
  const differ = Object.entries(all(own))
    .filter(([name, version]) => name in theirs && theirs[name] !== version)
    .map(([name, version]) => `${name}: ${version} here, ${theirs[name]} in apps/sites`)
  return [...missing, ...differ]
}

describe('package versions', () => {
  it('match apps/sites for every package both declare', () => {
    expect(versionIssues(read('../package.json'), read('../../../../sites/package.json'))).toEqual([])
  })

  it('reports a different pin, a range and a runtime package Sites lacks', () => {
    const sites: Manifest = { dependencies: { react: '19.3.1', viem: '2.57.7' }, devDependencies: { vitest: '5.0.5' } }
    const own: Manifest = { dependencies: { react: '19.3.0', viem: '^2.57.7', 'left-pad': '1.3.0' }, devDependencies: { vitest: '5.0.5', jsdom: '30.1.3' } }
    expect(versionIssues(own, sites)).toEqual([
      'left-pad: not a dependency of apps/sites',
      'react: 19.3.0 here, 19.3.1 in apps/sites',
      'viem: ^2.57.7 here, 2.57.7 in apps/sites'
    ])
  })

  it('accepts a development package Sites does not use', () => {
    expect(versionIssues({ devDependencies: { '@vitejs/plugin-react': '6.1.2' } }, { dependencies: {} })).toEqual([])
  })
})
