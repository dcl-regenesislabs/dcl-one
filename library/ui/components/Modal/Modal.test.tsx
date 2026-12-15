import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { useRef, useState, type ReactNode } from 'react'
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { hydrateRoot } from 'react-dom/client'
import { renderToString } from 'react-dom/server'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { Modal } from './Modal'

// jsdom has no modal dialogs: opening and closing only toggle `open`, so the dialog's role shows.
const showModal = vi.fn(function (this: HTMLDialogElement) {
  this.open = true
})
const close = vi.fn(function (this: HTMLDialogElement) {
  this.open = false
})
const nativeShowModal = HTMLDialogElement.prototype.showModal
const nativeClose = HTMLDialogElement.prototype.close

beforeEach(() => {
  showModal.mockClear()
  close.mockClear()
  HTMLDialogElement.prototype.showModal = showModal
  HTMLDialogElement.prototype.close = close
})

afterEach(() => {
  cleanup()
  HTMLDialogElement.prototype.showModal = nativeShowModal
  HTMLDialogElement.prototype.close = nativeClose
})

const outside = { clientX: -10, clientY: -10 }

function pressBackdrop(dialog: HTMLElement) {
  fireEvent.pointerDown(dialog, outside)
  fireEvent.click(dialog, outside)
}

describe('Modal', () => {
  it('keeps an explicit-cancel step open for Escape and the native cancel event', () => {
    const onClose = vi.fn()
    render(<Modal title="Approval" onClose={onClose} closeOnEscape={false} />)
    const dialog = screen.getByRole('dialog', { name: 'Approval' })
    fireEvent.keyDown(dialog, { key: 'Escape' })
    fireEvent(dialog, new Event('cancel', { bubbles: false, cancelable: true }))
    dialog.removeAttribute('open')
    fireEvent(dialog, new Event('close'))
    expect(dialog).toHaveAttribute('open')
    expect(onClose).not.toHaveBeenCalled()
    fireEvent.click(screen.getByRole('button', { name: 'Close' }))
    expect(onClose).toHaveBeenCalledOnce()
  })

  describe('when it is mounted', () => {
    it('opens as a modal dialog named by its title and described by its text', () => {
      render(
        <Modal title="Leave the program?" description="You lose your credits." onClose={() => {}} />
      )
      const dialog = screen.getByRole('dialog', { name: 'Leave the program?' })
      expect(showModal).toHaveBeenCalledTimes(1)
      expect(dialog).toHaveAccessibleDescription('You lose your credits.')
      expect(
        within(dialog).getByRole('heading', { level: 2, name: 'Leave the program?' })
      ).toBeVisible()
    })

    it('has no description when it has no text', () => {
      render(<Modal title="Saved" onClose={() => {}} />)
      expect(screen.getByRole('dialog', { name: 'Saved' })).not.toHaveAttribute('aria-describedby')
    })

    it('keeps the caller’s description beside its own', () => {
      render(
        <>
          <p id="more">More detail.</p>
          <Modal title="Saved" description="Done." aria-describedby="more" onClose={() => {}} />
        </>
      )
      expect(screen.getByRole('dialog')).toHaveAccessibleDescription('Done. More detail.')
    })

    it('stops the page behind it from scrolling, and lets it scroll again when it closes', () => {
      document.documentElement.style.overflow = 'clip'
      const { unmount } = render(<Modal title="Saved" onClose={() => {}} />)
      expect(document.documentElement.style.overflow).toBe('hidden')
      unmount()
      expect(document.documentElement.style.overflow).toBe('clip')
      document.documentElement.style.overflow = ''
    })

    it('closes the native dialog when it is removed', () => {
      const { unmount } = render(<Modal title="Saved" onClose={() => {}} />)
      unmount()
      expect(close).toHaveBeenCalledTimes(1)
    })

    it('shows the dialog in a browser without modal dialogs', () => {
      // @ts-expect-error an old browser has no showModal
      HTMLDialogElement.prototype.showModal = undefined
      render(<Modal title="Saved" onClose={() => {}} />)
      expect(screen.getByRole('dialog', { name: 'Saved' })).toHaveAttribute('open')
    })
  })

  describe('when the title is hidden', () => {
    it('still names the dialog', () => {
      render(<Modal title="Collection in review" titleHidden onClose={() => {}} />)
      expect(screen.getByRole('dialog', { name: 'Collection in review' })).toBeInTheDocument()
      expect(screen.getByRole('heading', { name: 'Collection in review' })).toHaveAttribute(
        'data-hidden'
      )
    })
  })

  describe('when the reader closes it', () => {
    it.each([
      [
        'the close button',
        (dialog: HTMLElement) =>
          fireEvent.click(within(dialog).getByRole('button', { name: 'Close' }))
      ],
      ['Escape', (dialog: HTMLElement) => fireEvent.keyDown(dialog, { key: 'Escape' })],
      [
        'the browser’s cancel request',
        (dialog: HTMLElement) => fireEvent(dialog, new Event('cancel', { cancelable: true }))
      ],
      ['a press on the backdrop', pressBackdrop],
      [
        'a close the browser forces',
        (dialog: HTMLElement) => {
          ;(dialog as HTMLDialogElement).open = false
          fireEvent(dialog, new Event('close'))
        }
      ]
    ])('calls onClose once for %s', (_how, act) => {
      const onClose = vi.fn()
      render(<Modal title="Saved" onClose={onClose} />)
      act(screen.getByRole('dialog'))
      expect(onClose).toHaveBeenCalledTimes(1)
    })

    it('stops the browser from closing the dialog by itself, so the caller decides', () => {
      render(<Modal title="Saved" onClose={() => {}} />)
      const cancel = new Event('cancel', { cancelable: true })
      fireEvent(screen.getByRole('dialog'), cancel)
      expect(cancel.defaultPrevented).toBe(true)
    })

    it('stays open for another key, or an Escape a control inside already used', () => {
      const onClose = vi.fn()
      render(
        <Modal title="Saved" onClose={onClose}>
          <input aria-label="Name" onKeyDown={(event) => event.preventDefault()} />
        </Modal>
      )
      fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Enter' })
      fireEvent.keyDown(screen.getByRole('textbox', { name: 'Name' }), { key: 'Escape' })
      expect(onClose).not.toHaveBeenCalled()
    })

    it('stays open on a click on its own padding, or a drag that ends on the backdrop', () => {
      const onClose = vi.fn()
      render(<Modal title="Saved" onClose={onClose} />)
      const dialog = screen.getByRole('dialog')
      vi.spyOn(dialog, 'getBoundingClientRect').mockReturnValue({
        left: 0,
        top: 0,
        right: 100,
        bottom: 100
      } as DOMRect)
      fireEvent.pointerDown(dialog, { clientX: 50, clientY: 50 })
      fireEvent.click(dialog, { clientX: 50, clientY: 50 })
      fireEvent.pointerDown(dialog, { clientX: 50, clientY: 50 })
      fireEvent.click(dialog, { clientX: 150, clientY: 150 })
      expect(onClose).not.toHaveBeenCalled()
    })

    it('uses the caller’s name for the close button', () => {
      render(<Modal title="Guardado" closeLabel="Cerrar" onClose={() => {}} />)
      expect(screen.getByRole('button', { name: 'Cerrar' })).toBeInTheDocument()
    })
  })

  describe('when it has no close button', () => {
    it('draws none, and Escape still closes it', () => {
      const onClose = vi.fn()
      render(<Modal title="Saved" closeButton={false} onClose={onClose} />)
      expect(screen.queryByRole('button', { name: 'Close' })).toBeNull()
      fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' })
      expect(onClose).toHaveBeenCalledTimes(1)
    })
  })

  describe('when the backdrop does not close it', () => {
    it('stays open on a press on the backdrop, and Escape and the close button still close it', () => {
      const onClose = vi.fn()
      render(<Modal title="Replay" closeOnBackdrop={false} onClose={onClose} />)
      const dialog = screen.getByRole('dialog')
      pressBackdrop(dialog)
      expect(onClose).not.toHaveBeenCalled()
      fireEvent.keyDown(dialog, { key: 'Escape' })
      fireEvent.click(within(dialog).getByRole('button', { name: 'Close' }))
      expect(onClose).toHaveBeenCalledTimes(2)
    })
  })

  describe('when it must stay open', () => {
    it('ignores Escape, the cancel request and the backdrop, and disables the close button', () => {
      const onClose = vi.fn()
      render(<Modal title="Leaving" dismissible={false} onClose={onClose} />)
      const dialog = screen.getByRole('dialog')
      fireEvent.keyDown(dialog, { key: 'Escape' })
      fireEvent(dialog, new Event('cancel', { cancelable: true }))
      pressBackdrop(dialog)
      expect(onClose).not.toHaveBeenCalled()
      expect(within(dialog).getByRole('button', { name: 'Close' })).toBeDisabled()
    })

    it('shows the dialog again after a close the browser forces', () => {
      const onClose = vi.fn()
      render(<Modal title="Leaving" dismissible={false} onClose={onClose} />)
      const dialog = screen.getByRole('dialog') as HTMLDialogElement
      dialog.open = false
      fireEvent(dialog, new Event('close'))
      expect(dialog.open).toBe(true)
      expect(onClose).not.toHaveBeenCalled()
    })
  })

  describe('when it closes', () => {
    function Page({ withRef = false }: { withRef?: boolean }) {
      const [open, setOpen] = useState(false)
      const other = useRef<HTMLButtonElement>(null)
      return (
        <>
          <button type="button" onClick={() => setOpen(true)}>
            Open
          </button>
          <button type="button" ref={other}>
            Other
          </button>
          {open ? (
            <Modal
              title="Saved"
              onClose={() => setOpen(false)}
              returnFocusRef={withRef ? other : undefined}
            />
          ) : null}
        </>
      )
    }

    it('returns focus to the control that opened it', async () => {
      const user = userEvent.setup()
      render(<Page />)
      await user.click(screen.getByRole('button', { name: 'Open' }))
      await user.click(screen.getByRole('button', { name: 'Close' }))
      expect(screen.queryByRole('dialog')).toBeNull()
      expect(screen.getByRole('button', { name: 'Open' })).toHaveFocus()
    })

    it('returns focus to the element the caller names', async () => {
      const user = userEvent.setup()
      render(<Page withRef />)
      await user.click(screen.getByRole('button', { name: 'Open' }))
      await user.click(screen.getByRole('button', { name: 'Close' }))
      expect(screen.getByRole('button', { name: 'Other' })).toHaveFocus()
    })
  })

  describe('when the caller names the first control', () => {
    it('moves focus to it when the dialog opens', () => {
      function Confirm() {
        const cancel = useRef<HTMLButtonElement>(null)
        return (
          <Modal
            title="Delete?"
            onClose={() => {}}
            initialFocusRef={cancel}
            actions={
              <>
                <button type="button" ref={cancel}>
                  Cancel
                </button>
                <button type="button">Delete</button>
              </>
            }
          />
        )
      }
      render(<Confirm />)
      expect(screen.getByRole('button', { name: 'Cancel' })).toHaveFocus()
    })
  })

  describe('when it has parts', () => {
    it('shows the picture, the content, the checkbox and the actions in reading order', async () => {
      const onCheckedChange = vi.fn()
      const user = userEvent.setup()
      render(
        <Modal
          title="Follow this link?"
          description="It opens in your browser."
          image={<img src="/alert.png" alt="" data-testid="picture" />}
          checkbox={{ label: 'Always allow this domain', onCheckedChange }}
          actions={
            <>
              <button type="button">Cancel</button>
              <button type="button">Continue</button>
            </>
          }
          divider
          onClose={() => {}}
        >
          <a href="https://example.org/">https://example.org/</a>
        </Modal>
      )
      const dialog = screen.getByRole('dialog', { name: 'Follow this link?' })
      const order = [
        screen.getByTestId('picture'),
        within(dialog).getByRole('heading'),
        within(dialog).getByRole('link'),
        within(dialog).getByRole('checkbox', { name: 'Always allow this domain' }),
        within(dialog).getByRole('separator'),
        within(dialog).getByRole('button', { name: 'Cancel' }),
        within(dialog).getByRole('button', { name: 'Continue' })
      ]
      order.slice(1).forEach((node, index) => {
        expect(
          order[index]!.compareDocumentPosition(node) & Node.DOCUMENT_POSITION_FOLLOWING
        ).toBeTruthy()
      })
      await user.click(within(dialog).getByRole('checkbox'))
      expect(onCheckedChange).toHaveBeenCalledWith(true)
    })

    it('draws no line, checkbox or actions it was not given', () => {
      render(<Modal title="Saved" onClose={() => {}} />)
      const dialog = screen.getByRole('dialog')
      expect(within(dialog).queryByRole('separator')).toBeNull()
      expect(within(dialog).queryByRole('checkbox')).toBeNull()
      expect(within(dialog).getAllByRole('button')).toHaveLength(1)
    })
  })

  it('renders on the server as a closed dialog with its title', () => {
    const html = renderToString(<Modal title="Saved" description="Done." onClose={() => {}} />)
    expect(html).toContain('Saved')
    expect(html).not.toMatch(/<dialog[^>]* open/)
  })
})

describe('when the modal displays a gallery', () => {
  it('should hide the visible title and retain the accessible name', () => {
    render(<Modal layout="gallery" title="Photo at the plaza" onClose={vi.fn()} />)
    const gallery = screen.getByRole('dialog', { name: 'Photo at the plaza' })
    expect(gallery).toHaveAttribute('data-layout', 'gallery')
    expect(within(gallery).getByRole('heading')).toHaveAttribute('data-hidden')
  })
})

describe('when a caller handles keys', () => {
  let onDismiss: ReturnType<typeof vi.fn<() => void>>

  beforeEach(() => {
    onDismiss = vi.fn<() => void>()
  })

  it('should call the handler before dismissing on Escape', () => {
    const onKeyDown = vi.fn()
    render(<Modal title="Photo" onClose={onDismiss} onKeyDown={onKeyDown} />)

    fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' })

    expect(onKeyDown).toHaveBeenCalledOnce()
    expect(onDismiss).toHaveBeenCalledOnce()
    expect(onKeyDown.mock.invocationCallOrder[0]).toBeLessThan(
      onDismiss.mock.invocationCallOrder[0]!
    )
  })

  it('should let a caller consume Escape', () => {
    render(
      <Modal title="Photo" onClose={onDismiss} onKeyDown={(event) => event.preventDefault()} />
    )

    fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' })

    expect(onDismiss).not.toHaveBeenCalled()
  })
})

describe('when the layout is titled (the web modal with its title bar)', () => {
  it('puts the title and the close button in one bar, the description and children below it', async () => {
    const onClose = vi.fn()
    render(
      <Modal layout="titled" title="Buy MANA" description="Pay by card." onClose={onClose}>
        <p>Body</p>
      </Modal>
    )
    const dialog = screen.getByRole('dialog', { name: 'Buy MANA' })
    expect(dialog).toHaveAttribute('data-layout', 'titled')
    const heading = screen.getByRole('heading', { name: 'Buy MANA' })
    const close = screen.getByRole('button', { name: 'Close' })
    expect(heading.parentElement).toBe(close.parentElement)
    expect(close).toHaveAttribute('data-variant', 'thick')
    expect(heading).not.toHaveAttribute('data-hidden')
    expect(screen.getByText('Pay by card.').closest('[id]')).toBe(
      document.getElementById(dialog.getAttribute('aria-describedby') ?? '')
    )
    expect(screen.getByText('Body')).toBeInTheDocument()
    await userEvent.click(close)
    expect(onClose).toHaveBeenCalledTimes(1)
  })

  it('puts a subtitle under the title, inside the bar, and ignores it in the other layouts', () => {
    const view = render(
      <Modal
        layout="titled"
        title="Buy NAME"
        subtitle={<span>My Credits Balance: 9</span>}
        onClose={() => undefined}
      />
    )
    const heading = screen.getByRole('heading', { name: 'Buy NAME' })
    const line = screen.getByText('My Credits Balance: 9')
    expect(heading.parentElement).toBe(line.parentElement?.parentElement)
    expect(heading.parentElement?.parentElement).toBe(
      screen.getByRole('button', { name: 'Close' }).parentElement
    )
    view.rerender(
      <Modal title="Leave?" subtitle={<span>Not here</span>} onClose={() => undefined} />
    )
    expect(screen.queryByText('Not here')).toBeNull()
  })

  it('draws no subtitle line for a subtitle React renders as nothing, and keeps 0', () => {
    const titled = (subtitle: ReactNode) => (
      <Modal layout="titled" title="Buy NAME" subtitle={subtitle} onClose={() => undefined} />
    )
    const view = render(titled(false))
    const heading = screen.getByRole('heading', { name: 'Buy NAME' })
    const bar = screen.getByRole('button', { name: 'Close' }).parentElement
    // With nothing to show, the heading sits in the bar itself, as without the prop.
    expect(heading.parentElement).toBe(bar)
    for (const nothing of [true, '']) {
      view.rerender(titled(nothing))
      expect(screen.getByRole('heading', { name: 'Buy NAME' }).parentElement).toBe(
        screen.getByRole('button', { name: 'Close' }).parentElement
      )
    }
    view.rerender(titled(0))
    expect(screen.getByText('0')).toBeInTheDocument()
    expect(screen.getByRole('heading', { name: 'Buy NAME' }).parentElement).not.toBe(
      screen.getByRole('button', { name: 'Close' }).parentElement
    )
  })

  it('keeps the bar without a close button when the caller hides it', () => {
    render(
      <Modal layout="titled" title="Processing" closeButton={false} onClose={() => undefined} />
    )
    expect(screen.getByRole('heading', { name: 'Processing' })).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Close' })).toBeNull()
  })

  it('closes on a press on the backdrop unless the caller keeps it open', () => {
    const onClose = vi.fn()
    const view = render(<Modal layout="titled" title="Buy MANA" onClose={onClose} />)
    pressBackdrop(screen.getByRole('dialog'))
    expect(onClose).toHaveBeenCalledTimes(1)
    view.rerender(
      <Modal layout="titled" title="Buy MANA" closeOnBackdrop={false} onClose={onClose} />
    )
    pressBackdrop(screen.getByRole('dialog'))
    expect(onClose).toHaveBeenCalledTimes(1)
  })
})

describe('when the layout is purchase (the shop purchase modal)', () => {
  it('puts the icon, the title and the close button in one row, the subtitle under it, then the children and the actions', async () => {
    const onClose = vi.fn()
    render(
      <Modal
        layout="purchase"
        title="Purchase complete!"
        titleIcon={<svg data-testid="check" />}
        subtitle={<span>My Credits Balance: 150</span>}
        actions={<button type="button">My items</button>}
        onClose={onClose}
      >
        <p>Body</p>
      </Modal>
    )
    const dialog = screen.getByRole('dialog', { name: 'Purchase complete!' })
    expect(dialog).toHaveAttribute('data-layout', 'purchase')
    expect(dialog).toHaveAttribute('data-actions')
    const heading = screen.getByRole('heading', { name: 'Purchase complete!' })
    const close = screen.getByRole('button', { name: 'Close' })
    const icon = screen.getByTestId('check').parentElement!
    expect(icon).toHaveAttribute('aria-hidden', 'true')
    expect(heading.parentElement).toBe(close.parentElement)
    expect(icon.parentElement).toBe(heading.parentElement)
    expect(close).toHaveAttribute('data-variant', 'thick')
    const line = screen.getByText('My Credits Balance: 150')
    expect(line.parentElement?.previousElementSibling).toBe(heading.parentElement)
    const order = [
      heading,
      line,
      screen.getByText('Body'),
      screen.getByRole('button', { name: 'My items' })
    ]
    for (let i = 1; i < order.length; i++)
      expect(
        order[i - 1]!.compareDocumentPosition(order[i]!) & Node.DOCUMENT_POSITION_FOLLOWING
      ).toBeTruthy()
    await userEvent.click(close)
    expect(onClose).toHaveBeenCalledTimes(1)
  })

  it('marks a card without actions, draws no subtitle line for nothing and keeps 0', () => {
    const purchase = (subtitle: ReactNode) => (
      <Modal layout="purchase" title="Buy NAME" subtitle={subtitle} onClose={() => undefined}>
        <p>Completing transaction...</p>
      </Modal>
    )
    const view = render(purchase(false))
    const dialog = screen.getByRole('dialog', { name: 'Buy NAME' })
    expect(dialog).not.toHaveAttribute('data-actions')
    const header = screen.getByRole('heading', { name: 'Buy NAME' }).parentElement!.parentElement!
    expect(header.children).toHaveLength(1)
    view.rerender(purchase(''))
    expect(header.children).toHaveLength(1)
    view.rerender(purchase(0))
    expect(header.children).toHaveLength(2)
    expect(within(header).getByText('0')).toBeInTheDocument()
  })

  it('ignores a title icon in the other layouts', () => {
    render(
      <Modal
        layout="titled"
        title="Buy MANA"
        titleIcon={<svg data-testid="check" />}
        onClose={() => undefined}
      />
    )
    expect(screen.queryByTestId('check')).toBeNull()
  })
})

describe('when the browser lacks showModal', () => {
  beforeEach(() => {
    // @ts-expect-error an old browser has no showModal
    HTMLDialogElement.prototype.showModal = undefined
    render(
      <Modal title="Gallery" closeButton={false} onClose={vi.fn()}>
        <button type="button">First</button>
        <button type="button">Last</button>
      </Modal>
    )
  })

  it('should wrap Tab from the last control to the first', () => {
    const last = screen.getByRole('button', { name: 'Last' })
    last.focus()

    fireEvent.keyDown(last, { key: 'Tab' })

    expect(screen.getByRole('button', { name: 'First' })).toHaveFocus()
  })

  it('should wrap Shift+Tab from the first control to the last', () => {
    const first = screen.getByRole('button', { name: 'First' })
    first.focus()

    fireEvent.keyDown(first, { key: 'Tab', shiftKey: true })

    expect(screen.getByRole('button', { name: 'Last' })).toHaveFocus()
  })
})

describe('when the modal is a side drawer', () => {
  it('should draw the drawer layout with its visible title and the plain close button', () => {
    const onClose = vi.fn()
    render(
      <Modal layout="drawer" title="Filters" closeLabel="Close filters" onClose={onClose}>
        <p>Category</p>
      </Modal>
    )
    const drawer = screen.getByRole('dialog', { name: 'Filters' })
    expect(drawer).toHaveAttribute('data-layout', 'drawer')
    expect(within(drawer).getByRole('heading', { level: 2, name: 'Filters' })).not.toHaveAttribute(
      'data-hidden'
    )
    const close = within(drawer).getByRole('button', { name: 'Close filters' })
    expect(close).toHaveAttribute('data-variant', 'plain')
    fireEvent.click(close)
    expect(onClose).toHaveBeenCalledTimes(1)
  })

  it('should still hide its title when the caller asks', () => {
    render(<Modal layout="drawer" title="Filters" titleHidden onClose={vi.fn()} />)
    expect(screen.getByRole('heading', { name: 'Filters' })).toHaveAttribute('data-hidden')
  })

  it('should close on a press on the backdrop', () => {
    const onClose = vi.fn()
    render(<Modal layout="drawer" title="Filters" onClose={onClose} />)
    pressBackdrop(screen.getByRole('dialog'))
    expect(onClose).toHaveBeenCalledTimes(1)
  })
})

describe('when the modal shows an event or place detail', () => {
  it.each(['detail', 'scene'] as const)(
    'should draw the %s layout with a filled close button and the hidden title read before the cover',
    (layout) => {
      render(
        <Modal
          layout={layout}
          title="Genesis Plaza"
          image={<img src="cover.png" alt="" data-testid="cover" />}
          onClose={vi.fn()}
        >
          <p>What to expect</p>
        </Modal>
      )
      const dialog = screen.getByRole('dialog', { name: 'Genesis Plaza' })
      const heading = within(dialog).getByRole('heading', { level: 2, name: 'Genesis Plaza' })
      expect(dialog).toHaveAttribute('data-layout', layout)
      expect(dialog).not.toHaveAttribute('data-page')
      expect(heading).toHaveAttribute('data-hidden')
      expect(within(dialog).getByRole('button', { name: 'Close' })).toHaveAttribute(
        'data-variant',
        'filled'
      )
      const cover = within(dialog).getByTestId('cover')
      expect(heading.compareDocumentPosition(cover) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
      expect(within(dialog).getByText('What to expect')).toBeVisible()
    }
  )

  it('should keep a description the dialog is described by', () => {
    render(
      <Modal
        layout="detail"
        title="Genesis Plaza"
        description="By the Foundation"
        onClose={vi.fn()}
      />
    )
    expect(screen.getByRole('dialog')).toHaveAccessibleDescription('By the Foundation')
  })

  it("should draw the message layout without a layout attribute and with the design's thick close", () => {
    render(<Modal title="Saved" onClose={vi.fn()} />)
    const dialog = screen.getByRole('dialog', { name: 'Saved' })
    expect(dialog).not.toHaveAttribute('data-layout')
    expect(within(dialog).getByRole('button', { name: 'Close' })).toHaveAttribute(
      'data-variant',
      'thick'
    )
    expect(within(dialog).getByRole('heading', { name: 'Saved' })).not.toHaveAttribute(
      'data-hidden'
    )
  })

  it('should prefer explicit initial focus over the desktop cover title', () => {
    const nativeMatchMedia = window.matchMedia
    window.matchMedia = vi.fn((query: string) => ({
      matches: query === '(min-width: 768px)',
      media: query,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn()
    })) as unknown as typeof window.matchMedia

    function Confirm() {
      const cancel = useRef<HTMLButtonElement>(null)
      return (
        <Modal
          layout="detail"
          desktopDetailClose="cover"
          title="Delete?"
          onClose={vi.fn()}
          initialFocusRef={cancel}
          actions={
            <button type="button" ref={cancel}>
              Cancel
            </button>
          }
        />
      )
    }

    try {
      render(<Confirm />)
      expect(screen.getByRole('button', { name: 'Cancel' })).toHaveFocus()
    } finally {
      window.matchMedia = nativeMatchMedia
    }
  })
})

describe("when the modal is a page's own content", () => {
  const show = vi.fn(function (this: HTMLDialogElement) {
    this.open = true
  })
  const nativeShow = HTMLDialogElement.prototype.show
  const nativeMatchMedia = window.matchMedia
  let listeners: Array<() => void>
  let phone: boolean

  beforeEach(() => {
    show.mockClear()
    HTMLDialogElement.prototype.show = show
    listeners = []
    phone = false
    window.matchMedia = vi.fn((query: string) => ({
      get matches() {
        return phone
      },
      media: query,
      addEventListener: (_: string, listener: () => void) => listeners.push(listener),
      removeEventListener: (_: string, listener: () => void) => {
        listeners = listeners.filter((l) => l !== listener)
      }
    })) as unknown as typeof window.matchMedia
  })

  afterEach(() => {
    HTMLDialogElement.prototype.show = nativeShow
    window.matchMedia = nativeMatchMedia
    document.documentElement.style.overflow = ''
  })

  const page = () => <Modal layout="scene" pageContent title="Genesis Plaza" onClose={vi.fn()} />

  it('should render on the server shown, its title the page heading', () => {
    const html = renderToString(page())
    expect(html).toMatch(/<dialog[^>]* open=""/)
    expect(html).toMatch(/<h1[^>]*>Genesis Plaza<\/h1>/)
  })

  it('should reopen it as a modal dialog above a phone, locking the page scroll', () => {
    render(page())
    expect(close).toHaveBeenCalledTimes(1)
    expect(showModal).toHaveBeenCalledTimes(1)
    expect(show).not.toHaveBeenCalled()
    expect(document.documentElement.style.overflow).toBe('hidden')
    expect(screen.getByRole('heading', { level: 1, name: 'Genesis Plaza' })).toBeInTheDocument()
  })

  it('should keep it in the page on a phone, without a modal or a scroll lock', () => {
    phone = true
    render(page())
    expect(showModal).not.toHaveBeenCalled()
    expect(close).not.toHaveBeenCalled()
    expect(document.documentElement.style.overflow).toBe('')
    expect(screen.getByRole('dialog', { name: 'Genesis Plaza' })).toHaveAttribute('open')
  })

  it('should move between the page and the top layer when the width crosses a phone', () => {
    render(page())
    phone = true
    act(() => listeners.forEach((listener) => listener()))
    expect(close).toHaveBeenCalledTimes(2)
    expect(show).toHaveBeenCalledTimes(1)
    expect(document.documentElement.style.overflow).toBe('')
    phone = false
    act(() => listeners.forEach((listener) => listener()))
    expect(showModal).toHaveBeenCalledTimes(2)
    expect(document.documentElement.style.overflow).toBe('hidden')
  })

  it('should ignore the late close event of its own reopening, so the page does not close', async () => {
    const onClose = vi.fn()
    render(<Modal layout="scene" pageContent title="Genesis Plaza" onClose={onClose} />)
    const dialog = screen.getByRole('dialog', { name: 'Genesis Plaza' })
    // A browser queues `close` after close(); by then the effect has shown the dialog again.
    await act(async () => {
      dialog.dispatchEvent(new Event('close'))
    })
    expect(dialog).toHaveAttribute('open')
    expect(onClose).not.toHaveBeenCalled()
  })

  it('should hydrate over its server-rendered open dialog and reopen it modal', async () => {
    const onClose = vi.fn()
    const container = document.createElement('div')
    container.innerHTML = renderToString(
      <Modal layout="scene" pageContent title="Genesis Plaza" onClose={onClose} />
    )
    document.body.append(container)
    const errors = vi.spyOn(console, 'error').mockImplementation(() => {})
    const root = await act(async () =>
      hydrateRoot(
        container,
        <Modal layout="scene" pageContent title="Genesis Plaza" onClose={onClose} />
      )
    )
    expect(errors).not.toHaveBeenCalled()
    expect(close).toHaveBeenCalledTimes(1)
    expect(showModal).toHaveBeenCalledTimes(1)
    expect(container.querySelector('dialog')).toHaveAttribute('open')
    expect(onClose).not.toHaveBeenCalled()
    act(() => root.unmount())
    container.remove()
    errors.mockRestore()
  })

  it('should stop listening to the width once it is removed', () => {
    const { unmount } = render(page())
    expect(listeners).toHaveLength(1)
    unmount()
    expect(listeners).toHaveLength(0)
  })

  it('should open as a modal dialog where the browser cannot match media', () => {
    // @ts-expect-error an old browser has no matchMedia
    window.matchMedia = undefined
    render(page())
    expect(showModal).toHaveBeenCalledTimes(1)
  })

  it('should render the canonical detail open with its page heading before hydration', () => {
    const html = renderToString(
      <Modal layout="detail" pageContent title="Genesis Plaza" onClose={vi.fn()} />
    )
    expect(html).toMatch(/<dialog[^>]* open/)
    expect(html).toMatch(/<h1[^>]*>Genesis Plaza<\/h1>/)
  })
  it('should promote a canonical detail to a native modal on a phone', () => {
    phone = true
    const onClose = vi.fn()
    render(
      <Modal
        layout="detail"
        pageContent
        mobileBackLabel="Back to Places"
        title="Genesis Plaza"
        onClose={onClose}
      />
    )
    expect(showModal).toHaveBeenCalledTimes(1)
    expect(show).not.toHaveBeenCalled()
    fireEvent.click(screen.getByRole('button', { name: 'Back to Places' }))
    expect(onClose).toHaveBeenCalledOnce()
  })

  it('should leave an ordinary detail closed in the server document', () => {
    const html = renderToString(<Modal layout="detail" title="Party" onClose={vi.fn()} />)
    expect(html).not.toMatch(/<dialog[^>]* open/)
    expect(html).toMatch(/<h2[^>]*>Party<\/h2>/)
  })

  describe('variant', () => {
    it.each(['web', 'explorer'] as const)(
      'marks a message card %s, keeping its name, description and actions',
      (variant) => {
        render(
          <Modal
            title="Unable to connect"
            description="Check your connection."
            variant={variant}
            closeButton={false}
            actions={<button type="button">Retry</button>}
            onClose={() => {}}
          />
        )
        const dialog = screen.getByRole('dialog', { name: 'Unable to connect' })
        expect(dialog).toHaveAttribute('data-variant', variant)
        expect(dialog).toHaveAccessibleDescription('Check your connection.')
        expect(within(dialog).getByRole('button', { name: 'Retry' })).toBeInTheDocument()
        expect(within(dialog).queryByRole('button', { name: 'Close' })).toBeNull()
      }
    )

    it('leaves the default message card unmarked', () => {
      render(<Modal title="Leave?" onClose={() => {}} />)
      expect(screen.getByRole('dialog', { name: 'Leave?' })).not.toHaveAttribute('data-variant')
    })

    it('ignores the variant outside the message layout', () => {
      render(<Modal title="Buy MANA" layout="titled" variant="web" onClose={() => {}} />)
      const dialog = screen.getByRole('dialog', { name: 'Buy MANA' })
      expect(dialog).toHaveAttribute('data-layout', 'titled')
      expect(dialog).not.toHaveAttribute('data-variant')
    })
  })
})

describe('when the layout is bare (the Play host shell dialog)', () => {
  it('draws only its children, the title out of view still naming the dialog', () => {
    render(
      <Modal layout="bare" title="Buy Credits" onClose={() => {}}>
        <div data-testid="panel">
          <button type="button">Close</button>
        </div>
      </Modal>
    )
    const dialog = screen.getByRole('dialog', { name: 'Buy Credits' })
    expect(dialog).toHaveAttribute('data-layout', 'bare')
    expect(screen.getByRole('heading', { name: 'Buy Credits' })).toHaveAttribute('data-hidden')
    // No close button, description or action row of its own: the panel is the only content.
    expect(within(dialog).getAllByRole('button')).toHaveLength(1)
    expect(dialog).not.toHaveAttribute('aria-describedby')
    expect(screen.getByTestId('panel')).toBeInTheDocument()
  })

  it('keeps the dismissal rules: Escape closes only while dismissible, the backdrop only when allowed', () => {
    const onClose = vi.fn()
    const { rerender } = render(
      <Modal
        layout="bare"
        title="Purchase"
        onClose={onClose}
        dismissible={false}
        closeOnBackdrop={false}
      >
        <button type="button">Cancel</button>
      </Modal>
    )
    const dialog = screen.getByRole('dialog', { name: 'Purchase' })
    fireEvent.keyDown(dialog, { key: 'Escape' })
    pressBackdrop(dialog)
    expect(onClose).not.toHaveBeenCalled()
    rerender(
      <Modal layout="bare" title="Purchase" onClose={onClose} closeOnBackdrop={false}>
        <button type="button">Cancel</button>
      </Modal>
    )
    pressBackdrop(dialog)
    expect(onClose).not.toHaveBeenCalled()
    fireEvent.keyDown(dialog, { key: 'Escape' })
    expect(onClose).toHaveBeenCalledOnce()
  })

  it('declares its fade-in only for readers who allow motion', () => {
    const css = readFileSync(join(process.cwd(), 'components/Modal/Modal.module.css'), 'utf8')
    const motion = css.slice(css.indexOf('@media (prefers-reduced-motion: no-preference)'))
    const block = motion.slice(0, motion.indexOf('\n  }\n') + 4)
    expect(block).toMatch(
      /\.root\[data-layout='bare'\]\[open\] \{\s*transition: opacity 150ms ease-out;/
    )
    expect(block).toMatch(
      /@starting-style \{\s*\.root\[data-layout='bare'\]\[open\] \{\s*opacity: 0;/
    )
    // Outside that query nothing animates it, so reduced motion opens it at once.
    const rest = css.replace(block, '')
    expect(rest).not.toMatch(/data-layout='bare'\][^{]*\{[^}]*(transition|animation)/)
  })
})

describe('when the first focus is quiet', () => {
  let focus: ReturnType<typeof vi.spyOn>
  beforeEach(() => {
    focus = vi.spyOn(HTMLElement.prototype, 'focus')
  })
  afterEach(() => {
    focus.mockRestore()
  })

  it('focuses the named control without a ring as the dialog opens', () => {
    function Confirm() {
      const cancel = useRef<HTMLButtonElement>(null)
      return (
        <Modal layout="bare" title="Donate" onClose={() => {}} initialFocusRef={cancel} quietFocus>
          <button type="button">Amount</button>
          <button type="button" ref={cancel}>
            Cancel
          </button>
        </Modal>
      )
    }
    render(<Confirm />)
    const cancel = screen.getByRole('button', { name: 'Cancel' })
    expect(cancel).toHaveFocus()
    expect(focus.mock.contexts.at(-1)).toBe(cancel)
    expect(focus.mock.calls.at(-1)).toEqual([{ focusVisible: false }])
  })

  it('takes again, without a ring, the control the browser focused as it showed the dialog', () => {
    // A real showModal focuses the first control; this stub does the same.
    showModal.mockImplementationOnce(function (this: HTMLDialogElement) {
      this.open = true
      this.querySelector('button')?.focus()
    })
    render(
      <Modal layout="bare" title="Send Gift" onClose={() => {}} quietFocus>
        <button type="button">Close</button>
      </Modal>
    )
    const close = screen.getByRole('button', { name: 'Close' })
    expect(close).toHaveFocus()
    expect(focus.mock.calls.at(-1)).toEqual([{ focusVisible: false }])
  })

  it('does not reopen when quietFocus changes while it is open', () => {
    const { rerender } = render(
      <Modal layout="bare" title="Donate" onClose={() => {}} quietFocus>
        <button type="button">Close</button>
      </Modal>
    )
    rerender(
      <Modal layout="bare" title="Donate" onClose={() => {}}>
        <button type="button">Close</button>
      </Modal>
    )
    expect(showModal).toHaveBeenCalledOnce()
    expect(close).not.toHaveBeenCalled()
  })

  it('leaves the focus as it is when nothing inside has it', () => {
    render(
      <Modal layout="bare" title="Empty" onClose={() => {}} quietFocus>
        <p>Nothing to press</p>
      </Modal>
    )
    expect(focus).not.toHaveBeenCalled()
  })

  it('rings the named control as usual without quietFocus', () => {
    function Confirm() {
      const cancel = useRef<HTMLButtonElement>(null)
      return (
        <Modal title="Delete?" onClose={() => {}} initialFocusRef={cancel}>
          <button type="button" ref={cancel}>
            Cancel
          </button>
        </Modal>
      )
    }
    render(<Confirm />)
    expect(focus.mock.calls.at(-1)).toEqual([])
  })
})
