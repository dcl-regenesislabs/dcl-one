import '@testing-library/jest-dom/vitest'
import { act, fireEvent, render, screen } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { KebabMenu } from './KebabMenu'

describe('KebabMenu', () => {
  it('is a button named by its label that opens its menu, and closes it on a second press', () => {
    const onClosed = vi.fn()
    render(<KebabMenu label="Options" items={() => [{ label: 'View profile' }]} onClosed={onClosed} />)
    const button = screen.getByRole('button', { name: 'Options' })
    expect(button).toHaveAttribute('aria-expanded', 'false')
    expect(screen.queryByRole('menu')).toBeNull()
    fireEvent.click(button)
    expect(button).toHaveAttribute('aria-expanded', 'true')
    expect(screen.getByRole('menuitem', { name: 'View profile' })).toBeInTheDocument()
    fireEvent.click(button)
    expect(screen.queryByRole('menu')).toBeNull()
    expect(onClosed).toHaveBeenCalledTimes(1)
  })

  it('hands each entry a closer', () => {
    const run = vi.fn()
    const onClosed = vi.fn()
    render(
      <KebabMenu
        label="Options"
        onClosed={onClosed}
        items={(close) => [
          {
            label: 'Leave',
            onClick: () => {
              close()
              run()
            }
          }
        ]}
      />
    )
    fireEvent.click(screen.getByRole('button', { name: 'Options' }))
    fireEvent.click(screen.getByRole('menuitem', { name: 'Leave' }))
    expect(run).toHaveBeenCalledTimes(1)
    expect(onClosed).toHaveBeenCalledTimes(1)
    expect(screen.queryByRole('menu')).toBeNull()
  })

  it('closes on a press outside and stays open on a press inside', () => {
    render(
      <>
        <KebabMenu label="Options" items={() => [{ label: 'View profile' }]} />
        <p>outside</p>
      </>
    )
    fireEvent.click(screen.getByRole('button', { name: 'Options' }))
    fireEvent.pointerDown(screen.getByRole('menuitem', { name: 'View profile' }))
    expect(screen.getByRole('menu')).toBeInTheDocument()
    fireEvent.pointerDown(screen.getByText('outside'))
    expect(screen.queryByRole('menu')).toBeNull()
  })

  it("closes from the host's closer and runs its cleanup once", () => {
    const off = vi.fn()
    let closer: (() => void) | undefined
    const whileOpen = vi.fn((close: () => void) => {
      closer = close
      return off
    })
    const onClosed = vi.fn()
    render(<KebabMenu label="Options" items={() => [{ label: 'A' }]} whileOpen={whileOpen} onClosed={onClosed} />)
    expect(whileOpen).not.toHaveBeenCalled()
    fireEvent.click(screen.getByRole('button', { name: 'Options' }))
    expect(whileOpen).toHaveBeenCalledTimes(1)
    act(() => closer?.())
    expect(screen.queryByRole('menu')).toBeNull()
    expect(off).toHaveBeenCalledTimes(1)
    expect(onClosed).toHaveBeenCalledTimes(1)
  })

  it('draws smaller dots in the small size', () => {
    const view = render(<KebabMenu label="Options" items={() => []} />)
    expect(view.container.querySelector('svg')).toHaveAttribute('width', '18')
    view.rerender(<KebabMenu label="Options" size="sm" items={() => []} />)
    expect(view.container.querySelector('svg')).toHaveAttribute('width', '16')
  })

  it('opens from the keyboard on its first row with Down and its last with Up', () => {
    render(<KebabMenu label="Options" items={() => [{ label: 'First' }, { label: 'Off', disabled: true }, { label: 'Last' }]} />)
    const button = screen.getByRole('button', { name: 'Options' })
    fireEvent.keyDown(button, { key: 'ArrowDown' })
    expect(screen.getByRole('menu', { name: 'Options' })).toBeInTheDocument()
    expect(document.activeElement).toBe(screen.getByRole('menuitem', { name: 'First' }))
    fireEvent.click(button)
    fireEvent.keyDown(button, { key: 'ArrowUp' })
    expect(document.activeElement).toBe(screen.getByRole('menuitem', { name: 'Last' }))
  })

  it('without a host cancel, closes on Escape with the focus back on its button, and on Tab', () => {
    render(<KebabMenu label="Options" items={() => [{ label: 'A' }]} />)
    const button = screen.getByRole('button', { name: 'Options' })
    const outer = vi.fn()
    document.addEventListener('keydown', outer)
    fireEvent.keyDown(button, { key: 'ArrowDown' })
    fireEvent.keyDown(screen.getByRole('menuitem', { name: 'A' }), { key: 'Escape' })
    document.removeEventListener('keydown', outer)
    expect(screen.queryByRole('menu')).toBeNull()
    expect(document.activeElement).toBe(button)
    expect(outer).not.toHaveBeenCalled()
    fireEvent.keyDown(button, { key: 'ArrowDown' })
    fireEvent.keyDown(screen.getByRole('menuitem', { name: 'A' }), { key: 'Tab' })
    expect(screen.queryByRole('menu')).toBeNull()
  })

  it("with a host cancel, leaves Escape and Tab to the host", () => {
    render(<KebabMenu label="Options" items={() => [{ label: 'A' }]} whileOpen={() => () => undefined} />)
    fireEvent.click(screen.getByRole('button', { name: 'Options' }))
    fireEvent.keyDown(screen.getByRole('menuitem', { name: 'A' }), { key: 'Escape' })
    fireEvent.keyDown(screen.getByRole('menuitem', { name: 'A' }), { key: 'Tab' })
    expect(screen.getByRole('menu')).toBeInTheDocument()
  })

  it('draws the caller trigger with the props that open and name the menu', () => {
    render(
      <KebabMenu
        label="Share"
        items={() => [{ label: 'Copy link' }]}
        trigger={(props, open) => (
          <button type="button" {...props} data-open={open}>
            Share
          </button>
        )}
      />
    )
    const button = screen.getByRole('button', { name: 'Share' })
    expect(button).toHaveAttribute('aria-haspopup', 'menu')
    expect(button.querySelector('svg')).toBeNull()
    fireEvent.click(button)
    expect(button).toHaveAttribute('aria-expanded', 'true')
    expect(button).toHaveAttribute('data-open', 'true')
    expect(screen.getByRole('menuitem', { name: 'Copy link' })).toBeInTheDocument()
  })

  it('moves the focus to its first row on a pointer press without a host cancel, and leaves it on the button with one', () => {
    const view = render(<KebabMenu label="Options" items={() => [{ label: 'Off', disabled: true }, { label: 'First' }]} />)
    fireEvent.click(screen.getByRole('button', { name: 'Options' }), { detail: 1 })
    expect(document.activeElement).toBe(screen.getByRole('menuitem', { name: 'First' }))
    view.unmount()
    render(<KebabMenu label="Hosted" items={() => [{ label: 'First' }]} whileOpen={() => () => undefined} />)
    const hosted = screen.getByRole('button', { name: 'Hosted' })
    hosted.focus()
    fireEvent.click(hosted, { detail: 1 })
    expect(screen.getByRole('menu')).toBeInTheDocument()
    expect(document.activeElement).toBe(hosted)
  })

  it('scrolls the row it focuses into view only in a page menu, not in a host menu', () => {
    const focus = vi.spyOn(HTMLElement.prototype, 'focus')
    try {
      const view = render(<KebabMenu label="Options" items={() => [{ label: 'A' }]} />)
      fireEvent.keyDown(screen.getByRole('button', { name: 'Options' }), { key: 'ArrowDown' })
      expect(focus).toHaveBeenLastCalledWith({ preventScroll: false })
      view.unmount()
      render(<KebabMenu label="Hosted" items={() => [{ label: 'A' }]} whileOpen={() => () => undefined} />)
      fireEvent.click(screen.getByRole('button', { name: 'Hosted' }))
      expect(focus).toHaveBeenLastCalledWith({ preventScroll: true })
    } finally {
      focus.mockRestore()
    }
  })

  it('without a host cancel and with no enabled row, closes on Escape and Tab from its button', () => {
    render(<KebabMenu label="Options" items={() => [{ label: 'Off', disabled: true }]} />)
    const button = screen.getByRole('button', { name: 'Options' })
    button.focus()
    fireEvent.click(button, { detail: 1 })
    expect(document.activeElement).toBe(button)
    fireEvent.keyDown(button, { key: 'Escape' })
    expect(screen.queryByRole('menu')).toBeNull()
    fireEvent.click(button, { detail: 1 })
    fireEvent.keyDown(button, { key: 'Tab' })
    expect(screen.queryByRole('menu')).toBeNull()
  })

  it('without a host cancel, stops Shift+Tab from its menu on its button', () => {
    render(<KebabMenu label="Options" items={() => [{ label: 'A' }]} />)
    const button = screen.getByRole('button', { name: 'Options' })
    fireEvent.keyDown(button, { key: 'ArrowDown' })
    const moved = fireEvent.keyDown(screen.getByRole('menuitem', { name: 'A' }), { key: 'Tab', shiftKey: true })
    expect(moved).toBe(false)
    expect(screen.queryByRole('menu')).toBeNull()
    expect(document.activeElement).toBe(button)
  })

  it('with a host cancel, leaves the arrow keys on its closed button to the host', () => {
    render(<KebabMenu label="Options" items={() => [{ label: 'A' }]} whileOpen={() => () => undefined} />)
    const outer = vi.fn()
    document.addEventListener('keydown', outer)
    fireEvent.keyDown(screen.getByRole('button', { name: 'Options' }), { key: 'ArrowDown' })
    fireEvent.keyDown(screen.getByRole('button', { name: 'Options' }), { key: 'ArrowUp' })
    document.removeEventListener('keydown', outer)
    expect(screen.queryByRole('menu')).toBeNull()
    expect(outer).toHaveBeenCalledTimes(2)
    expect(outer.mock.calls.every(([event]) => !(event as KeyboardEvent).defaultPrevented)).toBe(true)
  })

  it("moves the menu right by what it would cross of the viewport's left edge, and not at all with room", () => {
    let left = -40
    const rect = vi
      .spyOn(HTMLElement.prototype, 'getBoundingClientRect')
      .mockImplementation(() => ({ left, width: 200 }) as DOMRect)
    try {
      const view = render(<KebabMenu label="Options" items={() => [{ label: 'A' }]} />)
      const button = screen.getByRole('button', { name: 'Options' })
      fireEvent.click(button)
      const surface = () => screen.getByRole('menu').parentElement as HTMLElement
      expect(surface().style.getPropertyValue('--menu-shift')).toBe('56px')
      fireEvent.click(button)
      left = 120
      fireEvent.click(button)
      expect(surface().style.getPropertyValue('--menu-shift')).toBe('0px')
      view.unmount()
    } finally {
      rect.mockRestore()
    }
  })

  it('dims a disabled row and gives it no hover', () => {
    const css = readFileSync(join(process.cwd(), 'components/ContextMenu/ContextMenu.module.css'), 'utf8')
    const rule = /\.item:disabled,\s*\.item\[aria-disabled='true'\]\s*\{([^}]*)\}/.exec(css)?.[1] ?? ''
    expect(rule).toMatch(/opacity:\s*0\.4/)
    expect(rule).toMatch(/cursor:\s*not-allowed/)
    expect(rule).toMatch(/background:\s*none/)
    expect(css.indexOf(rule)).toBeGreaterThan(css.indexOf('.item:hover'))
  })

  it('opens nothing while disabled, and closes an open menu as close does when it turns disabled', () => {
    const onClosed = vi.fn()
    const { rerender } = render(<KebabMenu label="Options" items={() => [{ label: 'A' }]} onClosed={onClosed} />)
    const button = screen.getByRole('button', { name: 'Options' })
    fireEvent.keyDown(button, { key: 'ArrowDown' })
    expect(screen.getByRole('menuitem', { name: 'A' })).toHaveFocus()
    rerender(<KebabMenu label="Options" items={() => [{ label: 'A' }]} onClosed={onClosed} disabled />)
    expect(screen.queryByRole('menu')).toBeNull()
    expect(onClosed).toHaveBeenCalledTimes(1)
    expect(button).toHaveFocus()
    expect(button).toHaveAttribute('aria-disabled', 'true')
    fireEvent.click(button)
    fireEvent.keyDown(button, { key: 'ArrowDown' })
    expect(screen.queryByRole('menu')).toBeNull()
  })

  it("puts the caller's class on the box around the button", () => {
    render(<KebabMenu label="Options" items={() => []} className="split" />)
    expect(screen.getByRole('button', { name: 'Options' }).parentElement).toHaveClass('split')
  })

  it("calls this render's onClosed when it turns disabled, and returns a focus that reached the menu by any means", () => {
    const before = vi.fn()
    const after = vi.fn()
    const { rerender } = render(
      <KebabMenu label="Options" items={() => [{ label: 'A' }]} whileOpen={() => () => undefined} onClosed={before} />
    )
    const button = screen.getByRole('button', { name: 'Options' })
    fireEvent.click(button, { detail: 1 })
    const row = screen.getByRole('menuitem', { name: 'A' })
    expect(row).not.toHaveFocus()
    act(() => row.focus())
    rerender(
      <KebabMenu label="Options" items={() => []} whileOpen={() => () => undefined} onClosed={after} disabled />
    )
    expect(screen.queryByRole('menu')).toBeNull()
    expect(before).not.toHaveBeenCalled()
    expect(after).toHaveBeenCalledTimes(1)
    expect(button).toHaveFocus()
  })

  it('hands aria-disabled to a custom trigger while disabled', () => {
    render(
      <KebabMenu
        label="Options"
        items={() => [{ label: 'A' }]}
        disabled
        trigger={(props) => (
          <button type="button" {...props}>
            more
          </button>
        )}
      />
    )
    const button = screen.getByRole('button', { name: 'Options' })
    expect(button).toHaveAttribute('aria-disabled', 'true')
    fireEvent.click(button)
    expect(screen.queryByRole('menu')).toBeNull()
  })

  it('does not take the focus back for a menu the focus left before it turned disabled', () => {
    const { rerender } = render(
      <>
        <KebabMenu label="Options" items={() => [{ label: 'A' }]} whileOpen={() => () => undefined} />
        <input aria-label="elsewhere" />
      </>
    )
    const button = screen.getByRole('button', { name: 'Options' })
    fireEvent.click(button, { detail: 1 })
    const row = screen.getByRole('menuitem', { name: 'A' })
    act(() => row.focus())
    const elsewhere = screen.getByRole('textbox', { name: 'elsewhere' })
    act(() => elsewhere.focus())
    rerender(
      <KebabMenu label="Options" items={() => []} whileOpen={() => () => undefined} disabled />
    )
    expect(screen.queryByRole('menu')).toBeNull()
    expect(button).not.toHaveFocus()
  })

  it('stops the native action of a disabled custom trigger', () => {
    const submit = vi.fn((event: SubmitEvent) => event.preventDefault())
    render(
      <form onSubmit={(event) => submit(event.nativeEvent as SubmitEvent)}>
        <KebabMenu
          label="Options"
          items={() => [{ label: 'A' }]}
          disabled
          trigger={(props) => <button {...props}>more</button>}
        />
      </form>
    )
    fireEvent.click(screen.getByRole('button', { name: 'Options' }))
    expect(submit).not.toHaveBeenCalled()
  })
})
