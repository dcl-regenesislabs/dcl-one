import { describe, expect, it } from 'vitest'

import { failingAs } from '../captures/runner'

describe('when a step around a flow fails (listing the flows, emptying storage, loading a page)', () => {
  it('should name where it failed and what it was doing, keeping what it threw as the cause', async () => {
    const cause = new Error('Storage.clearDataForOrigin: the origin was not found')
    const error = (await failingAs(
      'mobile shop/buy/x',
      "emptying the origin's storage before its page loads",
      () => Promise.reject(cause)
    ).catch((thrown: unknown) => thrown)) as Error
    expect(error.message).toBe(
      "mobile shop/buy/x: emptying the origin's storage before its page loads: Storage.clearDataForOrigin: the origin was not found"
    )
    expect(error.cause).toBe(cause)
  })

  it('should name something thrown that is not an error by its text', async () => {
    const error = (await failingAs('desktop', 'sizing the window', () =>
      Promise.reject('closed')
    ).catch((thrown: unknown) => thrown)) as Error
    expect(error.message).toBe('desktop: sizing the window: closed')
    expect(error.cause).toBe('closed')
  })

  it('should give back what the step returns when it succeeds', async () => {
    await expect(
      failingAs("the flows' list", 'reading them (captureFlows)', async () => [1, 2])
    ).resolves.toEqual([1, 2])
  })
})
