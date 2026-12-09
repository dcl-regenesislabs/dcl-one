import assert from 'node:assert/strict'
import { test } from 'node:test'
import { serveBuilderStub, type StubItem } from '../driver/builder-stub.ts'

const COLLECTION = '0f5e3c8a-1b2c-4d5e-8f90-a1b2c3d4e5f6'
const HAT: StubItem = {
  id: '11111111-2222-4333-8444-555555555555',
  name: 'Hat',
  type: 'wearable',
  category: 'hat',
  files: { 'model.glb': Buffer.from('glb') },
  mainFile: 'model.glb'
}

test('the builder stub lists, grants and serves files as a builder serving preview grants does', async () => {
  const stub = await serveBuilderStub(0)
  try {
    stub.collection(COLLECTION, [HAT])
    const listing = (await (await fetch(`${stub.url}/v1/collections/${COLLECTION}/items`)).json()) as {
      data: Array<{ id: string; contents: Record<string, string>; data: { representations: unknown[] } }>
    }
    assert.equal(listing.data[0]?.id, HAT.id)
    assert.equal(listing.data[0]?.data.representations.length, 2)
    const hash = listing.data[0]?.contents['model.glb']
    assert.match(hash ?? '', /^[A-Za-z0-9]+$/)

    const grant = (await (await fetch(`${stub.url}/v1/collections/${COLLECTION}/preview-grant`)).json()) as { data: { grant: string; expiresAt: string } }
    assert.equal(stub.mints.get(COLLECTION), 1)
    assert.ok(Date.parse(grant.data.expiresAt) > Date.now())

    const file = `${stub.url}/v1/storage/preview/${grant.data.grant}/contents/${hash}`
    stub.denyNextFileReads(1)
    const denied = await fetch(file)
    await denied.body?.cancel()
    assert.equal(denied.status, 401)
    const served = await fetch(file)
    assert.equal(served.status, 200)
    assert.equal(Buffer.from(await served.arrayBuffer()).toString(), 'glb')
    assert.ok(stub.servedHashes.has(hash ?? ''))

    stub.collection(COLLECTION, 403)
    const status = async (url: string): Promise<number> => {
      const res = await fetch(url)
      await res.body?.cancel()
      return res.status
    }
    assert.equal(await status(`${stub.url}/v1/collections/${COLLECTION}/items`), 403)
    assert.equal(await status(`${stub.url}/v1/collections/${HAT.id}/items`), 404)
    assert.ok(stub.requests.every((r) => !r.signed))
  } finally {
    await stub.close()
  }
})
