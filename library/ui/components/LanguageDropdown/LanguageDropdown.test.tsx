import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { useState } from 'react'
import { render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it, vi } from 'vitest'
import { LanguageDropdown, type LanguageOption } from './LanguageDropdown'

const LANGUAGES: LanguageOption[] = [
  { code: 'en', label: 'English', flag: '/flags/en.svg' },
  { code: 'es', label: 'Español', flag: '/flags/es.svg' },
  { code: 'fr', label: 'Français' }
]

function Selector({ start = 'en', onChange = () => {} }: { start?: string; onChange?: (code: string) => void }) {
  const [value, setValue] = useState(start)
  return (
    <LanguageDropdown
      languages={LANGUAGES}
      value={value}
      label={(current) => `Change language: ${current}`}
      onChange={(code) => {
        setValue(code)
        onChange(code)
      }}
    />
  )
}

describe('LanguageDropdown', () => {
  it('names the trigger with the current language and shows its flag', () => {
    const { container } = render(<Selector start="es" />)
    const trigger = screen.getByRole('combobox', { name: 'Change language: Español' })
    expect(trigger).toHaveTextContent('Español')
    expect(trigger.querySelector('img')).toHaveAttribute('src', '/flags/es.svg')
    expect(container.firstElementChild).toHaveAttribute('data-variant', 'language')
  })

  it('lists every supported language with its flag and marks the current one', async () => {
    render(<Selector />)
    await userEvent.click(screen.getByRole('combobox'))
    const options = within(screen.getByRole('listbox')).getAllByRole('option')
    expect(options.map((option) => option.textContent)).toEqual(['English', 'Español', 'Français'])
    expect(options[0]).toHaveAttribute('aria-selected', 'true')
    expect(options[1]?.querySelector('img')).toHaveAttribute('src', '/flags/es.svg')
    expect(options[2]?.querySelector('img')).toBeNull()
  })

  it('picks a language with the keyboard and closes', async () => {
    const onChange = vi.fn()
    render(<Selector onChange={onChange} />)
    const trigger = screen.getByRole('combobox')
    trigger.focus()
    await userEvent.keyboard('{ArrowDown}{ArrowDown}{Enter}')
    expect(onChange).toHaveBeenCalledWith('es')
    expect(screen.getByRole('listbox', { hidden: true })).not.toBeVisible()
    expect(screen.getByRole('combobox', { name: 'Change language: Español' })).toHaveFocus()
  })

  it('wraps the arrow keys from the last language to the first and back', async () => {
    const onChange = vi.fn()
    render(<Selector start="fr" onChange={onChange} />)
    screen.getByRole('combobox').focus()
    await userEvent.keyboard('{ArrowDown}{ArrowDown}{Enter}')
    expect(onChange).toHaveBeenLastCalledWith('en')
    await userEvent.keyboard('{ArrowDown}{ArrowUp}{Enter}')
    expect(onChange).toHaveBeenLastCalledWith('fr')
  })

  it('does not report the language that is already chosen', async () => {
    const onChange = vi.fn()
    render(<Selector onChange={onChange} />)
    await userEvent.click(screen.getByRole('combobox'))
    await userEvent.click(screen.getByRole('option', { name: 'English' }))
    expect(onChange).not.toHaveBeenCalled()
  })

  it('closes on Escape without changing the language', async () => {
    const onChange = vi.fn()
    render(<Selector onChange={onChange} />)
    await userEvent.click(screen.getByRole('combobox'))
    await userEvent.keyboard('{ArrowDown}{Escape}')
    expect(screen.getByRole('combobox')).toHaveAttribute('aria-expanded', 'false')
    expect(onChange).not.toHaveBeenCalled()
  })

  it('falls back to the code and chooses nothing for an unsupported value', () => {
    render(<Selector start="de" />)
    const trigger = screen.getByRole('combobox', { name: 'Change language: de' })
    expect(trigger).toHaveTextContent('de')
    expect(trigger.querySelector('img')).toBeNull()
    expect(screen.getAllByRole('option', { hidden: true }).every((option) => option.getAttribute('aria-selected') === 'false')).toBe(true)
  })

  it('animates the list and chevron, and turns the motion off under reduced motion', () => {
    const css = readFileSync(join(process.cwd(), 'components/Dropdown/Dropdown.module.css'), 'utf8')
    const list = /\.root\[data-variant='language'\] \.list,[^{]*\{([^}]*)\}/.exec(css)?.[1] ?? ''
    expect(list).toMatch(/transition:\s*opacity \d+ms ease,\s*transform \d+ms ease,\s*display \d+ms allow-discrete/)
    expect(css).toMatch(/@starting-style \{\s*\.root\[data-variant='language'\] \.list:not\(\[hidden\]\) \{\s*opacity: 0;/)
    const closed = /\.root\[data-variant='language'\] \.list\[hidden\] \{([^}]*)\}/.exec(css)?.[1] ?? ''
    expect(closed).toMatch(/pointer-events: none;\s*opacity: 0;\s*transform: translate\(var\(--dropdown-shift, 0px\), 4px\)/)
    expect(/\.control\[aria-expanded='true'\] \.languageChevron \{([^}]*)\}/.exec(css)?.[1]).toMatch(/rotate\(180deg\)/)
    expect(/\n {2}\.languageChevron \{([^}]*)\}/.exec(css)?.[1]).toMatch(/transition: transform/)
    const reduced = [...css.matchAll(/@media \(prefers-reduced-motion: reduce\) \{([\s\S]*?)\n {2}\}/g)].map((m) => m[1]).join('\n')
    expect(reduced).toMatch(/\.languageChevron,\s*\.root\[data-variant='language'\] \.list \{\s*transition: none;/)
  })
})
