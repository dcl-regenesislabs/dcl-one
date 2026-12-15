// @vitest-environment jsdom
import '@/data/lib/creators/test/setup'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { ReactNode } from 'react'
import { act, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { TranslationProvider } from '@/data/lib/creators/intl'
import { ItemFileError, THUMBNAIL_PATH } from '@/data/lib/creators/itemFiles'
import { ItemType } from '@/data/lib/creators/items'
import { Env, config } from '@/data/lib/creators/config'
import { ThumbnailModal } from './ThumbnailModal'

let renderer: 'bevy' | 'unity' | 'none' | undefined
const reportBevyFailed = vi.fn()
vi.mock('../../hooks/usePreviewRenderer', () => ({
  usePreviewRenderer: () => renderer,
  reportBevyFailed: () => reportBevyFailed()
}))

type PreviewProps = {
  id: string
  renderer?: string
  dev?: boolean
  shadow?: string
  glow?: string
  blob?: { emoteDataADR74?: { loop: boolean } }
  onLoad?: () => void
  onError?: (error: Error) => void
  onRendererFailed?: (fatal?: Error, detail?: { started: boolean }) => void
}
let previewProps: PreviewProps | null = null
const getScreenshot = vi.fn()
vi.mock('../WearablePreview', () => ({
  WearablePreview(props: PreviewProps) {
    previewProps = props
    return <iframe id={props.id} title="preview" />
  },
  createWearablePreviewController: () => ({ scene: { getScreenshot }, emote: { pause: vi.fn() } }),
  EmoteControls: () => null,
  TranslationControls: () => null
}))
vi.mock('../ZoomControls', () => ({ ZoomControls: () => null }))

// jsdom has no canvas: resizing hands back a fixed PNG data URL.
const PNG_DATA_URL = 'data:image/png;base64,iVBORw0KGgo='
vi.mock('@/data/lib/creators/media', async importOriginal => ({
  ...(await importOriginal<typeof import('@/data/lib/creators/media')>()),
  getImageType: vi.fn().mockResolvedValue('png'),
  resizeImage: vi.fn().mockResolvedValue(new Blob(['png'], { type: 'image/png' })),
  blobToDataURL: vi.fn().mockResolvedValue('data:image/png;base64,iVBORw0KGgo=')
}))

function renderModal(contents: Record<string, Blob> | null = null, onSave = vi.fn(), type = ItemType.WEARABLE) {
  const wrapper = ({ children }: { children: ReactNode }) => <TranslationProvider>{children}</TranslationProvider>
  const modal = () => <ThumbnailModal type={type} contents={contents} onSave={onSave} onClose={vi.fn()} />
  const { rerender } = render(modal(), { wrapper })
  return { onSave, rerender: () => rerender(modal()) }
}

beforeEach(() => {
  renderer = undefined
  previewProps = null
  getScreenshot.mockReset()
  reportBevyFailed.mockClear()
})

describe('ThumbnailModal', () => {
  it("asks the preview for the development environment's services in development, as the editor's preview does", () => {
    renderer = 'bevy'
    const isEnv = vi.spyOn(config, 'is').mockImplementation(env => env === Env.DEVELOPMENT)
    renderModal({ 'hat.glb': new Blob(['glb']) })
    expect(previewProps?.dev).toBe(true)
    isEnv.mockRestore()
  })

  it("asks the preview for the production services outside development (no env parameter)", () => {
    renderer = 'bevy'
    const isEnv = vi.spyOn(config, 'is').mockImplementation(() => false)
    renderModal({ 'hat.glb': new Blob(['glb']) })
    expect(previewProps?.dev).toBe(false)
    isEnv.mockRestore()
  })

  it('leaves the floor shadow and glow out of the live view, as they are out of the capture', () => {
    for (const drawer of ['bevy', 'unity'] as const) {
      renderer = drawer
      const { unmount } = render(
        <TranslationProvider>
          <ThumbnailModal type={ItemType.WEARABLE} contents={{ 'hat.glb': new Blob(['glb']) }} onSave={vi.fn()} onClose={vi.fn()} />
        </TranslationProvider>
      )
      expect(previewProps).toMatchObject({ renderer: drawer, shadow: 'off', glow: 'off' })
      unmount()
    }
  })

  it('plays an emote over and over while the creator picks the frame', () => {
    renderer = 'bevy'
    renderModal({ 'dance.glb': new Blob(['glb']) }, vi.fn(), ItemType.EMOTE)
    expect(previewProps?.blob?.emoteDataADR74?.loop).toBe(true)
  })

  it('lets a picture be uploaded while the item files and preview are still loading', async () => {
    const { onSave } = renderModal()
    expect(screen.getByTestId('thumbnail-loading')).toBeInTheDocument()
    expect(screen.getByTestId('thumbnail-capture')).toBeDisabled()
    expect(screen.getByTestId('thumbnail-upload')).toBeEnabled()

    await userEvent.upload(
      screen.getByTestId('thumbnail-file-input'),
      new File(['png'], 'thumb.png', { type: 'image/png' })
    )

    await waitFor(() => expect(onSave).toHaveBeenCalled())
    const [patch] = onSave.mock.calls[0]
    expect(patch.thumbnail).toBe(PNG_DATA_URL)
    expect(patch.contents[THUMBNAIL_PATH]).toBeInstanceOf(Blob)
  })

  it('shows a spinner on the upload button and keeps the modal inert until the save settles', async () => {
    const { onSave } = renderModal()

    await userEvent.upload(
      screen.getByTestId('thumbnail-file-input'),
      new File(['png'], 'thumb.png', { type: 'image/png' })
    )

    await waitFor(() => expect(onSave).toHaveBeenCalled())
    const upload = screen.getByTestId('thumbnail-upload')
    expect(upload).toHaveAttribute('aria-busy', 'true')
    expect(upload).toBeDisabled()
    expect(screen.getByTestId('thumbnail-capture')).toBeDisabled()
  })

  it('stays open with the reason when the save fails, ready to try again', async () => {
    const onSave = vi.fn().mockRejectedValue(new ItemFileError('size_exceeded', { size: '3.63', limit: '3.00' }))
    renderModal(null, onSave)

    await userEvent.upload(
      screen.getByTestId('thumbnail-file-input'),
      new File(['png'], 'thumb.png', { type: 'image/png' })
    )

    expect(await screen.findByTestId('thumbnail-error')).toHaveTextContent(
      'This item is 3.63 MB, over the 3.00 MB limit (thumbnail included).'
    )
    expect(screen.getByTestId('thumbnail-upload')).toBeEnabled()
  })

  it('captures the Unity preview, waiting out a reload that overtook the capture', async () => {
    renderer = 'unity'
    getScreenshot
      .mockRejectedValueOnce(new Error('The preview reloaded during the capture'))
      .mockResolvedValue(PNG_DATA_URL)
    const { onSave } = renderModal({ 'hat.glb': new Blob(['glb']) })

    expect(previewProps?.renderer).toBe('unity')
    act(() => previewProps?.onLoad?.())
    await userEvent.click(screen.getByTestId('thumbnail-capture'))

    await waitFor(() => expect(onSave).toHaveBeenCalled(), { timeout: 3000 })
    expect(onSave.mock.calls[0][0]).toMatchObject({ thumbnail: PNG_DATA_URL, isAutoThumbnail: false })
    expect(screen.queryByTestId('thumbnail-error')).not.toBeInTheDocument()
  })

  it('poses the item in the Bevy preview, and moves to the next renderer when Bevy fails to start', () => {
    renderer = 'bevy'
    const { rerender } = renderModal({ 'hat.glb': new Blob(['glb']) })
    expect(previewProps?.renderer).toBe('bevy')
    const bevyFrame = document.getElementById('thumbnail-editor')

    act(() => {
      previewProps?.onRendererFailed?.()
      previewProps?.onError?.(new Error('no WebGL'))
    })
    expect(reportBevyFailed).toHaveBeenCalledTimes(1)

    renderer = 'unity'
    rerender()
    expect(previewProps?.renderer).toBe('unity')
    expect(document.getElementById('thumbnail-editor')).not.toBe(bevyFrame)
    expect(screen.queryByTestId('thumbnail-load-error')).not.toBeInTheDocument()
  })

  it('shows the load-failed state for a preview that failed after it had drawn, and stays on its renderer', () => {
    renderer = 'bevy'
    renderModal({ 'hat.glb': new Blob(['glb']) })
    act(() => previewProps?.onLoad?.())

    act(() => previewProps?.onError?.(new Error('the renderer stopped')))

    expect(screen.getByTestId('thumbnail-load-error')).toBeInTheDocument()
    expect(document.getElementById('thumbnail-editor')).toBeNull()
    expect(screen.getByTestId('thumbnail-capture')).toBeDisabled()
    expect(reportBevyFailed).not.toHaveBeenCalled()
  })

  it('shows the load-failed state for content that fails before anything is drawn, and stays on Bevy', () => {
    renderer = 'bevy'
    renderModal({ 'hat.glb': new Blob(['glb']) })

    // A model that fails after the engine started: WearablePreview reports the error, and no failed start.
    act(() => previewProps?.onError?.(new Error('the model could not be read')))

    expect(screen.getByTestId('thumbnail-load-error')).toBeInTheDocument()
    expect(document.getElementById('thumbnail-editor')).toBeNull()
    expect(reportBevyFailed).not.toHaveBeenCalled()
  })

  /** WearablePreview's report of a fatal error before the frame's first `load`: the failed start, then the error. */
  function frameDies(started: boolean) {
    act(() => {
      const props = previewProps
      props?.onRendererFailed?.(new Error('panicked'), { started })
      props?.onError?.(new Error('panicked'))
    })
  }

  it('mounts a fresh Bevy frame once when the frame dies after it started, then shows the load-failed state, keeping Bevy', () => {
    renderer = 'bevy'
    renderModal({ 'hat.glb': new Blob(['glb']) })
    const first = screen.getByTestId('thumbnail-preview').querySelector('iframe')

    frameDies(true)
    expect(reportBevyFailed).not.toHaveBeenCalled()
    expect(screen.queryByTestId('thumbnail-load-error')).not.toBeInTheDocument()
    const second = screen.getByTestId('thumbnail-preview').querySelector('iframe')
    expect(second).toBeTruthy()
    expect(second).not.toBe(first)

    frameDies(true)
    expect(reportBevyFailed).not.toHaveBeenCalled()
    expect(screen.getByTestId('thumbnail-load-error')).toBeInTheDocument()
  })

  it('mounts a fresh Bevy frame when the frame dies after it drew, then shows the load-failed state if that one dies too', () => {
    renderer = 'bevy'
    renderModal({ 'hat.glb': new Blob(['glb']) })
    act(() => previewProps?.onLoad?.())
    const drew = screen.getByTestId('thumbnail-preview').querySelector('iframe')

    frameDies(true)
    expect(screen.getByTestId('thumbnail-preview').querySelector('iframe')).not.toBe(drew)
    expect(screen.queryByTestId('thumbnail-load-error')).not.toBeInTheDocument()

    frameDies(true)
    expect(screen.getByTestId('thumbnail-load-error')).toBeInTheDocument()
    expect(reportBevyFailed).not.toHaveBeenCalled()
  })

  it('reports the failed start for a frame that dies before it started, the fresh one included', () => {
    renderer = 'bevy'
    renderModal({ 'hat.glb': new Blob(['glb']) })
    frameDies(true)
    frameDies(false)
    expect(reportBevyFailed).toHaveBeenCalledTimes(1)
  })

  it('shows the load-failed state and mounts no frame when no renderer can draw, leaving the upload', () => {
    renderer = 'none'
    renderModal({ 'hat.glb': new Blob(['glb']) })

    expect(screen.getByTestId('thumbnail-load-error')).toBeInTheDocument()
    expect(document.getElementById('thumbnail-editor')).toBeNull()
    expect(screen.queryByTestId('thumbnail-loading')).not.toBeInTheDocument()
    expect(screen.getByTestId('thumbnail-capture')).toBeDisabled()
    expect(screen.getByTestId('thumbnail-upload')).toBeEnabled()
  })
})
