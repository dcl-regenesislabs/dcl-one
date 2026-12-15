// @vitest-environment jsdom
import '@/data/lib/creators/test/setup'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act, render } from '@testing-library/react'
import { useEffect, useSyncExternalStore } from 'react'
import { ItemType } from '@/data/lib/creators/items'
import type { PreviewDraft } from '@/data/lib/creators/draftPreview'

type PreviewProps = {
  id: string
  renderer: string
  dev?: boolean
  onLoad?: () => void
  onUpdate?: () => void
  onError?: (error: Error) => void
  onRendererFailed?: (fatal?: Error, detail?: { started: boolean }) => void
  onModuleLoaded?: () => void
}
const previewProps: PreviewProps[] = []
/** The renderer of each iframe mounted, in order. */
const mounts: string[] = []
const getMetrics = vi.fn()
const controller = {
  scene: { getMetrics, getScreenshot: vi.fn(async () => 'data:image/png;base64,iVBORw0KGgo=') },
  emote: { getLength: vi.fn(async () => 0), goTo: vi.fn() }
}

vi.mock('../WearablePreview', () => ({
  WearablePreview(props: PreviewProps) {
    previewProps.push(props)
    useEffect(() => void mounts.push(props.renderer), [])
    return <iframe id={props.id} title="preview" />
  },
  createWearablePreviewController: vi.fn(() => controller)
}))

// The page's renderer: Bevy until a preview reports it failed, then whatever the fallback decided.
const rendererStore = vi.hoisted(() => {
  const listeners = new Set<() => void>()
  const store = {
    current: 'bevy' as string | undefined,
    next: 'unity' as string | undefined,
    subscribe: (listener: () => void) => {
      listeners.add(listener)
      return () => listeners.delete(listener)
    },
    set(renderer: string | undefined) {
      store.current = renderer
      for (const listener of listeners) listener()
    }
  }
  return store
})
const reportBevyFailed = vi.fn(() => rendererStore.set(rendererStore.next))
vi.mock('../../hooks/usePreviewRenderer', () => ({
  usePreviewRenderer: () => useSyncExternalStore(rendererStore.subscribe, () => rendererStore.current),
  reportBevyFailed: () => reportBevyFailed()
}))

const { captureError } = vi.hoisted(() => ({ captureError: vi.fn() }))
vi.mock('@/data/lib/creators/monitoring', () => ({ captureError }))

const { config, Env } = await import('@/data/lib/creators/config')
const { DraftProcessor, BOOT_BUDGET_MS, DOWNLOAD_BUDGET_MS, READ_BUDGET_MS, RUN_BUDGET_MS } = await import('./DraftProcessor')
const { DOWNLOAD_TIMEOUT_MS } = await import('../WearablePreview/WearablePreview')

const REAL_METRICS = { triangles: 708, materials: 3, meshes: 5, textures: 4, bodies: 5, entities: 1 }
const EMPTY_SCENE_METRICS = { triangles: 0, materials: 0, meshes: 0, textures: 0, bodies: 0, entities: 1 }
// Babylon's boot scene holds one empty mesh.
const BOOT_SCENE_METRICS = { triangles: 0, materials: 0, meshes: 1, textures: 0, bodies: 1, entities: 1 }

function wearableDraft(id = 'draft-1'): PreviewDraft {
  const file = new File([new Blob(['glb'])], 'hat.glb')
  return {
    id,
    type: ItemType.WEARABLE,
    model: 'hat.glb',
    contents: { 'hat.glb': file },
    category: null,
    rarity: 'epic',
    isSmart: false,
    requiredPermissions: [],
    metrics: null,
    thumbnail: null,
    isAutoThumbnail: false,
    autoThumbnailCategory: null,
    validationIssues: []
  }
}

function emoteDraft(id = 'emote-1'): PreviewDraft {
  const file = new File([new Blob(['glb'])], 'dance.glb')
  return { ...wearableDraft(id), type: ItemType.EMOTE, model: 'dance.glb', contents: { 'dance.glb': file } }
}

/** Plays the iframe's side of the handshake: the UPDATE with the model goes out, then a LOAD comes back. */
/** The Bevy page has downloaded its engine module. */
async function moduleLoaded() {
  const props = previewProps[previewProps.length - 1]
  await act(async () => props.onModuleLoaded?.())
}

async function iframeLoads() {
  const props = previewProps[previewProps.length - 1]
  await act(async () => {
    props.onUpdate?.()
    props.onLoad?.()
  })
}

/** The Bevy page's answer for a draft whose own model failed: an `error` naming it, and no LOAD. */
async function bevyModelFails(draftId: string) {
  const props = previewProps[previewProps.length - 1]
  await act(async () =>
    props.onError?.(
      new Error(`the requested item's model could not be loaded: urn:decentraland:off-chain:base-avatars:preview-${draftId}`)
    )
  )
}

async function elapse(ms: number) {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(ms)
  })
}

beforeEach(() => {
  vi.useFakeTimers()
  previewProps.length = 0
  mounts.length = 0
  getMetrics.mockReset()
  captureError.mockReset()
  reportBevyFailed.mockClear()
  rendererStore.current = 'bevy'
  rendererStore.next = 'unity'
})
afterEach(() => {
  vi.useRealTimers()
})

describe('DraftProcessor', () => {
  it("asks the preview for the development environment's services in development, as the editor's preview does", () => {
    const isEnv = vi.spyOn(config, 'is')
    isEnv.mockImplementation(env => env === Env.DEVELOPMENT)
    const { unmount } = render(<DraftProcessor draft={wearableDraft()} flow="add_items" onResult={vi.fn()} onError={vi.fn()} />)
    expect(previewProps[previewProps.length - 1].dev).toBe(true)
    unmount()
    isEnv.mockImplementation(() => false)
    render(<DraftProcessor draft={wearableDraft('draft-2')} flow="add_items" onResult={vi.fn()} onError={vi.fn()} />)
    expect(previewProps[previewProps.length - 1].dev).toBe(false)
    isEnv.mockRestore()
  })

  it('fills the draft with the metrics the preview reports once it has loaded the model', async () => {
    getMetrics.mockResolvedValue(REAL_METRICS)
    const onResult = vi.fn()
    render(<DraftProcessor draft={wearableDraft()} flow="add_items" onResult={onResult} onError={vi.fn()} />)

    await iframeLoads()

    expect(onResult).toHaveBeenCalledTimes(1)
    expect(onResult.mock.calls[0][1]).toMatchObject({
      metrics: REAL_METRICS,
      thumbnail: expect.stringMatching(/^data:image\/png/)
    })
  })

  it('ignores a LOAD announced for the empty scene and reads the metrics off the render that follows', async () => {
    getMetrics.mockResolvedValueOnce(EMPTY_SCENE_METRICS).mockResolvedValue(REAL_METRICS)
    const onResult = vi.fn()
    const onError = vi.fn()
    render(<DraftProcessor draft={wearableDraft()} flow="add_items" onResult={onResult} onError={onError} />)

    await iframeLoads()
    expect(onResult).not.toHaveBeenCalled()

    await iframeLoads()
    expect(onError).not.toHaveBeenCalled()
    expect(onResult).toHaveBeenCalledTimes(1)
    expect(onResult.mock.calls[0][1].metrics).toEqual(REAL_METRICS)
  })

  it('ignores a reading of the boot scene that counts one empty mesh', async () => {
    getMetrics.mockResolvedValueOnce(BOOT_SCENE_METRICS).mockResolvedValue(REAL_METRICS)
    const onResult = vi.fn()
    render(<DraftProcessor draft={wearableDraft()} flow="add_items" onResult={onResult} onError={vi.fn()} />)

    await iframeLoads()
    expect(onResult).not.toHaveBeenCalled()

    await iframeLoads()
    expect(onResult).toHaveBeenCalledTimes(1)
    expect(onResult.mock.calls[0][1].metrics).toEqual(REAL_METRICS)
  })

  it('treats the Unity boot scene having no item as the empty scene, not as a failed attempt', async () => {
    getMetrics.mockRejectedValueOnce(new Error('No requested item is loaded')).mockResolvedValue(REAL_METRICS)
    const onResult = vi.fn()
    const onError = vi.fn()
    render(<DraftProcessor draft={wearableDraft()} flow="add_items" onResult={onResult} onError={onError} />)

    await iframeLoads()
    await elapse(10_000)
    expect(onResult).not.toHaveBeenCalled()
    expect(onError).not.toHaveBeenCalled()

    await iframeLoads()
    expect(onResult.mock.calls[0][1].metrics).toEqual(REAL_METRICS)
  })

  it('does not give up on a model that takes a while to show up in the preview', async () => {
    getMetrics.mockResolvedValueOnce(EMPTY_SCENE_METRICS).mockResolvedValue(REAL_METRICS)
    const onResult = vi.fn()
    const onError = vi.fn()
    render(<DraftProcessor draft={wearableDraft()} flow="add_items" onResult={onResult} onError={onError} />)

    await iframeLoads()
    await elapse(10_000)
    expect(onError).not.toHaveBeenCalled()

    await iframeLoads()
    expect(onResult.mock.calls[0][1].metrics).toEqual(REAL_METRICS)
  })

  it('fails the draft once when the preview keeps erroring, and ignores anything after that', async () => {
    getMetrics.mockRejectedValue(new Error('The scene was disposed, a newer render has replaced it'))
    const onResult = vi.fn()
    const onError = vi.fn()
    render(<DraftProcessor draft={wearableDraft()} flow="add_items" onResult={onResult} onError={onError} />)

    await iframeLoads()
    await elapse(5000)
    expect(onError).toHaveBeenCalledTimes(1)

    getMetrics.mockResolvedValue(REAL_METRICS)
    await iframeLoads()
    expect(onResult).not.toHaveBeenCalled()
    expect(onError).toHaveBeenCalledTimes(1)
  })

  it('reboots a preview that never loads the model and processes the draft on the fresh one', async () => {
    getMetrics.mockResolvedValue(REAL_METRICS)
    const onResult = vi.fn()
    const onError = vi.fn()
    render(<DraftProcessor draft={wearableDraft()} flow="add_items" onResult={onResult} onError={onError} />)
    const wedged = document.querySelector('iframe')

    await moduleLoaded()
    await elapse(BOOT_BUDGET_MS)
    expect(document.querySelector('iframe')).not.toBe(wedged)

    await iframeLoads()
    expect(onResult).toHaveBeenCalledTimes(1)
    expect(onError).not.toHaveBeenCalled()
  })

  it('waits out a slow engine download, and times the boot from the moment the module is in', async () => {
    getMetrics.mockResolvedValue(REAL_METRICS)
    const onResult = vi.fn()
    const onError = vi.fn()
    render(<DraftProcessor draft={wearableDraft()} flow="add_items" onResult={onResult} onError={onError} />)
    const first = document.querySelector('iframe')

    // A slow link: two minutes for the module is no wedged preview.
    await elapse(120_000)
    expect(document.querySelector('iframe')).toBe(first)
    await moduleLoaded()
    await elapse(BOOT_BUDGET_MS - 1_000)
    expect(document.querySelector('iframe')).toBe(first)
    await elapse(1_000)
    expect(document.querySelector('iframe')).not.toBe(first)
    expect(onError).not.toHaveBeenCalled()
  })

  it('gives a module that never arrives longer than the frame does, so the frame reports its failed start first', async () => {
    const onError = vi.fn()
    render(<DraftProcessor draft={wearableDraft()} flow="add_items" onResult={vi.fn()} onError={onError} />)
    const first = document.querySelector('iframe')

    expect(DOWNLOAD_BUDGET_MS).toBeGreaterThan(DOWNLOAD_TIMEOUT_MS)
    await elapse(DOWNLOAD_BUDGET_MS - 1_000)
    expect(document.querySelector('iframe')).toBe(first)
    await elapse(1_000)
    expect(document.querySelector('iframe')).not.toBe(first)
  })

  it('fails the draft as timed out when the fresh preview does not load it either, so the queue moves on', async () => {
    const onResult = vi.fn()
    const onError = vi.fn()
    render(<DraftProcessor draft={wearableDraft()} flow="add_items" onResult={onResult} onError={onError} />)

    await moduleLoaded()
    await elapse(BOOT_BUDGET_MS)
    const retried = document.querySelector('iframe')
    await moduleLoaded()
    await elapse(BOOT_BUDGET_MS)

    expect(onError).toHaveBeenCalledWith('draft-1', 'timeout')
    // The next file starts on a fresh iframe instead of the wedged one.
    expect(document.querySelector('iframe')).not.toBe(retried)
    expect(captureError).toHaveBeenCalledWith(
      expect.any(Error),
      expect.objectContaining({ flow: 'add_items', step: 'preview_timeout' })
    )
    expect(onResult).not.toHaveBeenCalled()
  })

  it('ignores an answer the wedged preview sends after it was replaced', async () => {
    let answerLate: (metrics: typeof REAL_METRICS) => void = () => {}
    getMetrics
      .mockImplementationOnce(() => new Promise(resolve => (answerLate = resolve)))
      .mockResolvedValue(REAL_METRICS)
    const onResult = vi.fn()
    render(<DraftProcessor draft={wearableDraft()} flow="add_items" onResult={onResult} onError={vi.fn()} />)

    await iframeLoads()
    await elapse(READ_BUDGET_MS)
    await act(async () => answerLate(REAL_METRICS))
    expect(onResult).not.toHaveBeenCalled()

    await iframeLoads()
    expect(onResult).toHaveBeenCalledTimes(1)
  })

  it('gives a model that has loaded time to be read, beyond the budget for a scene that never loads', async () => {
    getMetrics.mockImplementation(
      () => new Promise(resolve => setTimeout(() => resolve(REAL_METRICS), RUN_BUDGET_MS + 10_000))
    )
    const onResult = vi.fn()
    const onError = vi.fn()
    render(<DraftProcessor draft={wearableDraft()} flow="add_items" onResult={onResult} onError={onError} />)
    const iframe = document.querySelector('iframe')

    await iframeLoads()
    await elapse(RUN_BUDGET_MS + 10_000)

    expect(onResult).toHaveBeenCalledTimes(1)
    expect(onError).not.toHaveBeenCalled()
    expect(document.querySelector('iframe')).toBe(iframe)
  })

  it('reads the model again when its LOAD lands while the empty scene is still being read', async () => {
    let answerEmpty: (metrics: typeof EMPTY_SCENE_METRICS) => void = () => {}
    getMetrics
      .mockImplementationOnce(() => new Promise(resolve => (answerEmpty = resolve)))
      .mockResolvedValue(REAL_METRICS)
    const onResult = vi.fn()
    render(<DraftProcessor draft={wearableDraft()} flow="add_items" onResult={onResult} onError={vi.fn()} />)

    await iframeLoads()
    await act(async () => previewProps[previewProps.length - 1].onLoad?.())
    await act(async () => answerEmpty(EMPTY_SCENE_METRICS))

    expect(onResult).toHaveBeenCalledTimes(1)
    expect(onResult.mock.calls[0][1].metrics).toEqual(REAL_METRICS)
  })

  it('draws with the Bevy preview and reports a Bevy frame that failed to start', async () => {
    render(<DraftProcessor draft={wearableDraft()} flow="add_items" onResult={vi.fn()} onError={vi.fn()} />)
    expect(previewProps[previewProps.length - 1].renderer).toBe('bevy')

    await act(async () => previewProps[previewProps.length - 1].onRendererFailed?.())

    expect(reportBevyFailed).toHaveBeenCalledTimes(1)
  })

  it('asks for the metrics again while the preview says it is reloading, without counting a failed attempt', async () => {
    getMetrics
      .mockRejectedValueOnce(new Error('The preview is reloading'))
      .mockRejectedValueOnce(new Error('The preview is reloading'))
      .mockResolvedValue(REAL_METRICS)
    const onResult = vi.fn()
    const onError = vi.fn()
    render(<DraftProcessor draft={wearableDraft()} flow="add_items" onResult={onResult} onError={onError} />)

    await iframeLoads()
    await elapse(2_000)

    expect(onError).not.toHaveBeenCalled()
    expect(onResult).toHaveBeenCalledTimes(1)
    expect(onResult.mock.calls[0][1].metrics).toEqual(REAL_METRICS)
  })

  it('moves a batch to the next renderer when Bevy fails part-way: finished drafts keep their results and the current one runs again', async () => {
    let answerLate: (metrics: typeof REAL_METRICS) => void = () => {}
    getMetrics
      .mockResolvedValueOnce(REAL_METRICS)
      .mockImplementationOnce(() => new Promise(resolve => (answerLate = resolve)))
      .mockResolvedValue(REAL_METRICS)
    const onResult = vi.fn()
    const onError = vi.fn()
    const { rerender } = render(
      <DraftProcessor draft={wearableDraft('draft-1')} flow="add_items" batchSize={2} onResult={onResult} onError={onError} />
    )
    await iframeLoads()
    expect(onResult).toHaveBeenCalledTimes(1)

    rerender(
      <DraftProcessor draft={wearableDraft('draft-2')} flow="add_items" batchSize={2} onResult={onResult} onError={onError} />
    )
    // The second draft is being read on Bevy when another preview on the page reports Bevy failed.
    await iframeLoads()
    await act(async () => reportBevyFailed())
    expect(mounts).toEqual(['bevy', 'unity'])
    expect(previewProps[previewProps.length - 1].renderer).toBe('unity')

    // What the Bevy frame still owed belongs to the run it left.
    await act(async () => answerLate(REAL_METRICS))
    expect(onResult).toHaveBeenCalledTimes(1)

    await iframeLoads()
    expect(onResult).toHaveBeenCalledTimes(2)
    expect(onResult.mock.calls.map(([id]) => id)).toEqual(['draft-1', 'draft-2'])
    expect(onError).not.toHaveBeenCalled()
  })

  it("fails a draft at once with the invalid-model reason when the Bevy page reports the draft's model failed, and goes on under Bevy", async () => {
    getMetrics.mockRejectedValue(new Error('No requested item is loaded'))
    const onResult = vi.fn()
    const onError = vi.fn()
    const { rerender } = render(
      <DraftProcessor draft={wearableDraft('draft-1')} flow="add_items" batchSize={2} onResult={onResult} onError={onError} />
    )
    // As the page does: the UPDATE goes out, then an `error` naming the draft's model and no LOAD.
    await act(async () => previewProps[previewProps.length - 1].onUpdate?.())
    await bevyModelFails('draft-1')

    expect(onError).toHaveBeenCalledTimes(1)
    expect(onError).toHaveBeenCalledWith('draft-1', 'error')
    expect(reportBevyFailed).not.toHaveBeenCalled()

    getMetrics.mockResolvedValue(REAL_METRICS)
    rerender(
      <DraftProcessor draft={wearableDraft('draft-2')} flow="add_items" batchSize={2} onResult={onResult} onError={onError} />
    )
    await iframeLoads()
    expect(onResult).toHaveBeenCalledTimes(1)
    expect(onResult.mock.calls[0][0]).toBe('draft-2')
    expect(mounts).toEqual(['bevy'])
  })

  it("fails an emote draft at once when the Bevy page reports the draft's emote model failed", async () => {
    const onError = vi.fn()
    render(<DraftProcessor draft={emoteDraft('emote-1')} flow="add_items" onResult={vi.fn()} onError={onError} />)
    await act(async () => previewProps[previewProps.length - 1].onUpdate?.())
    await act(async () =>
      previewProps[previewProps.length - 1].onError?.(
        new Error("the requested emote's model could not be loaded: urn:decentraland:off-chain:base-emotes:preview-emote-1")
      )
    )
    expect(onError).toHaveBeenCalledWith('emote-1', 'error')
  })

  it("does not fail the next draft for a late error about the previous draft's model", async () => {
    getMetrics.mockResolvedValue(REAL_METRICS)
    const onResult = vi.fn()
    const onError = vi.fn()
    const { rerender } = render(
      <DraftProcessor draft={wearableDraft('draft-1')} flow="add_items" batchSize={2} onResult={onResult} onError={onError} />
    )
    await iframeLoads()
    rerender(
      <DraftProcessor draft={wearableDraft('draft-2')} flow="add_items" batchSize={2} onResult={onResult} onError={onError} />
    )
    await act(async () => previewProps[previewProps.length - 1].onUpdate?.())
    await bevyModelFails('draft-1')
    expect(onError).not.toHaveBeenCalled()

    await act(async () => previewProps[previewProps.length - 1].onLoad?.())
    expect(onResult.mock.calls.map(([id]) => id)).toEqual(['draft-1', 'draft-2'])
    expect(onError).not.toHaveBeenCalled()
  })

  it('runs a draft again on a fresh Bevy frame, not as an invalid model, when the page reports another error (a failed profile lookup)', async () => {
    getMetrics.mockResolvedValue(REAL_METRICS)
    const onResult = vi.fn()
    const onError = vi.fn()
    render(<DraftProcessor draft={emoteDraft('emote-1')} flow="add_items" onResult={onResult} onError={onError} />)
    await act(async () => previewProps[previewProps.length - 1].onUpdate?.())
    await act(async () => previewProps[previewProps.length - 1].onError?.(new Error('profile default17: 503 Service Unavailable')))
    expect(onError).not.toHaveBeenCalled()
    expect(mounts).toEqual(['bevy', 'bevy'])

    await iframeLoads()
    expect(onResult).toHaveBeenCalledWith('emote-1', expect.anything())
    expect(onError).not.toHaveBeenCalled()
  })

  it('gives up on the draft as a timeout when the fresh Bevy frame reports such an error again', async () => {
    const onError = vi.fn()
    render(<DraftProcessor draft={emoteDraft('emote-1')} flow="add_items" onResult={vi.fn()} onError={onError} />)
    for (let i = 0; i < 2; i++) {
      await act(async () => previewProps[previewProps.length - 1].onUpdate?.())
      await act(async () => previewProps[previewProps.length - 1].onError?.(new Error('profile default17: 503 Service Unavailable')))
    }
    expect(onError).toHaveBeenCalledTimes(1)
    expect(onError).toHaveBeenCalledWith('emote-1', 'timeout')
    expect(reportBevyFailed).not.toHaveBeenCalled()
  })

  it('does not fail the draft for the error that comes with a Bevy start failure: it runs again under the next renderer', async () => {
    getMetrics.mockResolvedValue(REAL_METRICS)
    const onResult = vi.fn()
    const onError = vi.fn()
    render(<DraftProcessor draft={wearableDraft('draft-1')} flow="add_items" onResult={onResult} onError={onError} />)

    // WearablePreview reports a failed start, then the error that caused it.
    await act(async () => {
      const props = previewProps[previewProps.length - 1]
      props.onRendererFailed?.()
      props.onError?.(new Error('renderer failed to start: no adapter'))
    })
    expect(onError).not.toHaveBeenCalled()
    expect(mounts).toEqual(['bevy', 'unity'])

    await iframeLoads()
    expect(onResult).toHaveBeenCalledWith('draft-1', expect.anything())
    expect(onError).not.toHaveBeenCalled()
  })

  /**
   * WearablePreview's answer to a `fatal` error before the frame's first LOAD: a failed start, then the error. `started`:
   * whether the frame's engine had said it was up.
   */
  async function bevyPanicsBeforeLoad(started: boolean, message = 'Uncaught RuntimeError: unreachable') {
    await act(async () => {
      const props = previewProps[previewProps.length - 1]
      props.onRendererFailed?.(new Error(message), { started })
      props.onError?.(new Error(message))
    })
  }

  it('fails the draft as an error, keeping Bevy, when the frame remounted for it dies on the same model', async () => {
    getMetrics.mockResolvedValue(REAL_METRICS)
    const onResult = vi.fn()
    const onError = vi.fn()
    const { rerender } = render(<DraftProcessor draft={wearableDraft('draft-1')} flow="add_items" onResult={onResult} onError={onError} />)
    // A frame kept from earlier drafts has drawn: its panic fails only this mount, and the draft runs again on a fresh one.
    await iframeLoads()
    await act(async () => {
      onResult.mockClear()
    })
    rerender(<DraftProcessor draft={wearableDraft('draft-2')} flow="add_items" onResult={onResult} onError={onError} />)
    await act(async () => previewProps[previewProps.length - 1].onUpdate?.())
    await act(async () => previewProps[previewProps.length - 1].onError?.(new Error('Uncaught RuntimeError: unreachable')))
    expect(mounts).toEqual(['bevy', 'bevy'])
    expect(onError).not.toHaveBeenCalled()

    // The fresh frame's engine is up and dies on the same model before its first LOAD: the model, not the renderer.
    await act(async () => previewProps[previewProps.length - 1].onUpdate?.())
    await bevyPanicsBeforeLoad(true)
    expect(reportBevyFailed).not.toHaveBeenCalled()
    expect(onError).toHaveBeenCalledTimes(1)
    expect(onError).toHaveBeenCalledWith('draft-2', 'error')
    // The dead frame is replaced, so the next draft is not held up by it, and stays on Bevy.
    expect(mounts).toEqual(['bevy', 'bevy', 'bevy'])
  })

  it('reports a failed start for a fatal error from the remounted frame before its engine started', async () => {
    getMetrics.mockResolvedValue(REAL_METRICS)
    const onError = vi.fn()
    render(<DraftProcessor draft={wearableDraft('draft-1')} flow="add_items" onResult={vi.fn()} onError={onError} />)
    await act(async () => previewProps[previewProps.length - 1].onUpdate?.())
    await act(async () => previewProps[previewProps.length - 1].onError?.(new Error('Uncaught RuntimeError: unreachable')))
    expect(mounts).toEqual(['bevy', 'bevy'])

    // The fresh frame was sent the draft on `ready`, as the page asks, and then died while its engine started (its
    // module or its render device): the renderer, not the model.
    await act(async () => previewProps[previewProps.length - 1].onUpdate?.())
    await bevyPanicsBeforeLoad(false)
    expect(reportBevyFailed).toHaveBeenCalledTimes(1)
    expect(onError).not.toHaveBeenCalled()
  })

  it("mounts a fresh frame for the draft, without failing the renderer, when its first frame dies after it started", async () => {
    getMetrics.mockResolvedValue(REAL_METRICS)
    const onResult = vi.fn()
    const onError = vi.fn()
    render(<DraftProcessor draft={wearableDraft('draft-1')} flow="add_items" onResult={onResult} onError={onError} />)
    await act(async () => previewProps[previewProps.length - 1].onUpdate?.())
    await bevyPanicsBeforeLoad(true)
    expect(reportBevyFailed).not.toHaveBeenCalled()
    expect(onError).not.toHaveBeenCalled()
    expect(mounts).toEqual(['bevy', 'bevy'])

    // the fresh frame draws it
    await iframeLoads()
    expect(onResult).toHaveBeenCalledWith('draft-1', expect.anything())
    expect(onError).not.toHaveBeenCalled()
  })

  it('fails only the draft whose fresh frame dies after it started too, and takes the next draft on Bevy', async () => {
    getMetrics.mockResolvedValue(REAL_METRICS)
    const onResult = vi.fn()
    const onError = vi.fn()
    const { rerender } = render(<DraftProcessor draft={wearableDraft('draft-1')} flow="add_items" onResult={onResult} onError={onError} />)
    await act(async () => previewProps[previewProps.length - 1].onUpdate?.())
    await bevyPanicsBeforeLoad(true)
    await act(async () => previewProps[previewProps.length - 1].onUpdate?.())
    await bevyPanicsBeforeLoad(true)
    expect(reportBevyFailed).not.toHaveBeenCalled()
    expect(onError).toHaveBeenCalledTimes(1)
    expect(onError).toHaveBeenCalledWith('draft-1', 'error')

    rerender(<DraftProcessor draft={wearableDraft('draft-2')} flow="add_items" onResult={onResult} onError={onError} />)
    expect(mounts).toEqual(['bevy', 'bevy', 'bevy'])
    await iframeLoads()
    expect(onResult).toHaveBeenCalledWith('draft-2', expect.anything())
  })

  it('mounts a fresh frame, keeping Bevy, when a frame dies after it started once its draft has already failed', async () => {
    const onError = vi.fn()
    render(<DraftProcessor draft={wearableDraft('draft-1')} flow="add_items" onResult={vi.fn()} onError={onError} />)
    await act(async () => previewProps[previewProps.length - 1].onUpdate?.())
    // the page names the draft's model as failed: the draft fails, the frame stays and has drawn nothing
    await bevyModelFails('draft-1')
    expect(onError).toHaveBeenCalledWith('draft-1', 'error')

    await bevyPanicsBeforeLoad(true)
    expect(reportBevyFailed).not.toHaveBeenCalled()
    expect(onError).toHaveBeenCalledTimes(1)
    expect(mounts).toEqual(['bevy', 'bevy'])
    // the fresh frame is sent the same settled draft and dies on it too: no loop of fresh frames
    await bevyPanicsBeforeLoad(true)
    expect(mounts).toEqual(['bevy', 'bevy'])
    expect(reportBevyFailed).not.toHaveBeenCalled()
  })

  it('mounts a fresh frame for the next draft, keeping Bevy, when the frame dies after it drew a finished draft', async () => {
    getMetrics.mockResolvedValue(REAL_METRICS)
    const onResult = vi.fn()
    const onError = vi.fn()
    const { rerender } = render(<DraftProcessor draft={wearableDraft('draft-1')} flow="add_items" onResult={onResult} onError={onError} />)
    await iframeLoads()
    expect(onResult).toHaveBeenCalledWith('draft-1', expect.anything())

    // the kept frame's engine dies before the next draft comes
    await bevyPanicsBeforeLoad(true)
    expect(reportBevyFailed).not.toHaveBeenCalled()
    expect(mounts).toEqual(['bevy', 'bevy'])

    rerender(<DraftProcessor draft={wearableDraft('draft-2')} flow="add_items" onResult={onResult} onError={onError} />)
    expect(mounts).toEqual(['bevy', 'bevy'])
    await iframeLoads()
    expect(onResult).toHaveBeenCalledWith('draft-2', expect.anything())
    expect(onError).not.toHaveBeenCalled()
  })

  it('runs the draft on a fresh frame when the kept frame that drew earlier drafts dies on it, and fails it alone on a second death', async () => {
    getMetrics.mockResolvedValue(REAL_METRICS)
    const onResult = vi.fn()
    const onError = vi.fn()
    const { rerender } = render(<DraftProcessor draft={wearableDraft('draft-1')} flow="add_items" onResult={onResult} onError={onError} />)
    await iframeLoads()
    rerender(<DraftProcessor draft={wearableDraft('draft-2')} flow="add_items" onResult={onResult} onError={onError} />)
    await act(async () => previewProps[previewProps.length - 1].onUpdate?.())
    // WearablePreview reports the drawn frame's death as fatal after `started`
    await bevyPanicsBeforeLoad(true)
    expect(mounts).toEqual(['bevy', 'bevy'])
    expect(onError).not.toHaveBeenCalled()
    await act(async () => previewProps[previewProps.length - 1].onUpdate?.())
    await bevyPanicsBeforeLoad(true)
    expect(onError).toHaveBeenCalledWith('draft-2', 'error')
    expect(reportBevyFailed).not.toHaveBeenCalled()
  })

  it('reports a failed start for a fatal error on the first frame of a draft before its engine started', async () => {
    const onError = vi.fn()
    render(<DraftProcessor draft={wearableDraft('draft-1')} flow="add_items" onResult={vi.fn()} onError={onError} />)
    await act(async () => previewProps[previewProps.length - 1].onUpdate?.())
    await bevyPanicsBeforeLoad(false)
    expect(reportBevyFailed).toHaveBeenCalledTimes(1)
    expect(onError).not.toHaveBeenCalled()
    expect(mounts).toEqual(['bevy', 'unity'])
  })

  it('fails the draft at once, without a frame, when no renderer can draw', async () => {
    rendererStore.next = 'none'
    const onResult = vi.fn()
    const onError = vi.fn()
    render(<DraftProcessor draft={wearableDraft()} flow="add_items" onResult={onResult} onError={onError} />)

    await act(async () => reportBevyFailed())

    expect(document.querySelector('iframe')).toBeNull()
    expect(onError).toHaveBeenCalledTimes(1)
    expect(onError).toHaveBeenCalledWith('draft-1', 'unavailable')
    expect(onResult).not.toHaveBeenCalled()
  })
})
