import { readdirSync, readFileSync } from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { describe, expect, it } from 'vitest'
import { relativeToLibrary } from './library.js'

const here = path.dirname(fileURLToPath(import.meta.url))

describe('relativeToLibrary', () => {
  it('should report a Windows path with forward slashes', () => {
    expect(
      relativeToLibrary(
        'C:\\dcl\\library\\ui',
        'C:\\dcl\\library\\ui\\components\\Modal\\Modal.figma.ts',
        path.win32
      )
    ).toBe('components/Modal/Modal.figma.ts')
  })

  it('should keep a POSIX path as it is', () => {
    expect(
      relativeToLibrary('/dcl/library/ui', '/dcl/library/ui/src/Button.figma.ts', path.posix)
    ).toBe('src/Button.figma.ts')
  })

  it('should report a file outside the root with forward slashes', () => {
    expect(
      relativeToLibrary('C:\\dcl\\library\\ui', 'C:\\dcl\\other\\X.figma.ts', path.win32)
    ).toBe('../../other/X.figma.ts')
  })

  it('should be the only way the contract modules report a path relative to the library root', () => {
    const sources = readdirSync(here).filter(
      (file) => file.endsWith('.ts') && !file.endsWith('.test.ts')
    )
    expect(sources.length).toBeGreaterThan(3)
    const raw = sources.filter((file) =>
      /path\.relative\(\s*library\.rootDir/.test(readFileSync(path.join(here, file), 'utf8'))
    )
    expect(raw).toEqual([])
  })
})
