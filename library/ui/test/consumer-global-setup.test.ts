// @vitest-environment node
import { beforeEach, describe, expect, it, vi } from 'vitest'
const io = vi.hoisted(() => ({
  buildFixture: vi.fn(),
  mkdtemp: vi.fn(),
  rm: vi.fn(),
  findBrowser: vi.fn(),
  openSession: vi.fn(),
  close: vi.fn()
}))
vi.mock('./fixture-build', () => ({ buildFixture: io.buildFixture }))
vi.mock('node:fs/promises', () => ({ mkdtemp: io.mkdtemp, rm: io.rm }))
vi.mock('../figma/review/scripts/capture-browser.mjs', () => ({
  findBrowser: io.findBrowser,
  openSession: io.openSession
}))
import setup, { WARM_UP_ENTRY } from './consumer-global-setup'

const REMOVAL = ['/scratch/warm-up', { recursive: true, force: true }]

describe('consumer global setup', () => {
  beforeEach(() => {
    vi.resetAllMocks()
    io.mkdtemp.mockResolvedValue('/scratch/warm-up')
    io.rm.mockResolvedValue(undefined)
    io.buildFixture.mockResolvedValue(undefined)
    io.findBrowser.mockResolvedValue('/usr/bin/chromium')
    io.close.mockResolvedValue(undefined)
    io.openSession.mockResolvedValue({ close: io.close })
  })

  it('should build the warm-up fixture into its scratch folder, start and close Chromium, then remove the folder', async () => {
    let closed!: () => void
    io.close.mockReturnValue(new Promise<void>((resolve) => (closed = resolve)))
    const run = setup()
    await vi.waitFor(() => expect(io.close).toHaveBeenCalledOnce())
    expect(io.buildFixture).toHaveBeenCalledWith(WARM_UP_ENTRY, '/scratch/warm-up')
    expect(io.openSession).toHaveBeenCalledWith('/usr/bin/chromium')
    expect(io.rm).not.toHaveBeenCalled()
    closed()
    await run
    expect(io.rm).toHaveBeenCalledWith(...REMOVAL)
  })

  it('should only build, and resolve, when no browser is installed', async () => {
    io.findBrowser.mockRejectedValue(new Error('A Chromium browser is required.'))
    await expect(setup()).resolves.toBeUndefined()
    expect(io.buildFixture).toHaveBeenCalledOnce()
    expect(io.openSession).not.toHaveBeenCalled()
    expect(io.rm).toHaveBeenCalledWith(...REMOVAL)
  })

  it('should reject with the build error, start no browser and still remove its scratch folder', async () => {
    io.buildFixture.mockRejectedValue(new Error('fixture failed to build'))
    await expect(setup()).rejects.toThrow('fixture failed to build')
    expect(io.openSession).not.toHaveBeenCalled()
    expect(io.rm).toHaveBeenCalledWith(...REMOVAL)
  })

  it('should reject when Chromium does not start and remove its scratch folder', async () => {
    io.openSession.mockRejectedValue(new Error('Chromium did not start'))
    await expect(setup()).rejects.toThrow('Chromium did not start')
    expect(io.close).not.toHaveBeenCalled()
    expect(io.rm).toHaveBeenCalledWith(...REMOVAL)
  })

  it('should attempt the removal and report the warm-up failure, not the removal failure after it', async () => {
    const failure = new Error('fixture failed to build')
    io.buildFixture.mockRejectedValue(failure)
    io.rm.mockRejectedValue(new Error('removal failed'))
    await expect(setup()).rejects.toBe(failure)
    expect(io.rm).toHaveBeenCalledWith(...REMOVAL)
  })

  it('should reject with the removal error when the warm-up succeeded', async () => {
    io.rm.mockRejectedValue(new Error('removal failed'))
    await expect(setup()).rejects.toThrow('removal failed')
  })
})
