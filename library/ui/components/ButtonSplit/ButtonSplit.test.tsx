import '@testing-library/jest-dom/vitest'
import { act, fireEvent, render, screen } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { ButtonSplit } from './ButtonSplit'

const items = (run = vi.fn()) => [
  { label: 'Save as draft', onClick: run },
  { label: 'Archive', disabled: true }
]

describe('ButtonSplit', () => {
  it('runs the main action from the main button without opening the menu', () => {
    const onClick = vi.fn()
    render(<ButtonSplit label="Publish" onClick={onClick} menuLabel="More publish options" items={items()} />)
    fireEvent.click(screen.getByRole('button', { name: 'Publish' }))
    expect(onClick).toHaveBeenCalledTimes(1)
    expect(screen.queryByRole('menu')).toBeNull()
  })

  it('names the menu button and reports its popup and state', () => {
    render(<ButtonSplit label="Publish" menuLabel="More publish options" items={items()} />)
    const menu = screen.getByRole('button', { name: 'More publish options' })
    expect(menu).toHaveAttribute('aria-haspopup', 'menu')
    expect(menu).toHaveAttribute('aria-expanded', 'false')
    fireEvent.click(menu)
    expect(menu).toHaveAttribute('aria-expanded', 'true')
    expect(menu).toHaveAttribute('data-open', 'true')
    expect(screen.getByRole('menu', { name: 'More publish options' })).toBeInTheDocument()
  })

  it('closes the menu before running an entry, and gives the focus back to the menu button', () => {
    const order: string[] = []
    const run = vi.fn(() => order.push('run'))
    const onMenuClosed = vi.fn(() => order.push('closed'))
    render(<ButtonSplit label="Publish" menuLabel="More" items={items(run)} onMenuClosed={onMenuClosed} />)
    const menu = screen.getByRole('button', { name: 'More' })
    fireEvent.keyDown(menu, { key: 'ArrowDown' })
    const entry = screen.getByRole('menuitem', { name: 'Save as draft' })
    expect(entry).toHaveFocus()
    fireEvent.click(entry)
    expect(run).toHaveBeenCalledTimes(1)
    expect(order).toEqual(['closed', 'run'])
    expect(screen.queryByRole('menu')).toBeNull()
    expect(menu).toHaveFocus()
  })

  it('closes the menu before running an entry of a submenu', () => {
    const order: string[] = []
    const run = vi.fn(() => order.push('run'))
    const onMenuClosed = vi.fn(() => order.push('closed'))
    render(
      <ButtonSplit
        label="Publish"
        menuLabel="More"
        items={[{ kind: 'submenu', label: 'Export', items: [{ label: 'PDF', onClick: run }] }]}
        onMenuClosed={onMenuClosed}
      />
    )
    const menu = screen.getByRole('button', { name: 'More' })
    fireEvent.click(menu)
    fireEvent.click(screen.getByRole('menuitem', { name: 'Export' }))
    fireEvent.click(screen.getByRole('menuitem', { name: 'PDF' }))
    expect(order).toEqual(['closed', 'run'])
    expect(screen.queryByRole('menu')).toBeNull()
    expect(menu).toHaveFocus()
  })

  it('closes the menu for a chosen option but keeps it open for a toggle', () => {
    const choose = vi.fn()
    const toggle = vi.fn()
    render(
      <ButtonSplit
        label="Publish"
        menuLabel="More"
        items={[
          { kind: 'toggle', label: 'Notify followers', checked: false, onChange: toggle },
          { kind: 'option', label: 'Public', checked: false, onClick: choose }
        ]}
      />
    )
    fireEvent.click(screen.getByRole('button', { name: 'More' }))
    fireEvent.click(screen.getByRole('menuitemcheckbox', { name: 'Notify followers' }))
    expect(toggle).toHaveBeenCalledTimes(1)
    expect(screen.getByRole('menu')).toBeInTheDocument()
    fireEvent.click(screen.getByRole('menuitemradio', { name: 'Public' }))
    expect(choose).toHaveBeenCalledTimes(1)
    expect(screen.queryByRole('menu')).toBeNull()
  })

  it('closes on Escape and returns the focus to the menu button', () => {
    render(<ButtonSplit label="Publish" menuLabel="More" items={items()} />)
    const menu = screen.getByRole('button', { name: 'More' })
    fireEvent.keyDown(menu, { key: 'ArrowDown' })
    fireEvent.keyDown(screen.getByRole('menuitem', { name: 'Save as draft' }), { key: 'Escape' })
    expect(screen.queryByRole('menu')).toBeNull()
    expect(menu).toHaveAttribute('aria-expanded', 'false')
    expect(menu).toHaveFocus()
  })

  it('disables both parts and runs nothing while disabled', () => {
    const onClick = vi.fn()
    render(<ButtonSplit label="Publish" onClick={onClick} menuLabel="More" items={items()} disabled />)
    const main = screen.getByRole('button', { name: 'Publish' })
    const menu = screen.getByRole('button', { name: 'More' })
    expect(main).toBeDisabled()
    expect(menu).toHaveAttribute('aria-disabled', 'true')
    fireEvent.click(main)
    fireEvent.click(menu)
    fireEvent.keyDown(menu, { key: 'ArrowDown' })
    expect(onClick).not.toHaveBeenCalled()
    expect(screen.queryByRole('menu')).toBeNull()
  })

  it('disables only the menu button when it has no entries, or none enabled', () => {
    const { rerender } = render(<ButtonSplit label="Publish" menuLabel="More" items={[]} />)
    expect(screen.getByRole('button', { name: 'Publish' })).toBeEnabled()
    expect(screen.getByRole('button', { name: 'More' })).toHaveAttribute('aria-disabled', 'true')
    rerender(
      <ButtonSplit label="Publish" menuLabel="More" items={[{ kind: 'separator' }, { label: 'Archive', disabled: true }]} />
    )
    expect(screen.getByRole('button', { name: 'More' })).toHaveAttribute('aria-disabled', 'true')
    fireEvent.click(screen.getByRole('button', { name: 'More' }))
    expect(screen.queryByRole('menu')).toBeNull()
  })

  it('closes an open menu when the split turns disabled, runs onMenuClosed and gives the focus back to the chevron', () => {
    const onMenuClosed = vi.fn()
    const { rerender } = render(
      <ButtonSplit label="Publish" menuLabel="More" items={items()} onMenuClosed={onMenuClosed} />
    )
    const menu = screen.getByRole('button', { name: 'More' })
    fireEvent.keyDown(menu, { key: 'ArrowDown' })
    expect(screen.getByRole('menuitem', { name: 'Save as draft' })).toHaveFocus()
    rerender(<ButtonSplit label="Publish" menuLabel="More" items={items()} onMenuClosed={onMenuClosed} disabled />)
    expect(screen.queryByRole('menu')).toBeNull()
    expect(onMenuClosed).toHaveBeenCalledTimes(1)
    expect(menu).toHaveAttribute('aria-expanded', 'false')
    expect(menu).toHaveFocus()
  })

  it('closes an open menu when its entries go away, and runs onMenuClosed', () => {
    const onMenuClosed = vi.fn()
    const { rerender } = render(
      <ButtonSplit label="Publish" menuLabel="More" items={items()} onMenuClosed={onMenuClosed} />
    )
    const menu = screen.getByRole('button', { name: 'More' })
    fireEvent.keyDown(menu, { key: 'ArrowDown' })
    rerender(<ButtonSplit label="Publish" menuLabel="More" items={[]} onMenuClosed={onMenuClosed} />)
    expect(screen.queryByRole('menu')).toBeNull()
    expect(onMenuClosed).toHaveBeenCalledTimes(1)
    expect(menu).toHaveFocus()
  })

  it('closes the menu on Tab from an entry', () => {
    const onMenuClosed = vi.fn()
    render(<ButtonSplit label="Publish" menuLabel="More" items={items()} onMenuClosed={onMenuClosed} />)
    fireEvent.keyDown(screen.getByRole('button', { name: 'More' }), { key: 'ArrowDown' })
    fireEvent.keyDown(screen.getByRole('menuitem', { name: 'Save as draft' }), { key: 'Tab' })
    expect(screen.queryByRole('menu')).toBeNull()
    expect(onMenuClosed).toHaveBeenCalledTimes(1)
  })

  it("registers the open menu with a host's cancel, which closes it, and leaves the arrow keys to the host", () => {
    let cancel: (() => void) | undefined
    const off = vi.fn()
    const whileOpen = vi.fn((close: () => void) => {
      cancel = close
      return off
    })
    const onMenuClosed = vi.fn()
    render(
      <ButtonSplit label="Publish" menuLabel="More" items={items()} whileOpen={whileOpen} onMenuClosed={onMenuClosed} />
    )
    const menu = screen.getByRole('button', { name: 'More' })
    const host = vi.fn((event: KeyboardEvent) => event.defaultPrevented)
    document.addEventListener('keydown', host)
    fireEvent.keyDown(menu, { key: 'ArrowDown' })
    document.removeEventListener('keydown', host)
    expect(host).toHaveReturnedWith(false)
    expect(screen.queryByRole('menu')).toBeNull()
    fireEvent.click(menu)
    expect(screen.getByRole('menu')).toBeInTheDocument()
    expect(whileOpen).toHaveBeenCalledTimes(1)
    act(() => cancel?.())
    expect(screen.queryByRole('menu')).toBeNull()
    expect(onMenuClosed).toHaveBeenCalledTimes(1)
    expect(off).toHaveBeenCalledTimes(1)
  })

  it('puts the icon before the label in the main button', () => {
    render(<ButtonSplit label="Publish" icon={<svg data-testid="icon" />} menuLabel="More" items={items()} />)
    const main = screen.getByRole('button', { name: 'Publish' })
    const icon = screen.getByTestId('icon')
    expect(main).toContainElement(icon)
    expect(icon.compareDocumentPosition(screen.getByText('Publish')) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
  })

  it('declares the fill and chevron transitions, and turns them off under reduced motion', () => {
    const css = readFileSync(join(process.cwd(), 'components/ButtonSplit/ButtonSplit.module.css'), 'utf8')
    const parts = /\.root\[data-size\] :is\(\.main, \.menu\) \{([^}]*)\}/.exec(css)?.[1] ?? ''
    const chevron = /\n {2}\.chevron \{([^}]*)\}/.exec(css)?.[1] ?? ''
    expect(parts).toMatch(/transition:\s*background-color \d+ms/)
    expect(chevron).toMatch(/transition:\s*transform \d+ms/)
    const reduced = /@media \(prefers-reduced-motion: reduce\) \{([\s\S]*?)\n {2}\}/.exec(css)?.[1] ?? ''
    expect(reduced).toMatch(/\.root\[data-size\] :is\(\.main, \.menu\),\s*\.chevron \{\s*transition: none;/)
  })

  it('keeps the pressed fill on the open menu part while it is hovered', () => {
    const css = readFileSync(join(process.cwd(), 'components/ButtonSplit/ButtonSplit.module.css'), 'utf8')
    const open = /\.root\[data-size\] \.menu\[data-open\] \{([^}]*)\}/.exec(css)?.[1] ?? ''
    expect(open).toMatch(/--button-background:\s*var\(--split-pressed\);/)
    expect(open).toMatch(/--button-hover:\s*var\(--split-pressed\);/)
  })

  it('forces the hover or pressed look on one part only', () => {
    render(<ButtonSplit label="Publish" menuLabel="More" items={items()} forceState={{ part: 'menu', state: 'pressed' }} />)
    expect(screen.getByRole('button', { name: 'More' })).toHaveAttribute('data-force-state', 'pressed')
    expect(screen.getByRole('button', { name: 'Publish' })).not.toHaveAttribute('data-force-state')
  })

  it('draws both parts in the same Button variant, size and viewport', () => {
    render(<ButtonSplit label="Publish" menuLabel="More" items={items()} variant="secondary" size="sm" viewport="mobile" />)
    for (const name of ['Publish', 'More']) {
      const button = screen.getByRole('button', { name })
      expect(button).toHaveAttribute('data-variant', 'secondary')
      expect(button).toHaveAttribute('data-size', 'sm')
      expect(button).toHaveAttribute('data-viewport', 'mobile')
    }
  })

  it('passes the responsive viewport to both parts', () => {
    render(<ButtonSplit label="Publish" menuLabel="More" items={items()} viewport="responsive" />)
    for (const name of ['Publish', 'More']) {
      expect(screen.getByRole('button', { name })).toHaveAttribute('data-viewport', 'responsive')
    }
  })
})
