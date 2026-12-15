// The web shell's dialog (shell/dialogOverlay) on the shared Modal's bare layout: its name, Escape, the scrim, each
// step's first focus (quiet when a pointer in the app's frame opened it), Tab cycling with a radio group as one stop,
// and the host's page blocking and return of the focus to the app.
import { act, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { ModalCard } from '@dcl/one-ui'
import { ShopModal } from '@dcl/one-ui/apps/shop/ui'
import { RaysPopup } from '@hud/features/rewards/RewardPopup'
import { createShellDialogHost, ShellDialog } from '../shell/dialogOverlay'
import { createShopOverlay } from '../shell/shop/overlay'
import type { ShellPurchaseHandlers } from '../shell/shop/purchase'

let focus: ReturnType<typeof vi.spyOn>
beforeEach(() => {
  focus = vi.spyOn(HTMLElement.prototype, 'focus')
})
afterEach(() => {
  focus.mockRestore()
  document.body.replaceChildren()
})

function Panel({ step, onBuy = () => {} }: { step: string; onBuy?: () => void }) {
  return (
    <div role="dialog" aria-label={`Panel ${step}`}>
      <input aria-label="Amount" />
      <button type="button">Cancel {step}</button>
      <button type="button" onClick={onBuy}>
        Buy {step}
      </button>
    </div>
  )
}

function dialog(step = 'a', props: Partial<Parameters<typeof ShellDialog>[0]> = {}) {
  return (
    <ShellDialog title="Buy Credits" step={step} view={{ step }} quiet={false} onEscape={() => {}} {...props}>
      <Panel step={step} />
    </ShellDialog>
  )
}

const shell = () => document.querySelector('dialog')!

describe('ShellDialog', () => {
  it('is a dialog named by its title, drawn by the bare Modal over a scrim', () => {
    render(dialog())
    expect(shell()).toHaveAttribute('data-layout', 'bare')
    expect(shell().open).toBe(true)
    expect(screen.getByRole('heading', { name: 'Buy Credits', hidden: true })).toBeInTheDocument()
    expect(shell().getAttribute('aria-labelledby')).toBe(screen.getByRole('heading', { name: 'Buy Credits', hidden: true }).id)
  })

  it("is the only modal boundary: the HUD's and the Shop's cards inside it are named groups", () => {
    render(
      <ShellDialog title="Send Gift" step="a" view={{}} quiet={false} onEscape={() => {}}>
        <ModalCard ariaLabel="Send Gift to Alice">
          <button type="button">Cancel</button>
        </ModalCard>
        <ShopModal label="Confirm in your wallet">
          <p>Waiting</p>
        </ShopModal>
      </ShellDialog>
    )
    expect(screen.getAllByRole('dialog')).toEqual([shell()])
    expect(screen.getByRole('group', { name: 'Send Gift to Alice' })).not.toHaveAttribute('aria-modal')
    expect(screen.getByRole('group', { name: 'Confirm in your wallet' })).not.toHaveAttribute('aria-modal')
  })

  it("keeps the gift's sent popup a named group inside it too", () => {
    render(
      <ShellDialog title="Send Gift" step="sent" view={{}} quiet={false} onEscape={() => {}}>
        <RaysPopup labelledBy="sent-title">
          <h2 id="sent-title">Gift sent</h2>
        </RaysPopup>
      </ShellDialog>
    )
    expect(screen.getAllByRole('dialog')).toEqual([shell()])
    expect(screen.getByRole('group', { name: 'Gift sent' })).not.toHaveAttribute('aria-modal')
  })

  it('closes on Escape when the dialog allows, and on nothing while it may not be closed', () => {
    const onEscape = vi.fn()
    const { rerender } = render(dialog('a', { onEscape }))
    fireEvent.keyDown(screen.getByRole('button', { name: 'Cancel a' }), { key: 'Escape' })
    expect(onEscape).toHaveBeenCalledOnce()
    rerender(dialog('a', { onEscape: undefined }))
    const escape = new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })
    screen.getByRole('button', { name: 'Cancel a' }).dispatchEvent(escape)
    expect(escape.defaultPrevented).toBe(true)
    expect(onEscape).toHaveBeenCalledOnce()
  })

  it('stays open on a press on the scrim', () => {
    const onEscape = vi.fn()
    render(dialog('a', { onEscape }))
    fireEvent.pointerDown(shell(), { clientX: -10, clientY: -10 })
    fireEvent.click(shell(), { clientX: -10, clientY: -10 })
    fireEvent.click(document.querySelector('[aria-hidden="true"]')!)
    expect(onEscape).not.toHaveBeenCalled()
  })

  it('first focuses the first enabled button, not a field before it, without a ring when quiet', () => {
    render(dialog('a', { quiet: true }))
    const cancel = screen.getByRole('button', { name: 'Cancel a' })
    expect(cancel).toHaveFocus()
    expect(focus.mock.contexts.at(-1)).toBe(cancel)
    expect(focus.mock.calls.at(-1)).toEqual([{ focusVisible: false }])
  })

  it('rings the first focus as usual when the keyboard opened it', () => {
    render(dialog('a'))
    expect(screen.getByRole('button', { name: 'Cancel a' })).toHaveFocus()
    expect(focus.mock.calls.at(-1)).toEqual([])
  })

  it("focuses each new step's first button with a ring, even after a quiet opening", () => {
    const { rerender } = render(dialog('a', { quiet: true }))
    rerender(dialog('b', { quiet: true }))
    expect(screen.getByRole('button', { name: 'Cancel b' })).toHaveFocus()
    expect(focus.mock.calls.at(-1)).toEqual([])
  })

  it('leaves the focus where it is within a step, and takes it in again when a view removed the focused button', () => {
    const view = (buy: boolean) => (
      <ShellDialog title="Buy Credits" step="a" view={{ buy }} quiet={false} onEscape={() => {}}>
        <div>
          <button type="button">Cancel</button>
          {buy && <button type="button">Buy</button>}
        </div>
      </ShellDialog>
    )
    const { rerender } = render(view(true))
    screen.getByRole('button', { name: 'Buy' }).focus()
    rerender(view(true))
    expect(screen.getByRole('button', { name: 'Buy' })).toHaveFocus()
    rerender(view(false))
    expect(screen.getByRole('button', { name: 'Cancel' })).toHaveFocus()
  })

  it("focuses the stage when a step has no control", () => {
    render(
      <ShellDialog title="Buy Credits" step="wait" view={{}} quiet={false} onEscape={() => {}}>
        <p>Waiting</p>
      </ShellDialog>
    )
    expect(document.activeElement).toBe(screen.getByText("Waiting").parentElement)
  })

  it('cycles Tab within the dialog both ways, a radio group being one stop at its checked radio', () => {
    render(
      <ShellDialog title="Send a Tip" step="a" view={{}} quiet={false} onEscape={() => {}}>
        <div>
          <button type="button">Close</button>
          <input type="radio" name="tip" aria-label="1 MANA" />
          <input type="radio" name="tip" aria-label="5 MANA" defaultChecked />
          <button type="button">Send</button>
        </div>
      </ShellDialog>
    )
    const close = screen.getByRole('button', { name: 'Close' })
    const send = screen.getByRole('button', { name: 'Send' })
    expect(close).toHaveFocus()
    fireEvent.keyDown(close, { key: 'Tab' })
    expect(screen.getByRole('radio', { name: '5 MANA' })).toHaveFocus()
    fireEvent.keyDown(document.activeElement!, { key: 'Tab' })
    expect(send).toHaveFocus()
    fireEvent.keyDown(send, { key: 'Tab' })
    expect(close).toHaveFocus()
    fireEvent.keyDown(close, { key: 'Tab', shiftKey: true })
    expect(send).toHaveFocus()
  })
})

describe('createShellDialogHost', () => {
  it('blocks the page while shown, and on hide unblocks it and gives the focus back to the app last', async () => {
    const app = document.createElement('iframe')
    document.body.append(app)
    const order: string[] = []
    const restoreFocus = vi.fn(() => {
      order.push(document.querySelector('dialog') ? 'restore-while-mounted' : 'restore-after-unmount')
    })
    const host = createShellDialogHost(restoreFocus)
    await act(async () => host.show((quiet) => dialog('a', { quiet }), { pointer: true }))
    expect(app.inert).toBe(true)
    expect(screen.getByRole('button', { name: 'Cancel a' })).toHaveFocus()
    expect(focus.mock.calls.at(-1)).toEqual([{ focusVisible: false }])
    act(() => host.hide())
    expect(app.inert).toBe(false)
    expect(order).toEqual(['restore-after-unmount'])
    // A second show is a new opening: its first focus follows how this one was opened.
    await act(async () => host.show((quiet) => dialog('a', { quiet }), { pointer: false }))
    expect(app.inert).toBe(true)
    expect(focus.mock.calls.at(-1)).toEqual([])
  })

  it('hides nothing when it never showed, and gives no focus back twice', async () => {
    const restoreFocus = vi.fn()
    const host = createShellDialogHost(restoreFocus)
    host.hide()
    expect(restoreFocus).not.toHaveBeenCalled()
    await act(async () => host.show((quiet) => dialog('a', { quiet })))
    act(() => host.hide())
    act(() => host.hide())
    expect(restoreFocus).toHaveBeenCalledOnce()
  })
})

describe('the Shop purchase overlay', () => {
  const handlers = (onClose: () => void) => ({ onClose }) as unknown as ShellPurchaseHandlers

  it('closes on Escape while the wallet is asked on a step that has a way out', async () => {
    const onClose = vi.fn()
    const ui = createShopOverlay(() => {})
    await act(async () => ui.show({ step: 'wallet', close: 'CANCEL' }, handlers(onClose)))
    fireEvent.keyDown(shell(), { key: 'Escape' })
    expect(onClose).toHaveBeenCalledOnce()
    act(() => ui.hide())
  })

  it('takes no Escape, and so no forced close, while the wallet is asked on a step with no way out', async () => {
    const onClose = vi.fn()
    const ui = createShopOverlay(() => {})
    await act(async () => ui.show({ step: 'wallet' }, handlers(onClose)))
    fireEvent.keyDown(shell(), { key: 'Escape' })
    // A close the browser forces (Android's back gesture) shows the dialog again instead of leaving the app blocked.
    shell().removeAttribute('open')
    fireEvent(shell(), new Event('close'))
    expect(onClose).not.toHaveBeenCalled()
    expect(shell().hasAttribute('open')).toBe(true)
    act(() => ui.hide())
  })
})
