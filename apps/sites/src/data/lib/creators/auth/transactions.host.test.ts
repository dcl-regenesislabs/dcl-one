// @vitest-environment jsdom
import '../test/setup'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { numberToHex, parseAbi } from 'viem'
import { ContractName, getCouponManager } from '../chain/contracts'
import type { Session } from './auth'

vi.mock('decentraland-connect', () => ({ getRpcUrls: () => ({ 80002: 'https://rpc.example.com' }) }))

const page = vi.hoisted(() => ({ onDecentralandHost: false }))
vi.mock('../config/env', async importOriginal => {
  const actual = await importOriginal<typeof import('../config/env')>()
  return { ...actual, isDecentralandHost: () => page.onDecentralandHost }
})

import { sendContractTransaction } from './transactions'

const manager = {
  ...getCouponManager(ContractName.OffChainMarketplaceV3, 80002),
  abi: parseAbi(['function increaseSignerSignatureIndex()'])
}
const call = { contract: manager, method: 'increaseSignerSignatureIndex', args: [] }
const ACCOUNT = '0x00000000000000000000000000000000000000aa'
const HASH = `0x${'ab'.repeat(32)}`
const RELAYER = `${window.location.origin}/transactions-api/v1/transactions`
const DECENTRALAND_RELAYER = 'https://transactions-api.decentraland.zone/v1/transactions'

type Request = { method: string; params?: unknown[] }

function walletOn(chainId: number) {
  let current = chainId
  const request = vi.fn(async ({ method, params = [] }: Request): Promise<unknown> => {
    const [first] = params as [Record<string, string>]
    switch (method) {
      case 'eth_requestAccounts':
      case 'eth_accounts':
        return [ACCOUNT]
      case 'eth_getCode':
        return '0x'
      case 'eth_chainId':
        return numberToHex(current)
      case 'wallet_switchEthereumChain':
        current = Number(first.chainId)
        return null
      case 'eth_estimateGas':
        return '0x5208'
      case 'eth_sendTransaction':
        return HASH
      case 'eth_getTransactionByHash':
        return { hash: HASH, from: ACCOUNT, nonce: '0x7' }
      case 'eth_signTypedData_v4':
        return `0x${'11'.repeat(64)}1b`
    }
    throw new Error(`Unexpected ${method}`)
  })
  const sent = () => request.mock.calls.filter(([{ method }]) => method === 'eth_sendTransaction')
  return { session: { address: ACCOUNT, provider: { request } } as unknown as Session, request, sent }
}

function relayer(body: object = { ok: true, txHash: HASH }, status = 200) {
  const fetch = vi.fn(async (url: string, init: { body: string }) => {
    if (url === RELAYER || url === DECENTRALAND_RELAYER) return new Response(JSON.stringify(body), { status })
    const rpc = JSON.parse(init.body) as { id: number; method: string }
    const result = rpc.method === 'eth_getCode' ? '0x' : numberToHex(3, { size: 32 })
    return new Response(JSON.stringify({ jsonrpc: '2.0', id: rpc.id, result }))
  })
  vi.stubGlobal('fetch', fetch)
  return () => fetch.mock.calls.filter(([url]) => url === RELAYER || url === DECENTRALAND_RELAYER)
}

afterEach(() => {
  vi.unstubAllGlobals()
})

describe('when the page is on a Decentraland host, whose relay is the upstream transactions server', () => {
  beforeEach(() => {
    page.onDecentralandHost = true
  })

  describe('and the wallet already sits on the contract chain', () => {
    it('should send it from the wallet, relaying nothing, since that relay never offers the wallet back', async () => {
      const relayed = relayer()
      const { session, sent } = walletOn(80002)
      await expect(sendContractTransaction(session, call)).resolves.toBe(HASH)
      expect(sent()).toHaveLength(1)
      expect(relayed()).toHaveLength(0)
    })
  })

  describe('and the wallet sits on another chain', () => {
    it('should relay it without ever asking the wallet to move', async () => {
      const relayed = relayer()
      const { session, request, sent } = walletOn(1)
      await expect(sendContractTransaction(session, call)).resolves.toBe(HASH)
      expect(relayed()).toHaveLength(1)
      expect(sent()).toHaveLength(0)
      expect(request).not.toHaveBeenCalledWith(expect.objectContaining({ method: 'wallet_switchEthereumChain' }))
    })
  })

  describe('and the account only signs typed data', () => {
    it('should relay it, since its signer sends no transactions', async () => {
      const relayed = relayer()
      const { session, sent } = walletOn(80002)
      const managed = { ...session, kind: 'managed' } as Session
      await expect(sendContractTransaction(managed, call)).resolves.toBe(HASH)
      expect(relayed()).toHaveLength(1)
      expect(sent()).toHaveLength(0)
    })
  })
})

describe('when the page is served by a node, whose relay answers a refusal it sent nothing for', () => {
  beforeEach(() => {
    page.onDecentralandHost = false
  })

  describe('and the wallet already sits on the contract chain', () => {
    it('should still relay it first, so the node pays the gas', async () => {
      const relayed = relayer()
      const { session, sent } = walletOn(80002)
      await expect(sendContractTransaction(session, call)).resolves.toBe(HASH)
      expect(relayed()).toHaveLength(1)
      expect(sent()).toHaveLength(0)
    })
  })

  describe('and the relay refuses, saying nothing of it was sent', () => {
    it('should send it from the wallet instead', async () => {
      relayer({ ok: false, message: 'Max limit reached', code: 'user_limit_reached', not_sent: true }, 429)
      const { session, sent } = walletOn(80002)
      await expect(sendContractTransaction(session, call)).resolves.toBe(HASH)
      expect(sent()).toHaveLength(1)
    })
  })
})
