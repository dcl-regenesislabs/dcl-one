// @vitest-environment jsdom
import '@/data/lib/creators/test/setup'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { act, fireEvent, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { BodyShape, PreviewEmoteEventType, PreviewMessageType, type WearableWithBlobs } from '@dcl/schemas'

const builder = vi.hoisted(() => ({ url: 'http://localhost:3000/builder-api/v1' }))
vi.mock('@/data/lib/creators/builder', async importOriginal => ({
  ...(await importOriginal<object>()),
  getContentsStorageUrl: (hash = '') => `${builder.url}/storage/contents/${hash}`
}))

const { EmoteControls, TranslationControls, WearablePreview, createWearablePreviewController } = await import('.')
const { DOWNLOAD_TIMEOUT_MS, START_TIMEOUT_MS } = await import('./WearablePreview')

// The Bevy preview is served by the page's own site.
const ORIGIN = window.location.origin
const UNITY_ORIGIN = 'https://wearable-preview.decentraland.zone'

const frame = () => document.getElementById('preview') as HTMLIFrameElement

/** What the page posted to the preview iframe, in order. */
function watchFrame() {
  const posted = vi.spyOn(frame().contentWindow!, 'postMessage').mockImplementation(() => undefined)
  return () => posted.mock.calls.map(([message]) => message as { type: string; payload: Record<string, unknown> })
}

/** A message arriving from the preview iframe. */
function fromFrame(
  type: string,
  payload: unknown = {},
  source: MessageEventSource | null = frame().contentWindow,
  origin = ORIGIN
) {
  act(() => {
    window.dispatchEvent(new MessageEvent('message', { data: { type, payload }, origin, source }))
  })
}

function setHidden(hidden: boolean) {
  Object.defineProperty(document, 'hidden', { value: hidden, configurable: true })
  act(() => {
    document.dispatchEvent(new Event('visibilitychange'))
  })
}

afterEach(() => {
  vi.useRealTimers()
  Object.defineProperty(document, 'hidden', { value: false, configurable: true })
  builder.url = 'http://localhost:3000/builder-api/v1'
})

describe('WearablePreview', () => {
  it('delegates local network access to the preview when the builder is on this machine', () => {
    render(<WearablePreview id="preview" renderer="bevy" />)
    expect(frame().getAttribute('allow')).toBe('autoplay; local-network-access; local-network; loopback-network')
  })

  it('delegates no local network access when the builder is deployed', () => {
    builder.url = 'https://peer.example.com/builder-api/v1'
    render(<WearablePreview id="preview" renderer="bevy" />)
    expect(frame().getAttribute('allow')).toBe('autoplay')
  })

  it("mounts the Bevy preview of the page's own site with the options baked into its URL", () => {
    render(
      <WearablePreview id="preview" renderer="bevy" bodyShape={BodyShape.FEMALE} skin="aabbcc" urns={['urn:a', 'urn:b']} />
    )

    const url = new URL(frame().src)
    expect(`${url.origin}${url.pathname}`).toBe(`${ORIGIN}/avatar-preview/`)
    expect(url.searchParams.get('skin')).toBe('aabbcc')
    expect(url.searchParams.get('bodyShape')).toBe(BodyShape.FEMALE)
    expect(url.searchParams.getAll('urn')).toEqual(['urn:a', 'urn:b'])
    expect(url.searchParams.has('unity')).toBe(false)
    expect(url.searchParams.has('env')).toBe(false)
  })

  it('tells the Bevy preview to read the development services on a development page', () => {
    render(<WearablePreview id="preview" renderer="bevy" dev />)

    expect(new URL(frame().src).searchParams.get('env')).toBe('dev')
  })

  it('mounts wearable-preview with Unity asked for when the renderer is Unity', () => {
    render(<WearablePreview id="preview" renderer="unity" skin="aabbcc" dev />)

    const url = new URL(frame().src)
    expect(url.origin).toBe(UNITY_ORIGIN)
    expect(url.searchParams.get('unity')).toBe('true')
    expect(url.searchParams.get('skin')).toBe('aabbcc')
    expect(url.searchParams.get('env')).toBe('dev')
  })

  it("listens to wearable-preview's origin under Unity", () => {
    const onLoad = vi.fn()
    render(<WearablePreview id="preview" renderer="unity" onLoad={onLoad} />)

    fromFrame(PreviewMessageType.LOAD, { renderer: 'unity' }, frame().contentWindow, ORIGIN)
    expect(onLoad).not.toHaveBeenCalled()
    fromFrame(PreviewMessageType.LOAD, { renderer: 'unity' }, frame().contentWindow, UNITY_ORIGIN)
    expect(onLoad).toHaveBeenCalledWith('unity')
  })

  it('sends a model the URL cannot carry once the preview says it is ready', () => {
    const blob = { id: 'item' } as WearableWithBlobs
    const onUpdate = vi.fn()
    render(<WearablePreview id="preview" renderer="bevy" blob={blob} onUpdate={onUpdate} />)
    const posted = watchFrame()

    fromFrame(PreviewMessageType.READY)

    expect(posted()).toEqual([{ type: PreviewMessageType.UPDATE, payload: { options: { blob } } }])
    expect(onUpdate).toHaveBeenCalledTimes(1)
  })

  it("addresses the draft's files to the preview's own origin only, under either renderer", () => {
    const blob = { id: 'item' } as WearableWithBlobs
    const { unmount } = render(<WearablePreview id="preview" renderer="bevy" blob={blob} />)
    let posted = vi.spyOn(frame().contentWindow!, 'postMessage').mockImplementation(() => undefined)
    fromFrame(PreviewMessageType.READY)
    expect(posted.mock.calls.map(([, target]) => target)).toEqual([ORIGIN])
    unmount()

    render(<WearablePreview id="preview" renderer="unity" blob={blob} />)
    posted = vi.spyOn(frame().contentWindow!, 'postMessage').mockImplementation(() => undefined)
    fromFrame(PreviewMessageType.READY, {}, frame().contentWindow, UNITY_ORIGIN)
    expect(posted.mock.calls.map(([, target]) => target)).toEqual([UNITY_ORIGIN])
  })

  it('keeps blobs out of the mount URL and sends them once the preview says it is ready', () => {
    const blobs = [{ id: 'other-draft' } as WearableWithBlobs]
    // no host passes `blobs` as a prop today (the editor sends them through the bridge); the frame must still never
    // put them in its URL
    render(<WearablePreview id="preview" renderer="bevy" skin="aabbcc" {...({ blobs } as object)} />)
    const url = new URL(frame().src)
    expect(url.searchParams.has('blobs')).toBe(false)
    expect(url.searchParams.get('skin')).toBe('aabbcc')
    const posted = watchFrame()

    fromFrame(PreviewMessageType.READY)

    expect(posted()).toEqual([{ type: PreviewMessageType.UPDATE, payload: { options: { skin: 'aabbcc', blobs } } }])
  })

  it('does not repeat to a ready preview what its URL already said', () => {
    render(<WearablePreview id="preview" renderer="bevy" skin="aabbcc" />)
    const posted = watchFrame()

    fromFrame(PreviewMessageType.READY)

    expect(posted()).toEqual([])
  })

  it('pushes changed options to the mounted preview instead of reloading it', () => {
    vi.useFakeTimers()
    const { rerender } = render(<WearablePreview id="preview" renderer="bevy" skin="aabbcc" />)
    const src = frame().src
    const posted = watchFrame()
    fromFrame(PreviewMessageType.READY)

    rerender(<WearablePreview id="preview" renderer="bevy" skin="ddeeff" />)
    act(() => vi.runAllTimers())

    expect(frame().src).toBe(src)
    expect(posted()).toEqual([{ type: PreviewMessageType.UPDATE, payload: { options: { skin: 'ddeeff' } } }])
  })

  it('reports when the preview loaded and when it failed', () => {
    const onLoad = vi.fn()
    const onError = vi.fn()
    render(<WearablePreview id="preview" renderer="bevy" onLoad={onLoad} onError={onError} />)

    fromFrame(PreviewMessageType.LOAD, { renderer: 'bevy' })
    fromFrame(PreviewMessageType.ERROR, { message: 'no model' })

    expect(onLoad).toHaveBeenCalledWith('bevy')
    expect(onError).toHaveBeenCalledWith(new Error('no model'))
  })

  it('reports a Bevy renderer that failed to start once, when it errs before it says it started', () => {
    const onError = vi.fn()
    const onRendererFailed = vi.fn()
    render(<WearablePreview id="preview" renderer="bevy" onError={onError} onRendererFailed={onRendererFailed} />)

    fromFrame(PreviewMessageType.READY)
    fromFrame(PreviewMessageType.ERROR, { message: 'renderer failed to start: no adapter' })
    fromFrame(PreviewMessageType.ERROR, { message: 'renderer failed to start: no adapter' })

    expect(onRendererFailed).toHaveBeenCalledTimes(1)
    expect(onError).toHaveBeenCalledWith(new Error('renderer failed to start: no adapter'))
  })

  it('fails only the mount, keeping the Bevy renderer, for an error after the engine started and before any load', () => {
    const onError = vi.fn()
    const onRendererFailed = vi.fn()
    render(<WearablePreview id="preview" renderer="bevy" onError={onError} onRendererFailed={onRendererFailed} />)

    fromFrame(PreviewMessageType.READY)
    fromFrame('started')
    fromFrame(PreviewMessageType.ERROR, { message: 'the model could not be read' })

    expect(onError).toHaveBeenCalledWith(new Error('the model could not be read'))
    expect(onRendererFailed).not.toHaveBeenCalled()
  })

  it('does not count an error after the preview has drawn as a failed start', () => {
    const onError = vi.fn()
    const onRendererFailed = vi.fn()
    render(<WearablePreview id="preview" renderer="bevy" onError={onError} onRendererFailed={onRendererFailed} />)

    fromFrame('started')
    fromFrame(PreviewMessageType.LOAD, { renderer: 'bevy' })
    fromFrame(PreviewMessageType.ERROR, { message: 'the wearable could not load' })

    expect(onError).toHaveBeenCalledWith(new Error('the wearable could not load'))
    expect(onRendererFailed).not.toHaveBeenCalled()
  })

  it('reports a Bevy renderer that failed to start once for a fatal error before the first load, also after it started', () => {
    vi.useFakeTimers()
    const onError = vi.fn()
    const onRendererFailed = vi.fn()
    render(<WearablePreview id="preview" renderer="bevy" onError={onError} onRendererFailed={onRendererFailed} />)

    fromFrame(PreviewMessageType.READY)
    fromFrame('module_loaded')
    fromFrame('started')
    fromFrame(PreviewMessageType.ERROR, { message: 'panicked at bevy_render: device lost', fatal: true })
    fromFrame(PreviewMessageType.ERROR, { message: 'panicked at bevy_render: device lost', fatal: true })
    act(() => vi.advanceTimersByTime(DOWNLOAD_TIMEOUT_MS + START_TIMEOUT_MS))

    expect(onRendererFailed).toHaveBeenCalledTimes(1)
    expect(onRendererFailed).toHaveBeenCalledWith(new Error('panicked at bevy_render: device lost'), { started: true })
    expect(onError).toHaveBeenCalledWith(new Error('panicked at bevy_render: device lost'))
  })

  it('stops the start clock when a fatal error fails the start before `started`', () => {
    vi.useFakeTimers()
    const onRendererFailed = vi.fn()
    render(<WearablePreview id="preview" renderer="bevy" onRendererFailed={onRendererFailed} />)

    fromFrame(PreviewMessageType.READY)
    fromFrame('module_loaded')
    // the start clock and the debounced option push
    const before = vi.getTimerCount()
    fromFrame(PreviewMessageType.ERROR, { message: 'panicked', fatal: true })

    expect(onRendererFailed).toHaveBeenCalledTimes(1)
    // the engine had not said it was up
    expect(onRendererFailed).toHaveBeenCalledWith(new Error('panicked'), { started: false })
    expect(vi.getTimerCount()).toBe(before - 1)
  })

  it('reports the failed start before the error itself, so a host can tell the error is the renderer’s', () => {
    const calls: string[] = []
    render(
      <WearablePreview
        id="preview"
        renderer="bevy"
        onError={() => calls.push('error')}
        onRendererFailed={() => calls.push('renderer failed')}
      />
    )

    fromFrame('started')
    fromFrame(PreviewMessageType.ERROR, { message: 'panicked', fatal: true })

    expect(calls).toEqual(['renderer failed', 'error'])
  })

  it("reports a fatal error after the first load as the frame's engine gone, after `started`, then the error", () => {
    const calls: unknown[][] = []
    render(
      <WearablePreview
        id="preview"
        renderer="bevy"
        onError={error => calls.push(['error', error])}
        onRendererFailed={(...args) => calls.push(['renderer failed', ...args])}
      />
    )

    fromFrame('started')
    fromFrame(PreviewMessageType.LOAD, { renderer: 'bevy' })
    fromFrame(PreviewMessageType.ERROR, { message: 'panicked', fatal: true })

    expect(calls).toEqual([
      ['renderer failed', new Error('panicked'), { started: true }],
      ['error', new Error('panicked')]
    ])
  })

  it('counts a frame that drew as started for a fatal error, also from a page that never says `started`', () => {
    const onRendererFailed = vi.fn()
    render(<WearablePreview id="preview" renderer="bevy" onRendererFailed={onRendererFailed} />)
    fromFrame(PreviewMessageType.LOAD, { renderer: 'bevy' })
    fromFrame(PreviewMessageType.ERROR, { message: 'panicked', fatal: true })
    expect(onRendererFailed).toHaveBeenCalledWith(new Error('panicked'), { started: true })
  })

  it('still reports nothing more than the error for a non-fatal Bevy error after the first load', () => {
    const onError = vi.fn()
    const onRendererFailed = vi.fn()
    render(<WearablePreview id="preview" renderer="bevy" onError={onError} onRendererFailed={onRendererFailed} />)
    fromFrame('started')
    fromFrame(PreviewMessageType.LOAD, { renderer: 'bevy' })
    fromFrame(PreviewMessageType.ERROR, { message: 'the model could not be read' })
    expect(onError).toHaveBeenCalledWith(new Error('the model could not be read'))
    expect(onRendererFailed).not.toHaveBeenCalled()
  })

  it('reads `fatal` only when it is true, and only from the Bevy page', () => {
    const onRendererFailed = vi.fn()
    const { unmount } = render(<WearablePreview id="preview" renderer="bevy" onRendererFailed={onRendererFailed} />)
    fromFrame('started')
    fromFrame(PreviewMessageType.ERROR, { message: 'the model could not be read', fatal: false })
    fromFrame(PreviewMessageType.ERROR, { message: 'the model could not be read', fatal: 'true' })
    expect(onRendererFailed).not.toHaveBeenCalled()
    unmount()

    // Unity's first error fails its start by the Unity rule, which passes no fatal error on, `fatal` or not.
    render(<WearablePreview id="preview" renderer="unity" onRendererFailed={onRendererFailed} />)
    fromFrame(PreviewMessageType.ERROR, { message: 'boom', fatal: true }, frame().contentWindow, UNITY_ORIGIN)
    expect(onRendererFailed).toHaveBeenCalledTimes(1)
    expect(onRendererFailed).toHaveBeenCalledWith()
  })

  it('does not fail a Unity renderer for a fatal error after its first load', () => {
    const onRendererFailed = vi.fn()
    render(<WearablePreview id="preview" renderer="unity" onRendererFailed={onRendererFailed} />)
    fromFrame(PreviewMessageType.LOAD, {}, frame().contentWindow, UNITY_ORIGIN)
    fromFrame(PreviewMessageType.ERROR, { message: 'boom', fatal: true }, frame().contentWindow, UNITY_ORIGIN)
    expect(onRendererFailed).not.toHaveBeenCalled()
  })

  it('reports a Bevy renderer that has not started 45 seconds of visible time after its module came in, once', () => {
    vi.useFakeTimers()
    const onRendererFailed = vi.fn()
    render(<WearablePreview id="preview" renderer="bevy" onRendererFailed={onRendererFailed} />)

    // `ready` comes before the engine download, `module_loaded` after it: the 45 seconds start there.
    fromFrame(PreviewMessageType.READY)
    fromFrame('module_loaded')
    act(() => vi.advanceTimersByTime(30_000))
    // A hidden tab runs no animation frames: the preview cannot draw there, so that time does not count.
    setHidden(true)
    act(() => vi.advanceTimersByTime(60_000))
    expect(onRendererFailed).not.toHaveBeenCalled()
    setHidden(false)
    act(() => vi.advanceTimersByTime(14_000))
    expect(onRendererFailed).not.toHaveBeenCalled()
    act(() => vi.advanceTimersByTime(1_000))
    expect(onRendererFailed).toHaveBeenCalledTimes(1)

    fromFrame(PreviewMessageType.ERROR, { message: 'late' })
    act(() => vi.advanceTimersByTime(60_000))
    expect(onRendererFailed).toHaveBeenCalledTimes(1)
  })

  it('gives a slow engine download its own allowance, and the 45 seconds only from the moment the module is in', () => {
    vi.useFakeTimers()
    const onModuleLoaded = vi.fn()
    const onRendererFailed = vi.fn()
    render(
      <WearablePreview id="preview" renderer="bevy" onModuleLoaded={onModuleLoaded} onRendererFailed={onRendererFailed} />
    )

    fromFrame(PreviewMessageType.READY)
    // A slow link: the module takes two minutes to arrive, which alone is no failed start.
    act(() => vi.advanceTimersByTime(120_000))
    expect(onRendererFailed).not.toHaveBeenCalled()
    fromFrame('module_loaded')
    expect(onModuleLoaded).toHaveBeenCalledTimes(1)
    act(() => vi.advanceTimersByTime(START_TIMEOUT_MS - 1_000))
    expect(onRendererFailed).not.toHaveBeenCalled()
    act(() => vi.advanceTimersByTime(1_000))
    expect(onRendererFailed).toHaveBeenCalledTimes(1)
  })

  it('fails a Bevy start whose module does not arrive within the download allowance', () => {
    vi.useFakeTimers()
    const onRendererFailed = vi.fn()
    render(<WearablePreview id="preview" renderer="bevy" onRendererFailed={onRendererFailed} />)

    act(() => vi.advanceTimersByTime(DOWNLOAD_TIMEOUT_MS - 1_000))
    expect(onRendererFailed).not.toHaveBeenCalled()
    act(() => vi.advanceTimersByTime(1_000))
    expect(onRendererFailed).toHaveBeenCalledTimes(1)
  })

  it('drops the start deadline when the preview is unmounted before it', () => {
    vi.useFakeTimers()
    const onRendererFailed = vi.fn()
    const { unmount } = render(<WearablePreview id="preview" renderer="bevy" onRendererFailed={onRendererFailed} />)

    act(() => vi.advanceTimersByTime(30_000))
    unmount()
    expect(vi.getTimerCount()).toBe(0)
    act(() => vi.advanceTimersByTime(60_000))
    expect(onRendererFailed).not.toHaveBeenCalled()
  })

  it('stops the Bevy start deadline once the engine has started, whether or not it has drawn', () => {
    vi.useFakeTimers()
    const onRendererFailed = vi.fn()
    render(<WearablePreview id="preview" renderer="bevy" onRendererFailed={onRendererFailed} />)

    act(() => vi.advanceTimersByTime(40_000))
    fromFrame('started')
    act(() => vi.advanceTimersByTime(60_000))

    expect(onRendererFailed).not.toHaveBeenCalled()
  })

  it('counts a Bevy load as coming up too, for a page that never says it started', () => {
    vi.useFakeTimers()
    const onError = vi.fn()
    const onRendererFailed = vi.fn()
    render(<WearablePreview id="preview" renderer="bevy" onError={onError} onRendererFailed={onRendererFailed} />)

    fromFrame(PreviewMessageType.READY)
    fromFrame(PreviewMessageType.LOAD, { renderer: 'bevy' })
    act(() => vi.advanceTimersByTime(60_000))
    expect(onRendererFailed).not.toHaveBeenCalled()

    fromFrame(PreviewMessageType.ERROR, { message: 'the wearable could not load' })
    expect(onError).toHaveBeenCalledWith(new Error('the wearable could not load'))
    expect(onRendererFailed).not.toHaveBeenCalled()
  })

  it('keeps the Unity rule, which never sees `started`: an error before the first load fails the start', () => {
    const onError = vi.fn()
    const onRendererFailed = vi.fn()
    render(<WearablePreview id="preview" renderer="unity" onError={onError} onRendererFailed={onRendererFailed} />)

    fromFrame(PreviewMessageType.READY, {}, frame().contentWindow, UNITY_ORIGIN)
    fromFrame(PreviewMessageType.ERROR, { message: 'no WebGL' }, frame().contentWindow, UNITY_ORIGIN)
    fromFrame(PreviewMessageType.ERROR, { message: 'no WebGL' }, frame().contentWindow, UNITY_ORIGIN)

    expect(onRendererFailed).toHaveBeenCalledTimes(1)
    expect(onError).toHaveBeenCalledWith(new Error('no WebGL'))
  })

  it('keeps the Unity deadline at its first load', () => {
    vi.useFakeTimers()
    const onRendererFailed = vi.fn()
    render(<WearablePreview id="preview" renderer="unity" onRendererFailed={onRendererFailed} />)

    act(() => vi.advanceTimersByTime(40_000))
    fromFrame(PreviewMessageType.LOAD, { renderer: 'unity' }, frame().contentWindow, UNITY_ORIGIN)
    act(() => vi.advanceTimersByTime(60_000))
    expect(onRendererFailed).not.toHaveBeenCalled()
  })

  it('fails a Unity start that has not drawn after 45 seconds of visible time', () => {
    vi.useFakeTimers()
    const onRendererFailed = vi.fn()
    render(<WearablePreview id="preview" renderer="unity" onRendererFailed={onRendererFailed} />)

    fromFrame(PreviewMessageType.READY, {}, frame().contentWindow, UNITY_ORIGIN)
    act(() => vi.advanceTimersByTime(45_000))
    expect(onRendererFailed).toHaveBeenCalledTimes(1)
  })

  it('ignores messages from another origin', () => {
    const onLoad = vi.fn()
    const onError = vi.fn()
    const onRendererFailed = vi.fn()
    render(
      <WearablePreview
        id="preview"
        renderer="bevy"
        onLoad={onLoad}
        onError={onError}
        onRendererFailed={onRendererFailed}
      />
    )
    const posted = watchFrame()

    fromFrame(PreviewMessageType.READY, {}, frame().contentWindow, UNITY_ORIGIN)
    fromFrame(PreviewMessageType.LOAD, {}, frame().contentWindow, UNITY_ORIGIN)
    fromFrame(PreviewMessageType.ERROR, { message: 'x' }, frame().contentWindow, 'https://elsewhere.example')

    expect(posted()).toEqual([])
    expect(onLoad).not.toHaveBeenCalled()
    expect(onError).not.toHaveBeenCalled()
    expect(onRendererFailed).not.toHaveBeenCalled()
  })

  it('ignores the messages of another preview on the page', () => {
    const blob = { id: 'item' } as WearableWithBlobs
    const onLoad = vi.fn()
    render(<WearablePreview id="preview" renderer="bevy" blob={blob} onLoad={onLoad} />)
    const posted = watchFrame()

    fromFrame(PreviewMessageType.READY, {}, window)
    fromFrame(PreviewMessageType.LOAD, {}, window)

    expect(posted()).toEqual([])
    expect(onLoad).not.toHaveBeenCalled()
  })
})

describe('createWearablePreviewController', () => {
  it('asks the preview and answers with what it responds', async () => {
    render(<WearablePreview id="preview" renderer="bevy" />)
    const posted = watchFrame()
    const controller = createWearablePreviewController('preview')

    const length = controller.emote.getLength()
    const [request] = posted()
    expect(request).toMatchObject({
      type: PreviewMessageType.CONTROLLER_REQUEST,
      payload: { namespace: 'emote', method: 'getLength', params: [] }
    })
    fromFrame(PreviewMessageType.CONTROLLER_RESPONSE, { id: request.payload.id, ok: true, result: 2.5 })

    await expect(length).resolves.toBe(2.5)
  })

  it('rejects a request the preview refuses', async () => {
    render(<WearablePreview id="preview" renderer="bevy" />)
    const posted = watchFrame()
    const controller = createWearablePreviewController('preview')

    const screenshot = controller.scene.getScreenshot(512, 512)
    fromFrame(PreviewMessageType.CONTROLLER_RESPONSE, { id: posted()[0].payload.id, ok: false, error: 'not loaded' })

    await expect(screenshot).rejects.toThrow('not loaded')
  })

  it('ignores an answer that does not come from the preview it asked', async () => {
    render(<WearablePreview id="preview" renderer="bevy" />)
    const posted = watchFrame()
    const controller = createWearablePreviewController('preview')

    const length = controller.emote.getLength()
    const { id } = posted()[0].payload
    fromFrame(PreviewMessageType.CONTROLLER_RESPONSE, { id, ok: true, result: 99 }, window)
    fromFrame(PreviewMessageType.CONTROLLER_RESPONSE, { id, ok: true, result: 2.5 })

    await expect(length).resolves.toBe(2.5)
  })

  it('hands the emote events of its preview to whoever listens', () => {
    render(<WearablePreview id="preview" renderer="bevy" />)
    const controller = createWearablePreviewController('preview')
    const onPlay = vi.fn()
    controller.emote.events.on(PreviewEmoteEventType.ANIMATION_PLAY, onPlay)

    fromFrame(PreviewMessageType.EMOTE_EVENT, { type: PreviewEmoteEventType.ANIMATION_PLAY, payload: {} })

    expect(onPlay).toHaveBeenCalledTimes(1)
  })

  it('needs a mounted preview', () => {
    expect(() => createWearablePreviewController('missing')).toThrow()
  })
})

describe('preview controls', () => {
  /** Answers every request of the controls the way a loaded preview playing a two-second emote with sound would. */
  function answering(posted: ReturnType<typeof watchFrame>) {
    const results: Record<string, unknown> = { getLength: 2, hasSound: true }
    let answered = 0
    return () => {
      const requests = posted().filter(message => message.type === PreviewMessageType.CONTROLLER_REQUEST)
      for (const { payload } of requests.slice(answered)) {
        fromFrame(PreviewMessageType.CONTROLLER_RESPONSE, { id: payload.id, ok: true, result: results[String(payload.method)] })
      }
      answered = requests.length
      return requests.map(({ payload }) => payload.method)
    }
  }

  it('plays and pauses the emote, following what the preview reports', async () => {
    render(
      <>
        <WearablePreview id="preview" renderer="bevy" />
        <EmoteControls previewId="preview" />
      </>
    )
    const flush = answering(watchFrame())
    fromFrame(PreviewMessageType.LOAD)

    await userEvent.click(screen.getByRole('button', { name: 'Play' }))
    expect(flush()).toContain('play')
    fromFrame(PreviewMessageType.EMOTE_EVENT, { type: PreviewEmoteEventType.ANIMATION_PLAY, payload: {} })
    await act(async () => void flush())

    await userEvent.click(await screen.findByRole('button', { name: 'Pause' }))
    expect(flush()).toContain('pause')
  })

  it('offers to mute an emote that has sound, unless told to hide it', async () => {
    const { rerender } = render(
      <>
        <WearablePreview id="preview" renderer="bevy" />
        <EmoteControls previewId="preview" />
      </>
    )
    const flush = answering(watchFrame())
    fromFrame(PreviewMessageType.LOAD)
    await act(async () => void flush())

    await userEvent.click(await screen.findByRole('button', { name: 'Mute' }))
    expect(flush()).toContain('disableSound')
    expect(screen.getByRole('button', { name: 'Unmute' })).toBeInTheDocument()

    rerender(
      <>
        <WearablePreview id="preview" renderer="bevy" />
        <EmoteControls previewId="preview" hideSoundButton />
      </>
    )
    expect(screen.queryByRole('button', { name: 'Unmute' })).not.toBeInTheDocument()
  })

  it('moves the camera up when the slider goes up', () => {
    render(
      <>
        <WearablePreview id="preview" renderer="bevy" />
        <TranslationControls previewId="preview" vertical verticalPosition="left" />
      </>
    )
    const posted = watchFrame()

    fireEvent.change(screen.getByRole('slider', { name: 'Move the camera up or down' }), { target: { value: '1.5' } })

    expect(posted()[0].payload).toMatchObject({ namespace: 'scene', method: 'panCamera', params: [{ y: -1.5 }] })
  })
})
