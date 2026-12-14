import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import postcss, { type AtRule, type Rule } from 'postcss'
import { useState } from 'react'
import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it, vi } from 'vitest'
import { SegmentedSwitchIcon, SegmentedSwitchText } from './SegmentedSwitch'

const density = [
  { value: 'x2', label: 'x2' },
  { value: 'x3', label: 'x3' }
] as const

function Density({ onChange = () => {}, initial = 'x2' }: { onChange?: (value: string) => void; initial?: string }) {
  const [value, setValue] = useState(initial)
  return (
    <SegmentedSwitchText
      aria-label="Grid density"
      options={density}
      value={value as 'x2' | 'x3'}
      onChange={next => {
        setValue(next)
        onChange(next)
      }}
    />
  )
}

describe('SegmentedSwitchText', () => {
  describe('when rendered', () => {
    it('should be a named radio group with the selected option checked and the only Tab stop', () => {
      render(<Density />)
      expect(screen.getByRole('radiogroup', { name: 'Grid density' })).toBeInTheDocument()
      const [first, second] = screen.getAllByRole('radio')
      expect(first).toHaveAccessibleName('x2')
      expect(first).toHaveAttribute('aria-checked', 'true')
      expect(first).toHaveAttribute('tabindex', '0')
      expect(second).toHaveAttribute('aria-checked', 'false')
      expect(second).toHaveAttribute('tabindex', '-1')
    })

    it('should not mark the text switch icon-only', () => {
      render(<Density />)
      expect(screen.getByRole('radiogroup')).not.toHaveAttribute('data-icon-only')
    })
  })

  describe('when the other option is clicked', () => {
    it('should select it and report its value', async () => {
      const onChange = vi.fn()
      render(<Density onChange={onChange} />)
      await userEvent.click(screen.getByRole('radio', { name: 'x3' }))
      expect(onChange).toHaveBeenCalledWith('x3')
      expect(screen.getByRole('radio', { name: 'x3' })).toHaveAttribute('aria-checked', 'true')
    })
  })

  describe('when the selected option is clicked again', () => {
    it('should not report a change', async () => {
      const onChange = vi.fn()
      render(<Density onChange={onChange} />)
      await userEvent.click(screen.getByRole('radio', { name: 'x2' }))
      expect(onChange).not.toHaveBeenCalled()
    })
  })

  describe('when arrow keys are pressed on the focused option', () => {
    it('should move the focus and the selection, wrapping at the ends', async () => {
      const onChange = vi.fn()
      render(<Density onChange={onChange} />)
      await userEvent.tab()
      expect(screen.getByRole('radio', { name: 'x2' })).toHaveFocus()
      await userEvent.keyboard('{ArrowRight}')
      expect(screen.getByRole('radio', { name: 'x3' })).toHaveFocus()
      expect(onChange).toHaveBeenLastCalledWith('x3')
      await userEvent.keyboard('{ArrowRight}')
      expect(screen.getByRole('radio', { name: 'x2' })).toHaveFocus()
      expect(onChange).toHaveBeenLastCalledWith('x2')
      await userEvent.keyboard('{ArrowUp}')
      expect(onChange).toHaveBeenLastCalledWith('x3')
      await userEvent.keyboard('{Home}')
      expect(onChange).toHaveBeenLastCalledWith('x2')
      await userEvent.keyboard('{End}')
      expect(onChange).toHaveBeenLastCalledWith('x3')
    })
  })

  describe('when Space is pressed on a focused, unchecked option', () => {
    it('should select it', async () => {
      const onChange = vi.fn()
      render(<Density onChange={onChange} />)
      screen.getByRole('radio', { name: 'x3' }).focus()
      await userEvent.keyboard(' ')
      expect(onChange).toHaveBeenCalledWith('x3')
    })
  })

  describe('when a key the group does not handle is pressed', () => {
    it('should leave the selection unchanged', async () => {
      const onChange = vi.fn()
      render(<Density onChange={onChange} />)
      await userEvent.tab()
      await userEvent.keyboard('a')
      expect(onChange).not.toHaveBeenCalled()
    })
  })

  describe('when disabled', () => {
    it('should mark the group and ignore clicks and keys', async () => {
      const onChange = vi.fn()
      render(<SegmentedSwitchText aria-label="Grid density" options={density} value="x2" onChange={onChange} disabled />)
      expect(screen.getByRole('radiogroup')).toHaveAttribute('aria-disabled', 'true')
      for (const radio of screen.getAllByRole('radio')) expect(radio).toBeDisabled()
      await userEvent.click(screen.getByRole('radio', { name: 'x3' }))
      await userEvent.tab()
      await userEvent.keyboard('{ArrowRight}')
      expect(onChange).not.toHaveBeenCalled()
    })
  })

  describe('when the value matches no option', () => {
    it('should check nothing and keep the first option reachable by Tab', async () => {
      render(<SegmentedSwitchText aria-label="Grid density" options={density} value={'x4' as 'x2'} onChange={() => {}} />)
      for (const radio of screen.getAllByRole('radio')) expect(radio).toHaveAttribute('aria-checked', 'false')
      await userEvent.tab()
      expect(screen.getByRole('radio', { name: 'x2' })).toHaveFocus()
    })
  })

  describe('when given a size and a device', () => {
    it('should expose them for the stylesheet', () => {
      render(<SegmentedSwitchText aria-labelledby="l" options={density} value="x2" onChange={() => {}} size="sm" device="mobile" />)
      const group = screen.getByRole('radiogroup')
      expect(group).toHaveAttribute('data-size', 'sm')
      expect(group).toHaveAttribute('data-device', 'mobile')
      expect(group).toHaveAttribute('aria-labelledby', 'l')
    })
  })
})

describe('SegmentedSwitchIcon', () => {
  const currency = [
    { value: 'mana', label: 'MANA', icon: <svg data-testid="mana" /> },
    { value: 'usd', label: 'USD', icon: <svg data-testid="usd" /> }
  ] as const

  describe('when only icons are shown', () => {
    it('should name each radio by its label and hide the icon from assistive technology', () => {
      render(<SegmentedSwitchIcon aria-label="Currency" options={currency} value="usd" onChange={() => {}} />)
      expect(screen.getByRole('radio', { name: 'USD' })).toHaveAttribute('aria-checked', 'true')
      expect(screen.queryByText('MANA')).not.toBeInTheDocument()
      expect(screen.getByTestId('mana').parentElement).toHaveAttribute('aria-hidden', 'true')
    })

    it("should mark the group icon-only, which takes Figma's fixed width", () => {
      render(<SegmentedSwitchIcon aria-label="Currency" options={currency} value="usd" onChange={() => {}} />)
      expect(screen.getByRole('radiogroup')).toHaveAttribute('data-icon-only', 'true')
    })
  })

  describe('when labels are shown', () => {
    it('should show the label text and no icon with display="label"', () => {
      render(<SegmentedSwitchIcon aria-label="Currency" options={currency} value="mana" onChange={() => {}} display="label" />)
      expect(screen.getByText('MANA')).toBeInTheDocument()
      expect(screen.queryByTestId('mana')).not.toBeInTheDocument()
      expect(screen.getByRole('radio', { name: 'MANA' })).not.toHaveAttribute('aria-label')
    })

    it('should show both with display="both"', () => {
      render(<SegmentedSwitchIcon aria-label="Currency" options={currency} value="mana" onChange={() => {}} display="both" />)
      expect(screen.getByText('USD')).toBeInTheDocument()
      expect(screen.getByTestId('usd')).toBeInTheDocument()
    })

    it('should leave the group unmarked, so it hugs its labels', () => {
      const { rerender } = render(
        <SegmentedSwitchIcon aria-label="Currency" options={currency} value="mana" onChange={() => {}} display="label" />
      )
      expect(screen.getByRole('radiogroup')).not.toHaveAttribute('data-icon-only')
      rerender(<SegmentedSwitchIcon aria-label="Currency" options={currency} value="mana" onChange={() => {}} display="both" />)
      expect(screen.getByRole('radiogroup')).not.toHaveAttribute('data-icon-only')
    })
  })

  describe('when an option is chosen with the keyboard', () => {
    it('should report its value', async () => {
      const onChange = vi.fn()
      render(<SegmentedSwitchIcon aria-label="Currency" options={currency} value="mana" onChange={onChange} />)
      await userEvent.tab()
      await userEvent.keyboard('{ArrowLeft}')
      expect(onChange).toHaveBeenCalledWith('usd')
    })
  })
})

const sheet = postcss.parse(readFileSync(join(__dirname, 'SegmentedSwitch.module.css'), 'utf8'))
/** Whitespace-insensitive form of a selector, media query or value, so formatting never changes what a test reads. */
const squash = (text: string) => text.replace(/\s+/g, ' ').replace(/\s*([(),:])\s*/g, '$1').trim()
/**
 * The values `selector` declares for each property `matches` accepts, in source order, outside media queries or
 * inside `@media <media>`, compared whitespace-insensitively.
 */
const declarations = (selector: string, matches: (prop: string) => boolean, media?: string): string[] => {
  const values: string[] = []
  sheet.walkRules((rule: Rule) => {
    const parent = rule.parent?.type === 'atrule' ? (rule.parent as AtRule) : undefined
    const inMedia = parent?.name === 'media' ? squash(parent.params) : undefined
    if (inMedia !== (media && squash(media)) || !rule.selectors.some((s) => squash(s) === squash(selector))) return
    rule.walkDecls((decl) => {
      if (matches(decl.prop)) values.push(squash(decl.value))
    })
  })
  return values
}
/** The last value `selector` declares for `property`, as `declarations` reads it. */
const declared = (selector: string, property: string, media?: string): string | undefined =>
  declarations(selector, (prop) => prop === property, media).at(-1)
const indicatorOf = (container: HTMLElement) => container.querySelector<HTMLElement>('[role="radiogroup"] > span[aria-hidden="true"]')

describe('SegmentedSwitch indicator', () => {
  describe('when an option is selected', () => {
    it('should draw one pill at the selected index, for the text and the icon variant alike', () => {
      const { container, rerender } = render(<Density />)
      expect(container.querySelectorAll('[role="radiogroup"] > span[aria-hidden="true"]')).toHaveLength(1)
      expect(indicatorOf(container)?.style.getPropertyValue('--ss-index')).toBe('0')
      expect(indicatorOf(container)?.style.getPropertyValue('--ss-count')).toBe('2')
      rerender(
        <SegmentedSwitchIcon
          aria-label="Currency"
          options={[
            { value: 'mana', label: 'MANA', icon: <svg /> },
            { value: 'usd', label: 'USD', icon: <svg /> }
          ]}
          value="usd"
          onChange={() => {}}
        />
      )
      expect(indicatorOf(container)?.style.getPropertyValue('--ss-index')).toBe('1')
    })
  })

  describe('when the other option is clicked', () => {
    it('should move the pill to it', async () => {
      const { container } = render(<Density />)
      await userEvent.click(screen.getByRole('radio', { name: 'x3' }))
      expect(indicatorOf(container)?.style.getPropertyValue('--ss-index')).toBe('1')
    })
  })

  describe('when the selection moves with the keyboard', () => {
    it('should move the pill with it, including the wrap back to the first option', async () => {
      const { container } = render(<Density />)
      await userEvent.tab()
      await userEvent.keyboard('{ArrowRight}')
      expect(indicatorOf(container)?.style.getPropertyValue('--ss-index')).toBe('1')
      await userEvent.keyboard('{ArrowRight}')
      expect(indicatorOf(container)?.style.getPropertyValue('--ss-index')).toBe('0')
    })
  })

  describe('when the value matches no option', () => {
    it('should draw no pill, and draw it once a value is chosen', async () => {
      function Unselected() {
        const [value, setValue] = useState<'x2' | 'x3'>('x4' as 'x2')
        return <SegmentedSwitchText aria-label="Grid density" options={density} value={value} onChange={setValue} />
      }
      const { container } = render(<Unselected />)
      expect(indicatorOf(container)).toBeNull()
      await userEvent.click(screen.getByRole('radio', { name: 'x3' }))
      expect(indicatorOf(container)?.style.getPropertyValue('--ss-index')).toBe('1')
    })
  })

  describe('when given a single option', () => {
    it('should size the pill for one column', () => {
      const { container } = render(
        <SegmentedSwitchText aria-label="Grid density" options={[density[0]] as never} value="x2" onChange={() => {}} />
      )
      expect(indicatorOf(container)?.style.getPropertyValue('--ss-index')).toBe('0')
      expect(indicatorOf(container)?.style.getPropertyValue('--ss-count')).toBe('1')
    })
  })

  describe('the stylesheet', () => {
    it('should register the index so the pill slides, and transition only the index', () => {
      let registered: Record<string, string> | undefined
      sheet.walkAtRules('property', (rule) => {
        if (rule.params !== '--ss-index') return
        registered = {}
        rule.walkDecls((decl) => {
          registered![decl.prop] = decl.value
        })
      })
      expect(registered).toEqual({ syntax: "'<number>'", inherits: 'false', 'initial-value': '0' })
      expect(declared('.indicator', 'transition')).toBe(squash('--ss-index 200ms ease-out'))
      expect(declared('.indicator', 'inset-inline-start')).toContain(squash('calc(var(--ss-pad) + var(--ss-index) *'))
      expect(declared('.option', 'transition')).toBe(squash('color 200ms ease-out'))
    })

    it('should keep the columns equal, which the pill is computed from, by never shrinking below the content', () => {
      expect(declared('.root', 'grid-auto-columns')).toBe('1fr')
      expect(declared('.root', 'min-width')).toBe('max-content')
    })

    it('should not paint the selected option itself, so the pill is the only background that moves', () => {
      expect(declarations(".option[aria-checked='true']", (prop) => prop.startsWith('background'))).toEqual([])
    })

    it('should turn every transition off when the user prefers reduced motion', () => {
      expect(declared('.indicator', 'transition', '(prefers-reduced-motion: reduce)')).toBe('none')
      expect(declared('.option', 'transition', '(prefers-reduced-motion: reduce)')).toBe('none')
    })

    it('should turn the pill and label transitions off in forced colors, where the selected label switches to HighlightText at once', () => {
      expect(declared('.indicator', 'background', '(forced-colors: active)')).toBe('Highlight')
      expect(declared('.indicator', 'transition', '(forced-colors: active)')).toBe('none')
      expect(declared('.option', 'transition', '(forced-colors: active)')).toBe('none')
    })
  })
})
