// Writes a Shop campaign to a node from a spec file: uploads the banner art,
// upserts the campaign, then sets its collections and its single items. Each
// step replaces what the node holds, so running it again converges. The
// campaign is stored off until its collections and items are set, so running
// it on a live campaign takes it off the Shop for the few seconds that lasts.
//
//   SHOP_API=https://<node>/shop-api MARKET_ADMIN_TOKEN=<token> node tooling/shop/seed-campaign.mjs <spec.json> [--assets <dir>] [--dry-run]
//
// The node needs MARKET_ADMIN_TOKEN set to the same token and
// DATA_WRITES_ENABLED on. The spec is the PUT /admin/campaigns/{id} body plus
// `id`, `collections` (contract addresses) and `items` (`<contract>-<itemId>`),
// with each banner image given as a file path, relative to --assets (the spec's
// folder by default), in place of its hash. `startsAt` and `endsAt` take an ISO
// date or epoch milliseconds.

import { existsSync, readFileSync } from 'node:fs'
import { dirname, resolve } from 'node:path'

const args = process.argv.slice(2)
const flag = (name) => {
  const i = args.indexOf(name)
  return i === -1 ? undefined : args.splice(i, 2)[1]
}
const dryRun = args.includes('--dry-run') && args.splice(args.indexOf('--dry-run'), 1).length > 0
const assetsArg = flag('--assets')
const [specPath] = args
if (!specPath) {
  console.error('usage: node tooling/shop/seed-campaign.mjs <spec.json> [--assets <dir>] [--dry-run]')
  process.exit(2)
}
const base = (process.env.SHOP_API ?? '').replace(/\/+$/, '')
const token = process.env.MARKET_ADMIN_TOKEN ?? ''
if (!dryRun && (!base || !token)) {
  console.error('SHOP_API and MARKET_ADMIN_TOKEN must be set (or pass --dry-run)')
  process.exit(2)
}

const spec = JSON.parse(readFileSync(specPath, 'utf8'))
const assets = resolve(assetsArg ?? dirname(specPath))
const { id, collections = [], items = [], ...campaign } = spec
if (!/^[a-z0-9][a-z0-9-]{0,63}$/.test(id ?? '')) throw new Error(`spec.id must be a lowercase slug, got ${JSON.stringify(id)}`)

const millis = (value) => (value == null || typeof value === 'number' ? value : Date.parse(value))
campaign.startsAt = millis(campaign.startsAt)
campaign.endsAt = millis(campaign.endsAt)
for (const key of ['startsAt', 'endsAt']) {
  if (Number.isNaN(campaign[key])) throw new Error(`spec.${key} is not a date`)
}

async function call(method, path, body, headers = {}) {
  if (dryRun) {
    console.log(`${method} ${path}`, body instanceof Uint8Array ? `<${body.length} bytes>` : JSON.stringify(body))
    return { data: { hash: `<hash of ${path}>` } }
  }
  const res = await fetch(`${base}${path}`, {
    method,
    headers: { authorization: `Bearer ${token}`, ...headers },
    body: body instanceof Uint8Array ? body : JSON.stringify(body)
  })
  const text = await res.text()
  if (!res.ok) throw new Error(`${method} ${path}: ${res.status} ${text}`)
  return text ? JSON.parse(text) : null
}

// Every art file is checked before anything is written, so a wrong --assets stops the run with the files it lacks.
const artFiles = Object.values(campaign.banner?.images ?? {}).flatMap((art) => ['desktop', 'mobile', 'inWorld'].map((slot) => art[slot]).filter(Boolean))
const missing = artFiles.filter((file) => !existsSync(resolve(assets, file)))
if (missing.length > 0) {
  const message = `art not found under ${assets} (pass --assets <dir>): ${missing.join(', ')}`
  if (!dryRun) throw new Error(message)
  console.log(`warning: ${message}`)
}

const uploaded = new Map()
async function upload(file) {
  const path = resolve(assets, file)
  if (!uploaded.has(path)) {
    // A dry run prints the request; it reads no file, so it runs without the art at hand.
    const bytes = dryRun ? new Uint8Array(0) : readFileSync(path)
    const out = await call('POST', '/admin/campaign-images', bytes, { 'content-type': 'application/octet-stream' })
    uploaded.set(path, out.data.hash)
    console.log(`image ${file}: ${out.data.hash}`)
  }
  return uploaded.get(path)
}

for (const art of Object.values(campaign.banner?.images ?? {})) {
  for (const slot of ['desktop', 'mobile', 'inWorld']) {
    if (art[slot]) art[slot] = await upload(art[slot])
  }
}
// Stored off first, so a node never shows the campaign before its collections and items are set (or refused).
const json = { 'content-type': 'application/json' }
await call('PUT', `/admin/campaigns/${id}`, { ...campaign, enabled: false }, json)
console.log(`campaign ${id}: stored, off`)
await call('PUT', `/admin/campaigns/${id}/collections`, { contracts: collections }, json)
console.log(`collections: ${collections.length}`)
await call('PUT', `/admin/campaigns/${id}/items`, { items }, json)
console.log(`items: ${items.length}`)
const stored = await call('PUT', `/admin/campaigns/${id}`, campaign, json)
console.log(`campaign ${id}: ${stored?.data?.active ? 'active now' : campaign.enabled ? 'on, outside its window now' : 'off'}`)
