import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { act, fireEvent, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { createRef, useState } from 'react'
import { describe, expect, it, vi } from 'vitest'
import { SearchBar } from './SearchBar'

function Controlled({ onKeyDown }: { onKeyDown?: () => void }) {
  const [value, setValue] = useState('')
  return (
    <SearchBar
      label="Search the blog"
      placeholder="Search..."
      value={value}
      onValueChange={setValue}
      onClear={() => setValue('')}
      onKeyDown={onKeyDown}
    />
  )
}

describe('SearchBar', () => {
  describe('when empty', () => {
    it('shows a named text field with its placeholder and no clear button', () => {
      render(<Controlled />)
      const field = screen.getByRole('textbox', { name: 'Search the blog' })
      expect(field).toHaveAttribute('placeholder', 'Search...')
      expect(field).toHaveAttribute('autocomplete', 'off')
      expect(screen.queryByRole('button', { name: 'Clear search' })).not.toBeInTheDocument()
    })
  })

  describe('when the user types and clears', () => {
    it('reports the value and empties the field from the clear button', async () => {
      const onKeyDown = vi.fn()
      render(<Controlled onKeyDown={onKeyDown} />)
      const field = screen.getByRole('textbox', { name: 'Search the blog' })
      await userEvent.type(field, 'genesis')
      expect(field).toHaveValue('genesis')
      expect(onKeyDown).toHaveBeenCalled()
      await userEvent.click(screen.getByRole('button', { name: 'Clear search' }))
      expect(field).toHaveValue('')
    })
  })

  describe('when no clear handler is given', () => {
    it('never shows the clear button', () => {
      render(<SearchBar label="Search" value="x" onValueChange={() => {}} />)
      expect(screen.queryByRole('button')).not.toBeInTheDocument()
    })
  })
})

function Hud({
  variant,
  fieldSize,
  initial = ''
}: {
  variant?: 'dark' | 'light'
  fieldSize?: 'md' | 'sm'
  initial?: string
}) {
  const [value, setValue] = useState(initial)
  return (
    <SearchBar
      appearance="hud"
      variant={variant}
      fieldSize={fieldSize}
      label="Search friends"
      placeholder="Search friends"
      value={value}
      onValueChange={setValue}
      onClear={() => setValue('')}
      leading={<svg data-testid="magnifier" />}
      clearIcon={<i data-testid="cross" />}
      autoComplete={undefined}
    />
  )
}

describe('when a SearchBar takes the hud appearance', () => {
  it('should hold the field in a box with its variant and size and no autocomplete default', () => {
    render(<Hud variant="light" fieldSize="sm" />)
    const field = screen.getByRole('textbox', { name: 'Search friends' })
    const root = field.parentElement!
    expect(root).toHaveAttribute('data-variant', 'light')
    expect(root).toHaveAttribute('data-size', 'sm')
    expect(field).not.toHaveAttribute('autocomplete')
  })

  it('should mark a focus a pointer press gave, forget it when the field blurs, and not mark a press on its clear button', async () => {
    render(<Hud variant="light" initial="moj" />)
    const field = screen.getByRole('textbox', { name: 'Search friends' })
    const root = field.parentElement!
    fireEvent.pointerDown(screen.getByRole('button', { name: 'Clear search' }))
    expect(root).not.toHaveAttribute('data-pointer-focus')
    await userEvent.click(field)
    expect(root).toHaveAttribute('data-pointer-focus')
    await userEvent.tab()
    expect(root).not.toHaveAttribute('data-pointer-focus')
    await userEvent.tab({ shift: true })
    expect(field).toHaveFocus()
    expect(root).not.toHaveAttribute('data-pointer-focus')
    await userEvent.click(screen.getByTestId('magnifier'))
    expect(root).toHaveAttribute('data-pointer-focus')
  })

  it('should keep the keyboard ring after a press that gave the field no focus and ended elsewhere', async () => {
    render(
      <>
        <button type="button">Before</button>
        <Hud variant="light" />
      </>
    )
    const field = screen.getByRole('textbox', { name: 'Search friends' })
    fireEvent.pointerDown(field)
    fireEvent.pointerUp(document.body)
    screen.getByRole('button', { name: 'Before' }).focus()
    await userEvent.tab()
    expect(field).toHaveFocus()
    expect(field.parentElement).not.toHaveAttribute('data-pointer-focus')
  })

  it('should ring a focus a script gives long after an unrelated press', () => {
    const now = vi.spyOn(performance, 'now').mockReturnValue(1_000)
    try {
      render(<Hud variant="light" />)
      const field = screen.getByRole('textbox', { name: 'Search friends' })
      fireEvent.pointerDown(document.body)
      now.mockReturnValue(1_500)
      act(() => field.focus())
      expect(field.parentElement).toHaveAttribute('data-pointer-focus')
      act(() => field.blur())
      fireEvent.pointerDown(document.body)
      now.mockReturnValue(5_000)
      act(() => field.focus())
      expect(field.parentElement).not.toHaveAttribute('data-pointer-focus')
    } finally {
      now.mockRestore()
    }
  })

  it('should still call the focus, blur and pointer handlers a caller passes', async () => {
    const onFocus = vi.fn()
    const onBlur = vi.fn()
    const onPointerDown = vi.fn()
    render(
      <SearchBar
        appearance="hud"
        variant="light"
        label="Search friends"
        value=""
        onValueChange={() => {}}
        onFocus={onFocus}
        onBlur={onBlur}
        onPointerDown={onPointerDown}
      />
    )
    await userEvent.click(screen.getByRole('textbox', { name: 'Search friends' }))
    await userEvent.tab()
    expect(onPointerDown).toHaveBeenCalledTimes(1)
    expect(onFocus).toHaveBeenCalledTimes(1)
    expect(onBlur).toHaveBeenCalledTimes(1)
  })

  it('should default to the dark variant and the md size', () => {
    render(<Hud />)
    const root = screen.getByRole('textbox', { name: 'Search friends' }).parentElement!
    expect(root).toHaveAttribute('data-variant', 'dark')
    expect(root).toHaveAttribute('data-size', 'md')
  })

  it('should focus the field from a press on its box or its leading visual, and keep its clear button out of any label', async () => {
    render(<Hud initial="moj" />)
    const field = screen.getByRole('textbox', { name: 'Search friends' })
    await userEvent.click(field.parentElement!)
    expect(field).toHaveFocus()
    field.blur()
    await userEvent.click(screen.getByTestId('magnifier'))
    expect(field).toHaveFocus()
    expect(screen.getByRole('button', { name: 'Clear search' }).closest('label')).toBeNull()
  })

  it('should draw the leading visual before the field, hidden from assistive technology', () => {
    render(<Hud />)
    const leading = screen.getByTestId('magnifier').parentElement!
    expect(leading).toHaveAttribute('aria-hidden', 'true')
    expect(leading.nextElementSibling).toBe(screen.getByRole('textbox', { name: 'Search friends' }))
  })

  it("should show the caller's clear icon only while the field has a value, and empty it", async () => {
    render(<Hud />)
    expect(screen.queryByRole('button', { name: 'Clear search' })).not.toBeInTheDocument()
    await userEvent.type(screen.getByRole('textbox', { name: 'Search friends' }), 'moj')
    const clear = screen.getByRole('button', { name: 'Clear search' })
    expect(clear).toContainElement(screen.getByTestId('cross'))
    await userEvent.click(clear)
    expect(screen.getByRole('textbox', { name: 'Search friends' })).toHaveValue('')
    expect(screen.queryByRole('button', { name: 'Clear search' })).not.toBeInTheDocument()
  })

  it.each(['{Enter}', ' '])(
    'should leave the focus on the box, not on the page or a text field, when %s presses the clear button',
    async (key) => {
      render(<Hud variant="light" initial="moj" />)
      const field = screen.getByRole('textbox', { name: 'Search friends' })
      field.focus()
      await userEvent.tab()
      expect(screen.getByRole('button', { name: 'Clear search' })).toHaveFocus()
      await userEvent.keyboard(key)
      expect(field).toHaveValue('')
      const box = field.parentElement!
      expect(box).toHaveFocus()
      expect(box).toHaveAttribute('tabindex', '-1')
    }
  )

  it('should leave no focus behind on the box once the focus moves on, so a press there focuses the field', async () => {
    render(<Hud variant="light" initial="moj" />)
    const field = screen.getByRole('textbox', { name: 'Search friends' })
    field.focus()
    await userEvent.tab()
    await userEvent.keyboard('{Enter}')
    const box = field.parentElement!
    await userEvent.click(screen.getByTestId('magnifier'))
    expect(field).toHaveFocus()
    expect(box).not.toHaveAttribute('tabindex')
  })

  it('should not move the focus to the box when the pointer presses the clear button', async () => {
    render(<Hud variant="light" initial="moj" />)
    await userEvent.click(screen.getByRole('button', { name: 'Clear search' }))
    expect(screen.getByRole('textbox', { name: 'Search friends' }).parentElement).not.toHaveFocus()
  })
})

describe('when a default SearchBar gets a leading visual', () => {
  it('should mark its box so the field keeps the visual\'s room, never typing under it', () => {
    render(<SearchBar label="Search your items" value="" onValueChange={() => {}} leading={<svg data-testid="magnifier" />} />)
    expect(screen.getByRole('textbox', { name: 'Search your items' }).parentElement).toHaveAttribute('data-leading')
  })

  it('should keep its box a div and its default clear sign', async () => {
    const Demo = () => {
      const [value, setValue] = useState('a')
      return (
        <SearchBar
          label="Search"
          value={value}
          onValueChange={setValue}
          onClear={() => setValue('')}
          leading={<svg data-testid="magnifier" />}
          variant="light"
          fieldSize="sm"
        />
      )
    }
    render(<Demo />)
    const root = screen.getByRole('textbox', { name: 'Search' }).parentElement!
    expect(root.tagName).toBe('DIV')
    expect(root).not.toHaveAttribute('data-variant')
    expect(root).not.toHaveAttribute('data-size')
    expect(screen.getByRole('button', { name: 'Clear search' })).toHaveTextContent('×')
  })
})

function SemiTransparent({
  initial = '',
  onOuterKeyDown,
  clearOnEscape = true
}: {
  initial?: string
  onOuterKeyDown?: (key: string) => void
  clearOnEscape?: boolean
}) {
  const [value, setValue] = useState(initial)
  return (
    <div onKeyDown={(event) => onOuterKeyDown?.(event.key)}>
      <SearchBar
        appearance="semiTransparent"
        role="searchbox"
        label="Search places"
        placeholder="Search places"
        value={value}
        onValueChange={setValue}
        onClear={() => setValue('')}
        clearOnEscape={clearOnEscape}
        leading={<svg data-testid="magnifier" />}
      />
    </div>
  )
}

describe('when a SearchBar takes the semiTransparent appearance', () => {
  it('should wrap a named search field in a label, with the leading visual hidden from assistive technology', () => {
    render(<SemiTransparent />)
    const field = screen.getByRole('searchbox', { name: 'Search places' })
    expect(field.parentElement!.tagName).toBe('LABEL')
    expect(field).toHaveAttribute('placeholder', 'Search places')
    expect(screen.getByTestId('magnifier').parentElement).toHaveAttribute('aria-hidden', 'true')
  })

  it("should draw Figma's clear disc only while the field has a value", async () => {
    render(<SemiTransparent />)
    expect(screen.queryByRole('button', { name: 'Clear search' })).not.toBeInTheDocument()
    await userEvent.type(screen.getByRole('searchbox', { name: 'Search places' }), 'plaza')
    const clear = screen.getByRole('button', { name: 'Clear search' })
    expect(clear.querySelector('svg circle')).not.toBeNull()
    expect(clear).not.toHaveTextContent('×')
  })

  it('should empty the field from the clear button and keep the caret in it', async () => {
    render(<SemiTransparent initial="plaza" />)
    await userEvent.click(screen.getByRole('button', { name: 'Clear search' }))
    const field = screen.getByRole('searchbox', { name: 'Search places' })
    expect(field).toHaveValue('')
    expect(field).toHaveFocus()
  })

  it('should empty a field with a value on Escape and keep that Escape from the page', async () => {
    const outer = vi.fn()
    render(<SemiTransparent initial="plaza" onOuterKeyDown={outer} />)
    const field = screen.getByRole('searchbox', { name: 'Search places' })
    field.focus()
    await userEvent.keyboard('{Escape}')
    expect(field).toHaveValue('')
    expect(outer).not.toHaveBeenCalledWith('Escape')
  })

  it.each([
    ['isComposing', { isComposing: true }],
    ['keyCode 229', { keyCode: 229 }]
  ])('should leave an Escape of an IME composition (%s) to the composition', (_name, init) => {
    const outer = vi.fn()
    render(<SemiTransparent initial="にほ" onOuterKeyDown={outer} />)
    const field = screen.getByRole('searchbox', { name: 'Search places' })
    const notCancelled = fireEvent.keyDown(field, { key: 'Escape', code: 'Escape', ...init })
    expect(field).toHaveValue('にほ')
    expect(notCancelled).toBe(true)
    expect(outer).toHaveBeenCalledWith('Escape')
  })

  it('should keep its value and leave Escape to the page without clearOnEscape', async () => {
    const outer = vi.fn()
    render(<SemiTransparent initial="plaza" onOuterKeyDown={outer} clearOnEscape={false} />)
    const field = screen.getByRole('searchbox', { name: 'Search places' })
    field.focus()
    await userEvent.keyboard('{Escape}')
    expect(field).toHaveValue('plaza')
    expect(outer).toHaveBeenCalledWith('Escape')
  })

  it('should mark itself filled from its value, with or without a clear handler', () => {
    const { rerender } = render(
      <SearchBar appearance="semiTransparent" label="Search" value="plaza" onValueChange={() => {}} />
    )
    const box = () => screen.getByRole('textbox', { name: 'Search' }).closest('label')!.parentElement!
    expect(box()).toHaveAttribute('data-filled')
    rerender(<SearchBar appearance="semiTransparent" label="Search" value="" onValueChange={() => {}} />)
    expect(box()).not.toHaveAttribute('data-filled')
  })

  it('should keep its clear button out of the label, which may hold only the field', () => {
    render(<SemiTransparent initial="plaza" />)
    expect(screen.getByRole('button', { name: 'Clear search' }).closest('label')).toBeNull()
    expect(screen.getByRole('searchbox', { name: 'Search places' }).closest('label')).not.toBeNull()
  })

  it('should focus the field from a press on its leading visual', async () => {
    render(<SemiTransparent initial="plaza" />)
    await userEvent.click(screen.getByTestId('magnifier'))
    expect(screen.getByRole('searchbox', { name: 'Search places' })).toHaveFocus()
  })

  it('should draw its edge with an outline in forced colours, where its shadow is dropped', () => {
    // Vitest runs from library/ui (its config's root), where jsdom gives no file URL for this module.
    const css = readFileSync(join(process.cwd(), 'components/SearchBar/SearchBar.module.css'), 'utf8')
    const start = css.lastIndexOf('@media (forced-colors: active) {')
    expect(start).toBeGreaterThan(css.indexOf('.semi {'))
    const media = css.slice(start, css.indexOf('\n  }\n', start))
    expect(media).toMatch(/\.semi \{[^}]*outline: 1px solid CanvasText;/)
  })

  it('should leave Escape to the page when the field is empty', async () => {
    const outer = vi.fn()
    render(<SemiTransparent onOuterKeyDown={outer} />)
    screen.getByRole('searchbox', { name: 'Search places' }).focus()
    await userEvent.keyboard('{Escape}')
    expect(outer).toHaveBeenCalledWith('Escape')
  })

  it('should keep typing whitespace as the value and Enter as a plain key', async () => {
    const outer = vi.fn()
    render(<SemiTransparent onOuterKeyDown={outer} />)
    const field = screen.getByRole('searchbox', { name: 'Search places' })
    await userEvent.type(field, '   {Enter}')
    expect(field).toHaveValue('   ')
    expect(outer).toHaveBeenCalledWith('Enter')
  })
})

describe('when a hud SearchBar with a value takes Escape', () => {
  it('should keep its value: the HUD session owns Escape', async () => {
    const outer = vi.fn()
    const Demo = () => {
      const [value, setValue] = useState('moj')
      return (
        <div onKeyDown={(event) => outer(event.key)}>
          <SearchBar appearance="hud" label="Search friends" value={value} onValueChange={setValue} onClear={() => setValue('')} />
        </div>
      )
    }
    render(<Demo />)
    const field = screen.getByRole('textbox', { name: 'Search friends' })
    field.focus()
    await userEvent.keyboard('{Escape}')
    expect(field).toHaveValue('moj')
    expect(outer).toHaveBeenCalledWith('Escape')
  })
})

describe('when a host passes an inputRef', () => {
  it('should hand it the field, as an object ref or a callback', () => {
    const object = createRef<HTMLInputElement>()
    const callback = vi.fn()
    const { rerender } = render(
      <SearchBar appearance="semiTransparent" label="Search places" value="" onValueChange={() => {}} inputRef={object} />
    )
    expect(object.current).toBe(screen.getByRole('textbox', { name: 'Search places' }))
    rerender(<SearchBar appearance="semiTransparent" label="Search places" value="" onValueChange={() => {}} inputRef={callback} />)
    expect(callback).toHaveBeenLastCalledWith(screen.getByRole('textbox', { name: 'Search places' }))
  })

  it('should still move the caret back to the field after its clear', async () => {
    const object = createRef<HTMLInputElement>()
    function Host() {
      const [value, setValue] = useState('plaza')
      return (
        <SearchBar
          appearance="semiTransparent"
          label="Search places"
          value={value}
          onValueChange={setValue}
          onClear={() => setValue('')}
          clearLabel="Clear search"
          inputRef={object}
        />
      )
    }
    render(<Host />)
    await userEvent.click(screen.getByRole('button', { name: 'Clear search' }))
    expect(object.current).toHaveFocus()
  })
})
