import { expectConsoleOutput } from '@explorer-core/test/console'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { act, render, screen } from '@testing-library/react'
import { BackpackPage } from '../../features/backpack/BackpackPage'
import { SELF_PREVIEW_NOTICE, SELF_PREVIEW_OUTFIT_REFUSAL, SELF_PREVIEW_TOAST, failureNotice } from '../../features/backpack/selfPreview'
import type { SelfPreviewFailure } from '@explorer-core/engine/protocol'
import { OUTFIT_FAILED_MESSAGE } from '../../features/session/useEngineSession'
import { ToastHost, dismissToast } from '../../design'
import { enterAsGuest, fakeProfileState, fakeSession, renderSession, type Harness } from '../harness'

function previewing(h: Harness, active: boolean): void {
  act(() => h.driver.emit({ kind: 'selfPreview', active, failures: [] }))
}
function loading(h: Harness, visible: boolean): void {
  act(() => h.driver.emit({ kind: 'sceneLoading', state: { visible, realmConnected: true, title: '', pendingAssets: null } }))
}

afterEach(() => {
  act(() => dismissToast(SELF_PREVIEW_TOAST))
})

// DOMAIN: the self-preview session. A session launched to preview items saves nothing; the
// player is told so once in the world, and the Backpack keeps saying it.
describe('self preview domain', () => {
  it('says once in the world that nothing is saved, not while loading', async () => {
    const h = renderSession()
    render(<ToastHost />)
    previewing(h, true)
    expect(screen.queryByText(SELF_PREVIEW_NOTICE)).toBeNull()
    await enterAsGuest(h)
    expect(screen.getByText(SELF_PREVIEW_NOTICE)).toBeInTheDocument()
    act(() => dismissToast(SELF_PREVIEW_TOAST))
    loading(h, true)
    loading(h, false)
    previewing(h, true)
    expect(screen.queryByText(SELF_PREVIEW_NOTICE)).toBeNull()
  })

  it('says nothing outside a self-preview session', async () => {
    const h = renderSession()
    render(<ToastHost />)
    previewing(h, false)
    await enterAsGuest(h)
    expect(screen.queryByText(SELF_PREVIEW_NOTICE)).toBeNull()
    expect(h.session().backpack.selfPreview.active).toBe(false)
  })

  it('a passport save says again that nothing was published', async () => {
    const h = renderSession()
    render(<ToastHost />)
    await enterAsGuest(h)
    const profile = { address: '0xme', name: 'Tester', hasClaimedName: true, isGuest: false, description: 'hi' }
    act(() => h.driver.emit({ kind: 'profile', profile }))
    previewing(h, true)
    act(() => dismissToast(SELF_PREVIEW_TOAST))
    act(() => h.session().profile.save({ description: 'gm' }))
    act(() => h.driver.emit({ kind: 'profileSaved', ok: true, profile: { ...profile, description: 'gm' } }))
    expect(screen.getByText(SELF_PREVIEW_NOTICE)).toBeInTheDocument()
  })

  it('an outfit save refused in a self-preview session says why', async () => {
    expectConsoleOutput('error', [['[outfits] save of slot 1 failed:', 'Error: refused']])
    const h = renderSession()
    await enterAsGuest(h)
    previewing(h, true)
    act(() => h.driver.emit({ kind: 'outfitSaveFailed', slot: 1, action: 'save', message: 'Error: refused' }))
    expect(h.session().backpack.outfitError).toBe(SELF_PREVIEW_OUTFIT_REFUSAL)
    previewing(h, false)
    expect(h.session().backpack.outfitError).toBe(OUTFIT_FAILED_MESSAGE.save)
  })
})

describe('the Backpack in a self-preview session', () => {
  function renderBackpack(active: boolean, failures: SelfPreviewFailure[] = []): void {
    const s = fakeSession()
    const backpack = { ...s.backpack, open: true, selfPreview: { active, failures } }
    render(<BackpackPage backpack={backpack} emotes={s.emotes} profile={fakeProfileState()} onNavigate={vi.fn()} setEngineViewport={vi.fn()} />)
  }

  it('keeps a status notice that nothing is saved', () => {
    renderBackpack(true)
    const notice = screen.getByRole('status', { name: 'Preview session' })
    expect(notice).toHaveTextContent(SELF_PREVIEW_NOTICE)
    expect(notice).not.toHaveTextContent('could not be loaded')
  })

  it('adds a line for a builder collection it could not load', () => {
    renderBackpack(true, [{ collectionId: '00000000-0000-4000-8000-000000000001', reason: 'no-access' }])
    const notice = screen.getByRole('status', { name: 'Preview session' })
    expect(notice).toHaveTextContent(SELF_PREVIEW_NOTICE)
    expect(notice).toHaveTextContent('A collection could not be loaded: your account has no access to it.')
  })

  it('has no notice outside one', () => {
    renderBackpack(false)
    expect(screen.queryByRole('status', { name: 'Preview session' })).toBeNull()
  })
})

describe('failureNotice', () => {
  const failure = (reason: SelfPreviewFailure['reason']): SelfPreviewFailure => ({ collectionId: 'c', reason })

  it('names the reason of a single failure and counts several', () => {
    expect(failureNotice([])).toBeNull()
    expect(failureNotice([failure('not-found')])).toBe('A collection could not be loaded: it was not found.')
    expect(failureNotice([failure('unavailable')])).toBe('A collection could not be loaded: the Builder could not be reached.')
    expect(failureNotice([failure('no-access'), failure('not-found')])).toBe('2 collections could not be loaded.')
  })
})
