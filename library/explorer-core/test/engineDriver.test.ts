import { describe, it, expect, vi } from 'vitest'
import { EngineDriver } from '../engine/EngineDriver'
import { EngineRpc } from '../engine/engineRpc'
import { sessionId } from '../lib/analytics'
import { shellRequest } from '../lib/shell'

vi.mock('../lib/shell', async (importOriginal) => ({
  ...await importOriginal<typeof import('../lib/shell')>(),
  inShell: true,
  shellRequest: vi.fn()
}))

describe('EngineDriver', () => {
  it('launches with the page analytics session id beside the host options', () => {
    const rpc = new EngineRpc()
    const launch = vi.spyOn(rpc, 'launch').mockImplementation(() => {})
    const driver = new EngineDriver(rpc)
    driver.launch('realm', '1,2', { holdWorld: true })
    driver.launch('realm')
    expect(launch).toHaveBeenNthCalledWith(1, 'realm', '1,2', { holdWorld: true, sessionId: sessionId() })
    expect(launch).toHaveBeenNthCalledWith(2, 'realm', undefined, { sessionId: sessionId() })
    expect(sessionId()).toMatch(/^[0-9a-f-]{36}$/)
    driver.dispose()
  })

  it('returns the signer of the identity the engine accepted for a persistent guest', async () => {
    const rpc = new EngineRpc()
    vi.spyOn(rpc, 'command').mockRejectedValueOnce(new Error('engine refused sign-in')).mockResolvedValue('logged in with identity')
    const address = `0x${'a1'.repeat(20)}`
    const identity = { authChain: [{ type: 'SIGNER', payload: address, signature: '' }] }
    vi.mocked(shellRequest).mockResolvedValue({ identity, wallet: null })
    const driver = new EngineDriver(rpc)
    try {
      await expect(driver.loginPersistentGuest()).rejects.toThrow('engine refused sign-in')
      await expect(driver.loginPersistentGuest()).resolves.toBe(address)
      expect(shellRequest).toHaveBeenLastCalledWith('createGuest', undefined, 30_000)
    } finally {
      driver.dispose()
    }
  })
})
