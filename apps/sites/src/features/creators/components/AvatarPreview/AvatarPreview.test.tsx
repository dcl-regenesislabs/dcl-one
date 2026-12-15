// @vitest-environment jsdom
import '@/data/lib/creators/test/setup'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act, render, screen } from '@testing-library/react'
import { BodyShape, PreviewEmote, PreviewEmoteEventType, PreviewMessageType } from '@dcl/schemas'
import mitt from 'mitt'
import type { AvatarAttributes } from '@/data/lib/creators/avatar'
import { ItemType, type Item } from '@/data/lib/creators/items'
import { useAvatarPreview } from '../../store/avatarPreview'

type PreviewProps = Record<string, unknown> & {
  id: string
  onLoad?: () => void
  onRendererFailed?: (fatal?: Error, detail?: { started: boolean }) => void
  onError?: (error: Error) => void
}
const previewProps: PreviewProps[] = []
const events = mitt()
const controller = {
  emote: { events, play: vi.fn(), pause: vi.fn(), stop: vi.fn() },
  scene: {},
  physics: { setSpringBonesParams: vi.fn() }
}

vi.mock('../WearablePreview', () => ({
  WearablePreview(props: PreviewProps) {
    previewProps.push(props)
    return <iframe id={props.id} src="https://wearable-preview.decentraland.zone/?x=1" title="preview" />
  },
  createWearablePreviewController: vi.fn(() => controller)
}))

let renderer: 'bevy' | 'unity' | 'none' | undefined = 'bevy'
const reportBevyFailed = vi.fn()
vi.mock('../../hooks/usePreviewRenderer', () => ({
  usePreviewRenderer: () => renderer,
  reportBevyFailed: () => reportBevyFailed()
}))

const { AvatarPreview } = await import('./AvatarPreview')

const avatar: AvatarAttributes = {
  bodyShape: BodyShape.MALE,
  skin: 'aaaaaa',
  eyes: 'bbbbbb',
  hair: 'cccccc',
  baseWearableUrns: ['urn:a'],
  hasOutfit: true
}
const source = { kind: 'items' as const, items: [] }

function iframe() {
  return document.getElementById('preview') as HTMLIFrameElement
}

function ready() {
  act(() => {
    window.dispatchEvent(
      new MessageEvent('message', {
        data: { type: PreviewMessageType.READY },
        source: iframe().contentWindow,
        // The bridge checks the origin, which a real browser stamps on every message.
        origin: 'https://wearable-preview.decentraland.zone'
      })
    )
  })
}

beforeEach(() => {
  vi.useFakeTimers()
  previewProps.length = 0
  renderer = 'bevy'
  reportBevyFailed.mockClear()
})
afterEach(() => {
  vi.useRealTimers()
  events.all.clear()
})

describe('AvatarPreview', () => {
  it('mounts the iframe once with the avatar snapshot and pushes later changes as UPDATE messages', () => {
    const { rerender } = render(
      <AvatarPreview id="preview" source={source} avatar={avatar} emote={PreviewEmote.WAVE} />
    )
    const postMessage = vi.fn()
    Object.defineProperty(iframe(), 'contentWindow', { value: { postMessage }, configurable: true })
    expect(previewProps[0]).toMatchObject({ skin: 'aaaaaa', urns: ['urn:a'], renderer: 'bevy', emote: PreviewEmote.WAVE })
    expect(screen.getByTestId('avatar-preview-loading')).toBeInTheDocument()

    ready()
    expect(screen.queryByTestId('avatar-preview-loading')).not.toBeInTheDocument()
    expect(postMessage).toHaveBeenCalledTimes(1)
    expect(postMessage.mock.calls[0][0].payload.options).toMatchObject({
      skin: 'aaaaaa',
      emote: PreviewEmote.WAVE,
      base64s: []
    })

    rerender(
      <AvatarPreview id="preview" source={source} avatar={{ ...avatar, skin: '123456' }} emote={PreviewEmote.WAVE} />
    )
    act(() => {
      vi.advanceTimersByTime(300)
    })
    expect(postMessage).toHaveBeenCalledTimes(2)
    expect(postMessage.mock.calls[1][0].payload.options.skin).toBe('123456')
    // The URL-bound props never change, so ui2 has no reason to reload the iframe.
    expect(previewProps[previewProps.length - 1].skin).toBe('aaaaaa')
  })

  it('waits for the renderer decision before mounting the iframe, then mounts it with that renderer', () => {
    renderer = undefined
    const { rerender } = render(<AvatarPreview id="preview" source={source} avatar={avatar} />)
    expect(screen.getByTestId('avatar-preview-loading')).toBeInTheDocument()
    expect(previewProps).toHaveLength(0)

    renderer = 'unity'
    rerender(<AvatarPreview id="preview" source={source} avatar={avatar} />)
    expect(previewProps[0]).toMatchObject({ renderer: 'unity' })
  })

  it('reports a Bevy frame that failed to start, and mounts again under the next renderer', () => {
    const { rerender } = render(<AvatarPreview id="preview" source={source} avatar={avatar} />)
    const bevyFrame = iframe()
    act(() => previewProps[previewProps.length - 1].onRendererFailed?.())
    expect(reportBevyFailed).toHaveBeenCalledTimes(1)

    renderer = 'unity'
    rerender(<AvatarPreview id="preview" source={source} avatar={{ ...avatar, skin: '123456' }} />)
    expect(iframe()).not.toBe(bevyFrame)
    expect(previewProps[previewProps.length - 1]).toMatchObject({ renderer: 'unity', skin: '123456' })
    expect(previewProps[previewProps.length - 1].onRendererFailed).toBeUndefined()
  })

  it('keeps its Bevy frame and the page on Bevy when the content fails before anything is drawn', () => {
    const onError = vi.fn()
    render(<AvatarPreview id="preview" source={source} avatar={avatar} onError={onError} />)
    const bevyFrame = iframe()

    // A model that fails after the engine started: WearablePreview reports the error, and no failed start.
    act(() => previewProps[previewProps.length - 1].onError?.(new Error('the model could not be read')))

    expect(onError).toHaveBeenCalledWith(new Error('the model could not be read'))
    expect(reportBevyFailed).not.toHaveBeenCalled()
    expect(iframe()).toBe(bevyFrame)
    expect(screen.queryByTestId('avatar-preview-loading')).not.toBeInTheDocument()
  })

  /** WearablePreview's report of a fatal error before the frame's first `load`: the failed start, then the error. */
  function frameDies(started: boolean, message = 'panicked at bevy_render: unreachable') {
    act(() => {
      const props = previewProps[previewProps.length - 1]
      props.onRendererFailed?.(new Error(message), { started })
      props.onError?.(new Error(message))
    })
  }

  it('mounts a fresh Bevy frame once, without failing the renderer, when the frame dies after it started', () => {
    const onError = vi.fn()
    render(<AvatarPreview id="preview" source={source} avatar={avatar} onError={onError} />)
    const first = iframe()

    frameDies(true)

    expect(reportBevyFailed).not.toHaveBeenCalled()
    expect(onError).not.toHaveBeenCalled()
    expect(iframe()).not.toBe(first)
    expect(previewProps[previewProps.length - 1]).toMatchObject({ renderer: 'bevy' })
  })

  it('fails only this content when the fresh frame dies after it started too, and mounts Bevy again for new content', () => {
    const onError = vi.fn()
    const { rerender } = render(<AvatarPreview id="preview" source={source} avatar={avatar} onError={onError} />)
    frameDies(true)
    const second = iframe()

    frameDies(true)

    expect(reportBevyFailed).not.toHaveBeenCalled()
    expect(onError).toHaveBeenCalledTimes(1)
    expect(iframe()).toBe(second)

    // other content: a fresh Bevy frame, and the rule starts over for it
    const other = { kind: 'items' as const, items: [{ id: 'another-item' } as Item] }
    rerender(<AvatarPreview id="preview" source={other} avatar={avatar} onError={onError} />)
    const third = iframe()
    expect(third).not.toBe(second)
    expect(previewProps[previewProps.length - 1]).toMatchObject({ renderer: 'bevy' })
    frameDies(true)
    expect(iframe()).not.toBe(third)
    expect(reportBevyFailed).not.toHaveBeenCalled()
  })

  it('mounts a fresh frame when a frame that drew dies, and sends the next subject to it, not to the dead one', () => {
    const onError = vi.fn()
    const { rerender } = render(<AvatarPreview id="preview" source={source} avatar={avatar} onError={onError} />)
    act(() => previewProps[previewProps.length - 1].onLoad?.())
    const drew = iframe()

    // the next subject makes the engine panic after it had drawn the first one
    const other = { kind: 'items' as const, items: [{ id: 'panicking-item' } as Item] }
    rerender(<AvatarPreview id="preview" source={other} avatar={avatar} onError={onError} />)
    frameDies(true)
    const fresh = iframe()
    expect(fresh).not.toBe(drew)
    expect(onError).not.toHaveBeenCalled()
    expect(reportBevyFailed).not.toHaveBeenCalled()

    // it dies again on the same subject: that subject fails alone
    frameDies(true)
    expect(onError).toHaveBeenCalledTimes(1)
    expect(reportBevyFailed).not.toHaveBeenCalled()

    // the subject after it goes to a fresh frame, not to the one that died
    const third = { kind: 'items' as const, items: [{ id: 'good-item' } as Item] }
    rerender(<AvatarPreview id="preview" source={third} avatar={avatar} onError={onError} />)
    expect(iframe()).not.toBe(fresh)
    expect(previewProps[previewProps.length - 1]).toMatchObject({ renderer: 'bevy' })
  })

  it('reports the failed start for a frame that dies before it started, the fresh one included', () => {
    render(<AvatarPreview id="preview" source={source} avatar={avatar} />)
    frameDies(true)
    frameDies(false)
    expect(reportBevyFailed).toHaveBeenCalledTimes(1)
  })

  it('takes back the controller it handed out when the page has no renderer left', () => {
    const onController = vi.fn()
    const { rerender } = render(<AvatarPreview id="preview" source={source} avatar={avatar} onController={onController} />)
    expect(onController).toHaveBeenLastCalledWith(controller)

    // Another frame on the page failed to start and nothing is left: controls bound to the old frame must go.
    renderer = 'none'
    rerender(<AvatarPreview id="preview" source={source} avatar={avatar} onController={onController} />)
    expect(onController).toHaveBeenLastCalledWith(null)
  })

  it('says the preview cannot be shown, and mounts no frame, when no renderer can draw', () => {
    renderer = 'none'
    const onError = vi.fn()
    render(
      <AvatarPreview id="preview" source={source} avatar={avatar} onError={onError}>
        <button type="button">Play</button>
      </AvatarPreview>
    )

    expect(previewProps).toHaveLength(0)
    expect(document.querySelector('iframe')).toBeNull()
    expect(screen.getByTestId('avatar-preview')).toHaveAttribute('data-failed')
    expect(screen.getByTestId('avatar-preview-unavailable')).toHaveTextContent(
      "The preview can't be shown on this device or browser."
    )
    expect(screen.getByRole('alert')).toHaveTextContent("The preview can't be shown on this device or browser.")
    expect(screen.queryByTestId('avatar-preview-loading')).not.toBeInTheDocument()
    expect(screen.queryByTestId('avatar-preview-overlay')).not.toBeInTheDocument()
    // An expected outcome, already recorded by the renderer telemetry: not reported as an error.
    expect(onError).not.toHaveBeenCalled()
  })

  it('reports loads and the controller and mirrors emote playback into the store', () => {
    const onLoad = vi.fn()
    const onController = vi.fn()
    render(<AvatarPreview id="preview" source={source} avatar={avatar} onLoad={onLoad} onController={onController} />)
    expect(onController).toHaveBeenCalledWith(controller)
    act(() => previewProps[0].onLoad?.())
    expect(onLoad).toHaveBeenCalled()

    act(() => events.emit(PreviewEmoteEventType.ANIMATION_PLAY))
    expect(useAvatarPreview.getState().isPlaying).toBe(true)
    act(() => events.emit(PreviewEmoteEventType.ANIMATION_PAUSE))
    expect(useAvatarPreview.getState().isPlaying).toBe(false)
  })

  it('returns the avatar to idle once a one-shot default emote has ended', () => {
    useAvatarPreview.getState().setEmote(PreviewEmote.WAVE)
    render(<AvatarPreview id="preview" source={source} avatar={avatar} emote={PreviewEmote.WAVE} />)
    act(() => events.emit(PreviewEmoteEventType.ANIMATION_PLAY))
    act(() => events.emit(PreviewEmoteEventType.ANIMATION_END))
    expect(useAvatarPreview.getState().isPlaying).toBe(false)
    expect(useAvatarPreview.getState().emote).toBe(PreviewEmote.IDLE)
  })

  it('renders its children as the overlay', () => {
    render(
      <AvatarPreview id="preview" source={source} avatar={avatar}>
        <button type="button">Play</button>
      </AvatarPreview>
    )
    expect(screen.getByTestId('avatar-preview-overlay')).toHaveTextContent('Play')
  })

  it('keeps its loader up while the subject is pending, and shows an error instead of an empty avatar', () => {
    const { rerender } = render(<AvatarPreview id="preview" source={source} avatar={avatar} isPending />)
    ready()
    expect(screen.getByTestId('avatar-preview-loading')).toBeInTheDocument()

    rerender(<AvatarPreview id="preview" source={source} avatar={avatar} error="The files could not be read" />)
    expect(screen.queryByTestId('avatar-preview-loading')).not.toBeInTheDocument()
    expect(screen.getByRole('alert')).toHaveTextContent('The files could not be read')
  })

  it('names a private draft to the iframe only once its files are read, and then as blobs', () => {
    const draft = {
      id: 'draft',
      name: 'Hat',
      description: '',
      thumbnail: 'thumbnail.png',
      isPublished: false,
      isApproved: false,
      type: ItemType.WEARABLE,
      data: {
        category: 'hat',
        representations: [{ bodyShapes: [BodyShape.MALE], mainFile: 'male/hat.glb', contents: ['male/hat.glb'] }]
      },
      contents: { 'male/hat.glb': 'bafyhat' }
    } as unknown as Item
    const items = { kind: 'items' as const, items: [draft] }
    const { rerender } = render(<AvatarPreview id="preview" source={items} avatar={avatar} isPending />)
    const postMessage = vi.fn()
    Object.defineProperty(iframe(), 'contentWindow', { value: { postMessage }, configurable: true })
    ready()
    expect(postMessage.mock.calls[0][0].payload.options).toMatchObject({ base64s: [] })
    expect(postMessage.mock.calls[0][0].payload.options.blob).toBeUndefined()

    const blobs = { 'male/hat.glb': new Blob(['hat']) }
    rerender(<AvatarPreview id="preview" source={{ ...items, unsaved: { itemId: draft.id, blobs } }} avatar={avatar} />)
    act(() => {
      vi.advanceTimersByTime(300)
    })
    const named = postMessage.mock.calls.map(([message]) => message.payload.options).filter(options => options.blob)
    expect(named[0].base64s).toEqual([])
    expect(named[0].blob.data.representations[0].contents).toEqual([
      { key: 'male/hat.glb', blob: blobs['male/hat.glb'] }
    ])
  })
})
