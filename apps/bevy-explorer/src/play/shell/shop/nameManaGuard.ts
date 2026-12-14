import { decodeFunctionResult, encodeFunctionData, decodeEventLog, parseAbiItem, toHex, type Hex } from 'viem'
import { CHAIN } from '@shop/model/chain'
import { landNetwork } from '@shop/land/contracts'
import { nameManaCalls } from '@shop/names/mana'
import { nameTokenIdOf, registrarAbi } from '@shop/names/name'
import type { Eip1193Provider } from '@web-core/auth/eip1193'
import { RefusedBeforeWallet } from '@dcl/one-ui/apps/shop/checkout/chain/wallet'
import { requireChain } from '@shop/checkout/chain/wallet-network'
import { type NameRecord, type nameManaJournal, type OwnershipObservation, TX_HASH } from './nameManaJournal'

const network = landNetwork(CHAIN.ETHEREUM)
const registered = parseAbiItem('event NameRegistered(address indexed caller,address indexed beneficiary,bytes32 indexed labelHash,string subdomain,uint256 createdDate)')
const refuse = () => new RefusedBeforeWallet('Your Ethereum NAME purchase changed before it reached the wallet.')

/** A single reviewed direct call. No wallet-supplied or HUD-supplied transaction fields are forwarded. */
export async function sendNameHandoff(op: NameRecord, provider: Eip1193Provider, current: () => boolean, journal: ReturnType<typeof nameManaJournal>) {
  const h = op.handoffs.at(-1)
  if (!h || h.hash || h.outcome !== 'pending') throw refuse()
  const call = nameManaCalls(CHAIN.ETHEREUM, op.name, op.buyer)[h.step]
  if (h.to !== call.to || h.data !== call.data || h.value !== '0x0') throw refuse()
  try {
    await requireChain(provider, CHAIN.ETHEREUM)
    const accounts = await provider.request({ method: 'eth_accounts' })
    if (!Array.isArray(accounts) || accounts[0]?.toLowerCase() !== op.buyer || !current()) throw refuse()
  } catch { throw refuse() }
  const hash = await journal.dispatch(op, current, () => provider.request({ method: 'eth_sendTransaction', params: [{ from: op.buyer, chainId: '0x1', ...call }] }))
  if (typeof hash !== 'string' || !TX_HASH.test(hash)) throw new Error('The wallet returned no Ethereum transaction hash.')
  return hash.toLowerCase()
}

export type NameReadRpc = (method: 'eth_call' | 'eth_getBlockByNumber' | 'eth_getTransactionReceipt', params: unknown[]) => Promise<unknown>
const object = (v: unknown): Record<string, unknown> | null => v && typeof v === 'object' && !Array.isArray(v) ? v as Record<string, unknown> : null
const eq = (a: unknown, b: string) => typeof a === 'string' && a.toLowerCase() === b.toLowerCase()
const quantity = (v: unknown): bigint | null => typeof v === 'string' && /^0x(0|[1-9a-f][0-9a-f]*)$/i.test(v) ? BigInt(v) : null
const address = (v: unknown): v is string => typeof v === 'string' && /^0x[0-9a-f]{40}$/i.test(v)
const calldata = (v: unknown): v is string => typeof v === 'string' && /^0x([0-9a-f]{2})*$/i.test(v)

/** Observe the token independently of the original request, at one finalized mainnet block. */
export async function readNameOwnership(op: NameRecord, rpc: NameReadRpc): Promise<OwnershipObservation> {
  const block = object(await rpc('eth_getBlockByNumber', ['finalized', false]))
  if (!block || typeof block.number !== 'string' || quantity(block.number) === null || typeof block.hash !== 'string' || !TX_HASH.test(block.hash)) throw Error('Invalid finalized block')
  const call = async (data: Hex) => {
    const raw = await rpc('eth_call', [{ to: network.nameRegistrar, data }, { blockHash: block.hash, requireCanonical: true }])
    if (typeof raw !== 'string' || !/^0x[0-9a-f]{64}$/i.test(raw)) throw Error('Invalid registrar response')
    return raw as Hex
  }
  const available = await call(encodeFunctionData({ abi: registrarAbi, functionName: 'available', args: [op.label] }))
  if (BigInt(available) > 1n) throw Error('Invalid availability')
  let owner = null
  if (BigInt(available) === 0n) {
    const data = await call(encodeFunctionData({ abi: registrarAbi, functionName: 'ownerOf', args: [BigInt(op.tokenId)] }))
    owner = decodeFunctionResult({ abi: registrarAbi, functionName: 'ownerOf', data }).toLowerCase()
  }
  return { height: block.number, blockHash: block.hash, owner }
}

/**
 * Only the hash saved from this request's own response can settle its step. `mismatch`: that hash is, at a finalized
 * canonical block, a transaction other than this step's call, so it was never this request's answer.
 */
export async function checkNameEvidence(op: NameRecord, rpc: NameReadRpc): Promise<'pending' | 'missing' | 'unfinalized' | 'reverted' | 'confirmed' | 'mismatch'> {
  const h = op.handoffs.at(-1)
  if (!h?.hash || h.outcome !== 'pending') return 'pending'
  const hash = h.hash
  const raw = await rpc('eth_getTransactionReceipt', [hash])
  if (raw === null) return 'missing'
  const receipt = object(raw)
  if (!receipt || !eq(receipt.transactionHash, hash)) return 'pending'
  const height = quantity(receipt.blockNumber)
  const index = quantity(receipt.transactionIndex)
  if (height === null || index === null || index > BigInt(Number.MAX_SAFE_INTEGER) || typeof receipt.blockHash !== 'string' || !TX_HASH.test(receipt.blockHash)) return 'pending'
  const head = object(await rpc('eth_getBlockByNumber', ['finalized', false]))
  const finalized = quantity(head?.number)
  if (finalized === null || typeof head?.hash !== 'string' || !TX_HASH.test(head.hash)) return 'pending'
  if (finalized === height && !eq(head.hash, receipt.blockHash)) return 'pending'
  const block = object(await rpc('eth_getBlockByNumber', [receipt.blockNumber, true]))
  if (!block || quantity(block.number) !== height || !eq(block.hash, receipt.blockHash) || !Array.isArray(block.transactions)) return 'pending'
  const tx = object(block.transactions[Number(index)])
  if (!tx || !eq(tx.hash, hash) || !eq(tx.blockHash, receipt.blockHash) || quantity(tx.blockNumber) !== height || quantity(tx.transactionIndex) !== index) return 'pending'
  // A mismatch is asserted only from a complete call that its receipt agrees with; anything less is read again.
  if (!address(tx.from) || !(tx.to === null || address(tx.to)) || !calldata(tx.input) || quantity(tx.value) === null ||
      (receipt.from !== undefined && !eq(receipt.from, tx.from)) ||
      (receipt.to !== undefined && !(receipt.to === null ? tx.to === null : tx.to !== null && eq(receipt.to, tx.to)))) return 'pending'
  if (!eq(tx.from, op.buyer) || !eq(tx.to, h.to) || !eq(tx.input, h.data) || quantity(tx.value) !== 0n) return finalized < height ? 'pending' : 'mismatch'
  if (receipt.status === '0x0') return finalized < height ? 'unfinalized' : 'reverted'
  if (receipt.status !== '0x1') return 'pending'
  const success = finalized < height ? 'unfinalized' : 'confirmed'
  if (h.step === 'approve') return success
  const labelHash = toHex(BigInt(nameTokenIdOf(op.name)), { size: 32 })
  if (!Array.isArray(receipt.logs)) return 'pending'
  const delivered = receipt.logs.some((value: unknown) => {
    const log = object(value)
    if (!log || log.removed === true || !eq(log.address, network.nameRegistrar) || !eq(log.transactionHash, hash) ||
        !eq(log.blockHash, receipt.blockHash as string) || quantity(log.blockNumber) !== height || quantity(log.transactionIndex) !== index ||
        !Array.isArray(log.topics) || log.topics.length !== 4 || typeof log.data !== 'string') return false
    try {
      const { args } = decodeEventLog({ abi: [registered], topics: log.topics as [Hex, ...Hex[]], data: log.data as Hex })
      return eq(args.caller, network.nameController) && eq(args.beneficiary, op.buyer) && eq(args.labelHash, labelHash) && args.subdomain === op.name
    } catch { return false }
  })
  return delivered ? success : 'pending'
}
