// Builder-collection preview: a session launched with `--self-preview-builder-collections` lists a
// collection's unpublished items, which the HUD's bridge reads from the builder service with a
// short-lived read grant. Not an explorer-automation fixture: Unity's creator preview has no test.
//
// | Scenario                                                                        | Class            |
// | a draft wearable and a draft emote show first in their grids                    | New, native only |
// | a collection that answers 403 adds a line to the notice; the other one loads    | New, native only |
// | an equipped draft renders, and a file read refused as expired mints a new grant | New, native only |
//
// The builder is `driver/builder-stub.ts` on loopback (`--builder-api`). On the web a service
// override stops the boot at the launch gate before the console is up: these are todos there.
import assert from 'node:assert/strict'
import path from 'node:path'
import { after, before } from 'node:test'
import { readTarget, spec, until } from '../driver/index.ts'
import { serveBuilderStub, stubEmote, stubWearable, type BuilderStub } from '../driver/builder-stub.ts'
import { SCENES_DIR } from '../driver/paths.ts'
import {
  EQUIP_TIMEOUT_MS,
  PREVIEW_NOTICE,
  commitBackpack,
  emoteCards,
  equipCard,
  openBackpack,
  sameUrn,
  startLook,
  waitForCards,
  waitForPlayer,
  wearableCards
} from './backpack.ts'

const scenario = spec(import.meta.url)

const STUB_PORT = Number(process.env.DCL_E2E_BUILDER_PORT ?? 18746)
const native = readTarget().transport === 'native'
const WEB_TODO = { todo: 'web: a loopback service override stops at the launch gate' }

const OPEN = '0f5e3c8a-1b2c-4d5e-8f90-a1b2c3d4e5f6'
const REFUSED = '1a2b3c4d-5e6f-4a8b-9c0d-1e2f3a4b5c6d'
const HAT = '11111111-2222-4333-8444-555555555555'
const DANCE = '66666666-7777-4888-9999-aaaaaaaaaaaa'
const HAT_URN = `urn:decentraland:off-chain:builder-preview:${HAT}`
const HAT_NAME = 'E2E Draft Hat'
const DANCE_NAME = 'E2E Draft Dance'

const models = path.join(SCENES_DIR, 'gltf', 'assets', 'sdk7-models')
const animations = path.join(SCENES_DIR, 'avatar-shape', 'assets', 'Models')

function session(collections: string[]) {
  return {
    session: {
      nativeArgs: ['--builder-api', `http://127.0.0.1:${STUB_PORT}`],
      launch: { selfPreviewBuilderCollections: collections.join(','), forceOpenBackpack: true as const }
    },
    noEscape: true,
    timeoutMs: 240_000
  }
}

let stub: BuilderStub | undefined
before(async () => {
  if (!native) return
  stub = await serveBuilderStub(STUB_PORT)
  stub.collection(OPEN, [
    stubWearable(HAT, HAT_NAME, path.join(models, 'avocado.glb')),
    stubEmote(DANCE, DANCE_NAME, path.join(animations, 'Top_Seller_emote.glb'))
  ])
  stub.collection(REFUSED, 403)
})
after(async () => {
  await stub?.close()
})

scenario(
  'a draft wearable and a draft emote show first in their grids',
  async ({ explorer }) => {
    const wearables = await waitForCards(explorer, wearableCards)
    assert.equal(wearables[0]?.name, HAT_NAME, `the draft should lead the grid: ${wearables.map((c) => c.name).join(', ')}`)
    await openBackpack(explorer, 'emotes')
    const emotes = await waitForCards(explorer, emoteCards)
    assert.ok(
      emotes.some((card) => card.name === DANCE_NAME),
      `the draft emote should be listed: ${emotes.map((c) => c.name).join(', ')}`
    )
    assert.ok(stub)
    const reads = stub.requests.filter((r) => r.path.startsWith('/v1/collections/'))
    assert.ok(reads.length > 0 && reads.every((r) => r.signed), 'the listing and grant requests should be signed')
  },
  native ? session([OPEN]) : WEB_TODO
)

scenario(
  'a collection that answers 403 adds a line to the notice and the other one loads',
  async ({ explorer }) => {
    const wearables = await waitForCards(explorer, wearableCards)
    assert.equal(wearables[0]?.name, HAT_NAME)
    const notice = await until(
      () => explorer.hud.text(PREVIEW_NOTICE),
      (text) => /could not be loaded/.test(text),
      { timeoutMs: 30_000, what: 'the notice to name the refused collection' }
    )
    assert.match(notice, /A collection could not be loaded: your account has no access to it\./)
  },
  native ? session([REFUSED, OPEN]) : WEB_TODO
)

scenario(
  'an equipped draft renders, and a file read refused as expired mints a new grant',
  async ({ explorer }) => {
    assert.ok(stub)
    const mintsBefore = stub.mints.get(OPEN) ?? 0
    stub.denyNextFileReads(1)
    const [card] = await waitForCards(explorer, wearableCards)
    assert.equal(card?.name, HAT_NAME)
    const start = await startLook(explorer)
    await equipCard(explorer, card)
    await commitBackpack(explorer, start, `equipping the draft "${HAT_NAME}"`)
    await waitForPlayer(
      explorer,
      (avatar) => avatar.rendered?.processed === true && avatar.rendered.wearables.some((wearable) => sameUrn(wearable.urn, HAT_URN)),
      EQUIP_TIMEOUT_MS * 8,
      `the engine to render ${HAT_URN}`
    )
    assert.ok((stub.mints.get(OPEN) ?? 0) > mintsBefore, 'the refused read should have led to a new grant')
    const state = await explorer.json<{ privateReads: [number, number]; collections: Array<[string, string, number]> }>('/self_preview_state')
    assert.ok(state.privateReads[1] >= 1, 'the refused read should be counted')
    assert.deepEqual(state.collections, [[OPEN, 'registered', 2]])
    assert.ok(!JSON.stringify(state).includes('e2e.'), 'the state should hold no grant')
  },
  native ? session([OPEN]) : WEB_TODO
)
