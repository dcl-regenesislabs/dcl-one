import '@testing-library/jest-dom/vitest'
import { fireEvent, render, screen } from '@testing-library/react'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, it, vi } from 'vitest'
import { InsideModalProvider, ModalPortalContext } from '../Tooltip/ModalPortalContext'
import { ModalActions, ModalBackdrop, ModalCard, ModalShell, ModalTitle } from './ModalCard'

describe('ModalCard', () => {
  it('should be a named modal dialog of the given width that keeps a click from its host', () => {
    const onHostClick = vi.fn()
    render(
      <div onClick={onHostClick}>
        <ModalCard ariaLabel="Leave" width={500} className="mine">
          body
        </ModalCard>
      </div>
    )
    const card = screen.getByRole('dialog', { name: 'Leave' })
    expect(card).toHaveAttribute('aria-modal', 'true')
    expect(card.style.width).toBe('500px')
    expect(card).toHaveClass('mine')
    fireEvent.click(card)
    expect(onHostClick).not.toHaveBeenCalled()
  })

  it('should default to 420px and take another role and a non-modal state', () => {
    render(
      <ModalCard ariaLabel="Crash" role="alertdialog" modal={false}>
        body
      </ModalCard>
    )
    const card = screen.getByRole('alertdialog', { name: 'Crash' })
    expect(card.style.width).toBe('420px')
    expect(card).toHaveAttribute('aria-modal', 'false')
  })
})

describe('when a ModalCard has the explorer look', () => {
  it('should size itself from its stylesheet, not the HUD card width', () => {
    render(
      <ModalCard look="explorer" ariaLabel="Leave this scene?">
        body
      </ModalCard>
    )
    const card = screen.getByRole('dialog', { name: 'Leave this scene?' })
    expect(card).toHaveAttribute('data-look', 'explorer')
    expect(card.style.width).toBe('')
  })

  it('should still take a width the caller gives', () => {
    render(
      <ModalCard look="explorer" width={720} ariaLabel="Wide">
        body
      </ModalCard>
    )
    expect(screen.getByRole('dialog', { name: 'Wide' }).style.width).toBe('720px')
  })

  it('should leave the HUD look as it was', () => {
    render(<ModalCard ariaLabel="Plain">body</ModalCard>)
    expect(screen.getByRole('dialog', { name: 'Plain' })).not.toHaveAttribute('data-look')
  })
})

describe('when a ModalCard is inside the shared Modal', () => {
  it('should be a named group, the shared dialog being the modal one', () => {
    render(
      <InsideModalProvider value>
        <ModalCard ariaLabel="Send Gift to Alice">body</ModalCard>
      </InsideModalProvider>
    )
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument()
    expect(screen.getByRole('group', { name: 'Send Gift to Alice' })).not.toHaveAttribute('aria-modal')
  })

  it('should keep an alert dialog an alert dialog, without aria-modal', () => {
    render(
      <InsideModalProvider value>
        <ModalCard ariaLabel="Something Went Wrong" role="alertdialog">
          body
        </ModalCard>
      </InsideModalProvider>
    )
    expect(screen.getByRole('alertdialog', { name: 'Something Went Wrong' })).not.toHaveAttribute(
      'aria-modal'
    )
  })
})

describe('when a ModalCard is inside an overlay layer other than Modal', () => {
  it('should stay a modal dialog, the layer having no dialog of its own', () => {
    render(
      <ModalPortalContext.Provider value={{ portal: null, register: () => () => {} }}>
        <ModalCard ariaLabel="Plain">body</ModalCard>
      </ModalPortalContext.Provider>
    )
    expect(screen.getByRole('dialog', { name: 'Plain' })).toHaveAttribute('aria-modal', 'true')
  })
})

describe('ModalTitle', () => {
  it('should draw the title and subtitle with no buttons when it has no handlers', () => {
    render(<ModalTitle title="Report" subtitle="Tell us more" />)
    expect(screen.getByRole('banner')).toHaveTextContent('ReportTell us more')
    expect(screen.queryByRole('button')).not.toBeInTheDocument()
  })

  it('should run the close and back handlers from their named buttons', () => {
    const onClose = vi.fn()
    const onBack = vi.fn()
    render(<ModalTitle title="Report" onClose={onClose} onBack={onBack} closeLabel="Dismiss" backLabel="Previous" />)
    fireEvent.click(screen.getByRole('button', { name: 'Dismiss' }))
    fireEvent.click(screen.getByRole('button', { name: 'Previous' }))
    expect(onClose).toHaveBeenCalledTimes(1)
    expect(onBack).toHaveBeenCalledTimes(1)
  })

  it("should close with the design's thick cross", () => {
    render(<ModalTitle title="Report" onClose={() => {}} />)
    expect(screen.getByRole('button', { name: 'Close' })).toHaveAttribute('data-variant', 'thick')
  })

  it('should hide its icon from assistive technology', () => {
    render(<ModalTitle title="Report" icon={<i data-testid="glyph" />} />)
    expect(screen.getByTestId('glyph').parentElement).toHaveAttribute('aria-hidden', 'true')
  })
})

describe('ModalActions', () => {
  it('should give each action a column of its own when equal, through a fragment too', () => {
    const { container } = render(
      <ModalActions equal>
        <>
          <button>Cancel</button>
          {null}
          <button>Confirm</button>
        </>
      </ModalActions>
    )
    const columns = [...container.firstElementChild!.children]
    expect(columns.map((column) => column.textContent)).toEqual(['Cancel', 'Confirm'])
    expect(columns.every((column) => column.tagName === 'DIV')).toBe(true)
  })

  it('should group the actions beside a lead note in a row, and not in a column', () => {
    const { container, rerender } = render(
      <ModalActions lead="Reviewed within a day.">
        <button>OK</button>
      </ModalActions>
    )
    const [lead, group] = [...container.firstElementChild!.children]
    expect(lead).toHaveTextContent('Reviewed within a day.')
    expect(group).toContainElement(screen.getByRole('button', { name: 'OK' }))
    rerender(
      <ModalActions lead="Reviewed within a day." direction="column">
        <button>OK</button>
      </ModalActions>
    )
    expect(screen.getByRole('button', { name: 'OK' }).parentElement).toBe(container.firstElementChild)
  })

  it('should justify its actions only for an alignment other than stretch', () => {
    const { container, rerender } = render(
      <ModalActions>
        <button>OK</button>
      </ModalActions>
    )
    expect((container.firstElementChild as HTMLElement).style.justifyContent).toBe('')
    rerender(
      <ModalActions align="between">
        <button>OK</button>
      </ModalActions>
    )
    expect((container.firstElementChild as HTMLElement).style.justifyContent).toBe('space-between')
  })
})

describe('ModalShell', () => {
  it('should lay out a header, a body and a footer in a card of its size', () => {
    const onClose = vi.fn()
    render(
      <ModalShell title="Leave?" ariaLabel="Leave?" size="md" onClose={onClose} actions={<button>Leave</button>}>
        You can join again.
      </ModalShell>
    )
    const card = screen.getByRole('dialog', { name: 'Leave?' })
    expect(card.style.width).toBe('540px')
    expect(card).toHaveTextContent('Leave?You can join again.Leave')
    fireEvent.click(screen.getByRole('button', { name: 'Close' }))
    expect(onClose).toHaveBeenCalledTimes(1)
  })

  it('should prefer an explicit width, and fall back to the small size for an unknown one', () => {
    const { rerender } = render(
      <ModalShell ariaLabel="A" width={333} size="xl">
        body
      </ModalShell>
    )
    expect(screen.getByRole('dialog', { name: 'A' }).style.width).toBe('333px')
    rerender(
      <ModalShell ariaLabel="A" size={'huge' as 'sm'}>
        body
      </ModalShell>
    )
    expect(screen.getByRole('dialog', { name: 'A' }).style.width).toBe('420px')
  })

  it('should draw no header without a title, and no close button when it is turned off', () => {
    const { rerender } = render(
      <ModalShell ariaLabel="A" onClose={() => {}}>
        body
      </ModalShell>
    )
    expect(screen.queryByRole('banner')).not.toBeInTheDocument()
    rerender(
      <ModalShell ariaLabel="A" title="Title" onClose={() => {}} closeButton={false}>
        body
      </ModalShell>
    )
    expect(screen.getByRole('banner')).toHaveTextContent('Title')
    expect(screen.queryByRole('button', { name: 'Close' })).not.toBeInTheDocument()
  })

  it("should use the caller's header in place of the title, and its children with no body wrapper when bodyless", () => {
    render(
      <ModalShell ariaLabel="A" title="Ignored" header={<h2>Custom</h2>} bodyless>
        <p data-testid="body">body</p>
      </ModalShell>
    )
    const card = screen.getByRole('dialog', { name: 'A' })
    expect(screen.getByRole('heading', { name: 'Custom' })).toBeInTheDocument()
    expect(card).not.toHaveTextContent('Ignored')
    expect(screen.getByTestId('body').parentElement).toBe(card)
  })
})

describe('ModalBackdrop', () => {
  it('should draw the dim scrim by default, with its content in the layer that scales in', () => {
    render(
      <ModalBackdrop data-testid="backdrop">
        <p>content</p>
      </ModalBackdrop>
    )
    const backdrop = screen.getByTestId('backdrop')
    expect(backdrop).toHaveAttribute('data-tone', 'dim')
    expect(backdrop).not.toHaveAttribute('data-fixed')
    expect(screen.getByText('content').parentElement?.parentElement).toBe(backdrop)
  })

  it('should take the deep tone and the fixed size', () => {
    render(
      <ModalBackdrop data-testid="backdrop" tone="deep" fixed>
        content
      </ModalBackdrop>
    )
    const backdrop = screen.getByTestId('backdrop')
    expect(backdrop).toHaveAttribute('data-tone', 'deep')
    expect(backdrop).toHaveAttribute('data-fixed', 'true')
  })

  it('should draw no scrim when clear: its content sits on it directly, and fixed does nothing', () => {
    render(
      <ModalBackdrop data-testid="backdrop" tone="clear" fixed>
        <p>content</p>
      </ModalBackdrop>
    )
    const backdrop = screen.getByTestId('backdrop')
    expect(backdrop).not.toHaveAttribute('data-tone')
    expect(backdrop).not.toHaveAttribute('data-fixed')
    expect(screen.getByText('content').parentElement).toBe(backdrop)
  })

  it("should pass its host's ref, class, focus and press handling to the layer", () => {
    const onClick = vi.fn()
    const ref = { current: null as HTMLDivElement | null }
    render(
      <ModalBackdrop data-testid="backdrop" ref={ref} className="mine" tabIndex={-1} onClick={onClick}>
        <ModalCard ariaLabel="Leave">body</ModalCard>
      </ModalBackdrop>
    )
    const backdrop = screen.getByTestId('backdrop')
    expect(ref.current).toBe(backdrop)
    expect(backdrop).toHaveClass('backdrop', 'mine')
    expect(backdrop).toHaveAttribute('tabindex', '-1')
    backdrop.focus()
    expect(backdrop).toHaveFocus()
    fireEvent.click(screen.getByRole('dialog', { name: 'Leave' }))
    expect(onClick).not.toHaveBeenCalled()
    fireEvent.click(backdrop)
    expect(onClick).toHaveBeenCalledTimes(1)
  })

  it('should draw an empty layer with no content and no class, and leave a press on it to its host', () => {
    const onHostClick = vi.fn()
    render(
      <div onClick={onHostClick}>
        <ModalBackdrop data-testid="backdrop" />
      </div>
    )
    const backdrop = screen.getByTestId('backdrop')
    expect(backdrop.className).toBe('backdrop')
    expect(backdrop).not.toHaveAttribute('tabindex')
    expect(backdrop.firstElementChild).toBeEmptyDOMElement()
    fireEvent.click(backdrop)
    expect(onHostClick).toHaveBeenCalledTimes(1)
  })

  it('should draw long content whole, in the layer that scales in', () => {
    const long = 'A very long line of text. '.repeat(200)
    render(<ModalBackdrop data-testid="backdrop">{long}</ModalBackdrop>)
    const backdrop = screen.getByTestId('backdrop')
    expect(backdrop.children).toHaveLength(1)
    expect(backdrop.firstElementChild).toHaveTextContent(long.trim())
  })
})

describe('the ModalCard surface', () => {
  const sheet = readFileSync(join(__dirname, 'ModalCard.module.css'), 'utf8')
  const card = /\n {2}\.card \{([^}]*)\}/.exec(sheet)?.[1] ?? ''

  it("should be the Explorer modal's glow on Brand/Purple Dark for every look, with 24px corners", () => {
    expect(card).toMatch(/radial-gradient\(\s*62% 45% at 92% -12%/)
    expect(card).toMatch(/radial-gradient\(\s*85% 30% at 50% 112%/)
    expect(card).toContain('var(--dcl-bg-surface-brand)')
    expect(card).toContain('border-radius: var(--dcl-radius-xl)')
    expect(card).not.toContain('linear-gradient')
  })
})
