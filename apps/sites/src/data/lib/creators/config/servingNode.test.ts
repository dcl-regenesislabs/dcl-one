import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { describe, expect, it } from 'vitest'

// /create reaches services only through the node that serves the page (docs/adr/2026-12-08-web-consumes-its-serving-node.md).
const HERE = path.dirname(fileURLToPath(import.meta.url))
const CREATORS_DATA = path.resolve(HERE, '..')
const CREATORS_FEATURE = path.resolve(HERE, '../../../../features/creators')

const OFF_NODE_KEYS = [
  'BUILDER_SERVER_URL',
  'PEER_URL',
  'ERC721_COLLECTION_BASE_URI',
  'TRANSACTIONS_API_URL',
  'MARKETPLACE_SERVER_URL',
  'SOCIAL_RPC_URL',
  'SHOP_URL',
  'ACCOUNT_URL',
  'SITES_URL',
  'DOWNLOAD_URL'
]

const HOST_FORK = ['isDecentralandHost', 'isProductionHost', 'envOfHost'].join('|')

function sources(dir: string, out: string[] = []): string[] {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const file = path.join(dir, entry.name)
    if (entry.isDirectory()) sources(file, out)
    else if (/\.tsx?$/.test(entry.name) && file !== fileURLToPath(import.meta.url)) out.push(file)
  }
  return out
}

describe('when /create picks the services it reaches', () => {
  it.each(['dev.json', 'stg.json', 'prd.json'])('should name no service off the serving node in %s', file => {
    const values = JSON.parse(fs.readFileSync(path.join(HERE, 'env', file), 'utf8')) as Record<string, string>
    expect(Object.keys(values).filter(key => OFF_NODE_KEYS.includes(key))).toEqual([])
  })

  it('should never branch on the host being a Decentraland domain', () => {
    const forked = [...sources(CREATORS_DATA), ...sources(CREATORS_FEATURE)].filter(file =>
      new RegExp(`\\b(?:${HOST_FORK})\\b`).test(fs.readFileSync(file, 'utf8'))
    )
    expect(forked.map(file => path.relative(CREATORS_DATA, file))).toEqual([])
  })
})
