import { useState } from 'react'
import { act, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { renderToString } from 'react-dom/server'
import { describe, expect, it, vi } from 'vitest'
import { Dropdown, type DropdownOption } from './Dropdown'

const SORTS: DropdownOption[] = [
  { value: 'newest', label: 'Newest' },
  { value: 'cheapest', label: 'Cheapest' },
  { value: 'most_expensive', label: 'Most expensive' },
  { value: 'name', label: 'Name' }
]
const RARITIES: DropdownOption[] = [
  { value: 'common', label: 'Common' },
  { value: 'rare', label: 'Rare' },
  { value: 'epic', label: 'Epic' }
]

function Single({
  onChange = () => {},
  start = 'newest',
  options = SORTS
}: {
  onChange?: (next: string) => void
  start?: string | null
  options?: DropdownOption[]
}) {
  const [value, setValue] = useState(start)
  return (
    <>
      <Dropdown
        label="Sort by"
        options={options}
        value={value}
        placeholder="Choose"
        onChange={(next) => {
          setValue(next)
          onChange(next)
        }}
      />
      <button type="button">Outside</button>
    </>
  )
}

function Multiple({ onChange = () => {} }: { onChange?: (next: string[]) => void }) {
  const [value, setValue] = useState<string[]>([])
  return (
    <Dropdown
      multiple
      label="Rarity"
      options={RARITIES}
      value={value}
      placeholder="All"
      onChange={(next) => {
        setValue(next)
        onChange(next)
      }}
    />
  )
}

const combobox = (name = 'Sort by') => screen.getByRole('combobox', { name })
const option = (name: string) => screen.getByRole('option', { name })
const active = () => document.getElementById(combobox().getAttribute('aria-activedescendant') ?? '')

describe('Dropdown', () => {
  describe('when rendered closed', () => {
    it('is a named combobox that shows the chosen option and controls a hidden listbox', () => {
      render(<Single />)
      const control = combobox()
      expect(control).toHaveTextContent('Newest')
      expect(control).toHaveAttribute('aria-expanded', 'false')
      expect(control).toHaveAttribute('aria-haspopup', 'listbox')
      expect(document.getElementById(control.getAttribute('aria-controls')!)).toHaveAttribute('role', 'listbox')
      expect(screen.queryByRole('listbox')).toBeNull()
      expect(screen.getByText('Sort by')).toBeVisible()
    })

    it('shows the placeholder while nothing is chosen', () => {
      render(<Single start={null} />)
      expect(combobox()).toHaveTextContent('Choose')
    })

    it('keeps the name when the label is visually hidden', () => {
      render(<Dropdown label="Sort by" labelHidden options={SORTS} value="name" onChange={() => {}} />)
      expect(combobox()).toHaveTextContent('Name')
    })

    it('takes an id for a label element outside it, which presses the control and leaves its name alone', async () => {
      render(
        <>
          <label htmlFor="sort">Order</label>
          <Dropdown label="Sort by" labelHidden controlId="sort" options={SORTS} value="name" onChange={() => {}} />
        </>
      )
      const control = screen.getByRole('combobox', { name: 'Sort by' })
      expect(control).toHaveAttribute('id', 'sort')
      await userEvent.click(screen.getByText('Order'))
      expect(control).toHaveAttribute('aria-expanded', 'true')
    })

    it('renders on the server without a browser', () => {
      const html = renderToString(<Dropdown label="Sort by" options={SORTS} value="name" onChange={() => {}} />)
      expect(html).toContain('role="combobox"')
      expect(html).toContain('role="listbox"')
    })

    it('submits the choice with a form under its name', () => {
      render(
        <form data-testid="form">
          <Dropdown multiple name="rarity" label="Rarity" options={RARITIES} value={['rare', 'epic']} onChange={() => {}} />
        </form>
      )
      const data = new FormData(screen.getByTestId('form') as HTMLFormElement)
      expect(data.getAll('rarity')).toEqual(['rare', 'epic'])
    })
  })

  describe('when the reader uses a pointer', () => {
    it('opens on a press, chooses the pressed option and closes with the focus on the control', async () => {
      const user = userEvent.setup()
      const change = vi.fn()
      render(<Single onChange={change} />)
      await user.click(combobox())
      expect(combobox()).toHaveAttribute('aria-expanded', 'true')
      expect(within(screen.getByRole('listbox', { name: 'Sort by' })).getAllByRole('option')).toHaveLength(4)
      expect(option('Newest')).toHaveAttribute('aria-selected', 'true')
      await user.click(option('Cheapest'))
      expect(change).toHaveBeenCalledWith('cheapest')
      expect(combobox()).toHaveTextContent('Cheapest')
      expect(combobox()).toHaveAttribute('aria-expanded', 'false')
      expect(combobox()).toHaveFocus()
    })

    it('does not report the option that is already chosen', async () => {
      const user = userEvent.setup()
      const change = vi.fn()
      render(<Single onChange={change} />)
      await user.click(combobox())
      await user.click(option('Newest'))
      expect(change).not.toHaveBeenCalled()
      expect(combobox()).toHaveAttribute('aria-expanded', 'false')
    })

    it('closes on a second press of the control', async () => {
      const user = userEvent.setup()
      render(<Single />)
      await user.click(combobox())
      await user.click(combobox())
      expect(combobox()).toHaveAttribute('aria-expanded', 'false')
    })

    it('closes on a press outside, without a choice', async () => {
      const user = userEvent.setup()
      const change = vi.fn()
      render(<Single onChange={change} />)
      await user.click(combobox())
      await user.click(screen.getByRole('button', { name: 'Outside' }))
      expect(combobox()).toHaveAttribute('aria-expanded', 'false')
      expect(change).not.toHaveBeenCalled()
    })

    it('does not choose an option that is disabled', async () => {
      const user = userEvent.setup()
      const change = vi.fn()
      render(<Single onChange={change} options={[...SORTS, { value: 'rarest', label: 'Rarest', disabled: true }]} />)
      await user.click(combobox())
      expect(option('Rarest')).toHaveAttribute('aria-disabled', 'true')
      await user.click(option('Rarest'))
      expect(change).not.toHaveBeenCalled()
      expect(combobox()).toHaveAttribute('aria-expanded', 'true')
    })
  })

  describe('when the reader uses the keyboard', () => {
    it('opens with the arrow on the chosen option, moves with the arrows and chooses with Enter', async () => {
      const user = userEvent.setup()
      const change = vi.fn()
      render(<Single onChange={change} />)
      await user.tab()
      expect(combobox()).toHaveFocus()
      await user.keyboard('{ArrowDown}')
      expect(combobox()).toHaveAttribute('aria-expanded', 'true')
      expect(active()).toBe(option('Newest'))
      await user.keyboard('{ArrowDown}{ArrowDown}')
      expect(active()).toBe(option('Most expensive'))
      await user.keyboard('{ArrowUp}')
      expect(active()).toBe(option('Cheapest'))
      await user.keyboard('{Enter}')
      expect(change).toHaveBeenCalledWith('cheapest')
      expect(combobox()).toHaveAttribute('aria-expanded', 'false')
      expect(combobox()).toHaveFocus()
    })

    it('opens with Enter and with Space, and chooses with Space', async () => {
      const user = userEvent.setup()
      const change = vi.fn()
      render(<Single onChange={change} />)
      await user.tab()
      await user.keyboard('{Enter}')
      expect(combobox()).toHaveAttribute('aria-expanded', 'true')
      await user.keyboard('{Escape}')
      await user.keyboard(' ')
      expect(combobox()).toHaveAttribute('aria-expanded', 'true')
      await user.keyboard('{End} ')
      expect(change).toHaveBeenCalledWith('name')
    })

    it('goes to the first and last option with Home and End, and stops at the ends', async () => {
      const user = userEvent.setup()
      render(<Single />)
      await user.tab()
      await user.keyboard('{ArrowDown}{End}')
      expect(active()).toBe(option('Name'))
      await user.keyboard('{ArrowDown}')
      expect(active()).toBe(option('Name'))
      await user.keyboard('{Home}{ArrowUp}')
      expect(active()).toBe(option('Newest'))
    })

    it('passes over an option that is disabled', async () => {
      const user = userEvent.setup()
      render(
        <Single
          options={SORTS.map((entry) => (entry.value === 'cheapest' ? { ...entry, disabled: true } : entry))}
        />
      )
      await user.tab()
      await user.keyboard('{ArrowDown}{ArrowDown}')
      expect(active()).toBe(option('Most expensive'))
      await user.keyboard('{ArrowDown}{ArrowUp}{ArrowUp}')
      expect(active()).toBe(option('Newest'))
    })

    it('goes to the option that starts with the typed letters', async () => {
      const user = userEvent.setup()
      render(<Single />)
      await user.tab()
      await user.keyboard('m')
      expect(combobox()).toHaveAttribute('aria-expanded', 'true')
      expect(active()).toBe(option('Most expensive'))
      await user.keyboard('{End}n')
      expect(active()).toBe(option('Newest'))
      await user.keyboard('a')
      expect(active()).toBe(option('Name'))
    })

    it('cycles through repeated initials, skipping disabled options and wrapping', async () => {
      const user = userEvent.setup()
      render(<Single options={[SORTS[0]!, { value: 'none', label: 'None', disabled: true }, SORTS[3]!]} />)
      await user.tab()
      await user.keyboard('n')
      expect(active()).toBe(option('Newest'))
      await user.keyboard('n')
      expect(active()).toBe(option('Name'))
      await user.keyboard('n')
      expect(active()).toBe(option('Newest'))
    })

    it('includes a space in a multi-word search without committing the choice', async () => {
      const user = userEvent.setup()
      const change = vi.fn()
      render(<Single onChange={change} options={[{ value: 'ny', label: 'New York' }, { value: 'nd', label: 'New Delhi' }]} />)
      await user.tab()
      await user.keyboard('new d')
      expect(active()).toBe(option('New Delhi'))
      expect(change).not.toHaveBeenCalled()
      await user.keyboard('{Enter}')
      expect(change).toHaveBeenCalledWith('nd')
    })

    it('should keep the full phrase when Shift is pressed between words', async () => {
      const user = userEvent.setup()
      const change = vi.fn()
      render(
        <Single
          onChange={change}
          options={[
            { value: 'delhi', label: 'New Delhi' },
            { value: 'york', label: 'New York' }
          ]}
        />
      )

      await user.tab()
      await user.keyboard('new {Shift>}Y{/Shift}ork{Enter}')
      expect(change).toHaveBeenCalledWith('york')
    })

    it('opens and dismisses with Alt+Arrow without committing the highlighted option', async () => {
      const user = userEvent.setup()
      const change = vi.fn()
      render(<Single onChange={change} />)
      await user.tab()
      await user.keyboard('{Alt>}{ArrowDown}{/Alt}{ArrowDown}')
      expect(active()).toBe(option('Cheapest'))
      await user.keyboard('{Alt>}{ArrowUp}{/Alt}')
      expect(combobox()).toHaveAttribute('aria-expanded', 'false')
      expect(combobox()).toHaveFocus()
      expect(change).not.toHaveBeenCalled()
    })

    it('supports keyboard input after a click without native pointer focus', async () => {
      const user = userEvent.setup()
      const change = vi.fn()
      render(<Single onChange={change} />)
      await user.click(screen.getByRole('button', { name: 'Outside' }))
      combobox().addEventListener('mousedown', event => event.preventDefault(), { once: true })
      await user.click(combobox())
      expect(combobox()).toHaveFocus()
      await user.keyboard('{ArrowDown}{Enter}')
      expect(change).toHaveBeenCalledWith('cheapest')
    })

    it('closes on Escape without a choice, keeps the focus and keeps the key from the page', async () => {
      const user = userEvent.setup()
      const change = vi.fn()
      const page = vi.fn()
      render(
        <div onKeyDown={page}>
          <Single onChange={change} />
        </div>
      )
      await user.tab()
      await user.keyboard('{ArrowDown}{ArrowDown}{Escape}')
      expect(combobox()).toHaveAttribute('aria-expanded', 'false')
      expect(combobox()).toHaveFocus()
      expect(change).not.toHaveBeenCalled()
      expect(page.mock.calls.some(([event]) => event.key === 'Escape')).toBe(false)
    })

    it('closes when Tab moves the focus on', async () => {
      const user = userEvent.setup()
      render(<Single />)
      await user.tab()
      await user.keyboard('{ArrowDown}')
      await user.tab()
      expect(screen.getByRole('button', { name: 'Outside' })).toHaveFocus()
      expect(combobox()).toHaveAttribute('aria-expanded', 'false')
    })
  })

  describe('when several options can be chosen', () => {
    it('marks the listbox, toggles each option and stays open', async () => {
      const user = userEvent.setup()
      const change = vi.fn()
      render(<Multiple onChange={change} />)
      const control = combobox('Rarity')
      expect(control).toHaveTextContent('All')
      await user.click(control)
      expect(screen.getByRole('listbox')).toHaveAttribute('aria-multiselectable', 'true')
      await user.click(option('Epic'))
      await user.click(option('Common'))
      expect(change).toHaveBeenLastCalledWith(['common', 'epic'])
      expect(control).toHaveAttribute('aria-expanded', 'true')
      expect(control).toHaveTextContent('Common, Epic')
      await user.click(option('Epic'))
      expect(change).toHaveBeenLastCalledWith(['common'])
      expect(option('Epic')).toHaveAttribute('aria-selected', 'false')
    })

    it('toggles with Space and Enter from the keyboard', async () => {
      const user = userEvent.setup()
      const change = vi.fn()
      render(<Multiple onChange={change} />)
      await user.tab()
      await user.keyboard('{ArrowDown} {ArrowDown}{Enter}')
      expect(change).toHaveBeenLastCalledWith(['common', 'rare'])
      expect(combobox('Rarity')).toHaveAttribute('aria-expanded', 'true')
    })

    it('should retain unavailable selections when a visible option is toggled', async () => {
      const user = userEvent.setup()
      const change = vi.fn()
      const visible = RARITIES.filter((entry) => entry.value !== 'rare')
      function Filtered() {
        const [selection, setSelection] = useState(['common', 'rare'])
        return (
          <form aria-label="Filters">
            <Dropdown
              multiple
              label="Rarity"
              name="rarity"
              options={visible}
              value={selection}
              onChange={(next) => {
                setSelection(next)
                change(next)
              }}
            />
          </form>
        )
      }
      render(<Filtered />)

      await user.click(combobox('Rarity'))
      await user.click(option('Epic'))
      expect(change).toHaveBeenLastCalledWith(['common', 'epic', 'rare'])
      const form = screen.getByRole<HTMLFormElement>('form', { name: 'Filters' })
      expect(new FormData(form).getAll('rarity')).toEqual(['common', 'epic', 'rare'])

      await user.click(option('Common'))
      expect(change).toHaveBeenLastCalledWith(['epic', 'rare'])
    })

    it('shows the caller text for the chosen options', () => {
      render(
        <Dropdown
          multiple
          label="Rarity"
          options={RARITIES}
          value={['rare', 'epic']}
          valueText={(chosen) => `${chosen.length} chosen`}
          onChange={() => {}}
        />
      )
      expect(combobox('Rarity')).toHaveTextContent('2 chosen')
    })
  })

  describe('when dark', () => {
    it('marks the variant, which is light unless asked', () => {
      const { container, rerender } = render(<Dropdown label="Sort by" options={SORTS} value="name" onChange={() => {}} />)
      expect(container.firstElementChild).toHaveAttribute('data-variant', 'light')
      rerender(<Dropdown variant="dark" label="Sort by" options={SORTS} value="name" onChange={() => {}} />)
      expect(container.firstElementChild).toHaveAttribute('data-variant', 'dark')
    })

    it('keeps the listbox, the chosen option and the keyboard of the light one', async () => {
      const user = userEvent.setup()
      const onChange = vi.fn()
      render(<Dropdown variant="dark" label="Sort by" labelHidden options={SORTS} value="newest" onChange={onChange} />)
      await user.click(combobox())
      expect(screen.getByRole('option', { name: 'Newest' })).toHaveAttribute('aria-selected', 'true')
      await user.keyboard('{ArrowDown}{Enter}')
      expect(onChange).toHaveBeenCalledWith('cheapest')
      expect(screen.queryByRole('listbox')).toBeNull()
    })

    it('closes on Escape without a choice', async () => {
      const user = userEvent.setup()
      const onChange = vi.fn()
      render(<Dropdown variant="dark" label="Sort by" options={SORTS} value="newest" onChange={onChange} />)
      await user.click(combobox())
      await user.keyboard('{ArrowDown}{Escape}')
      expect(screen.queryByRole('listbox')).toBeNull()
      expect(onChange).not.toHaveBeenCalled()
      expect(combobox()).toHaveFocus()
    })
  })

  describe('when secondary', () => {
    it('shows its label inside the trigger, before the value, and keeps it as the field name', () => {
      const { container } = render(
        <Dropdown variant="secondary" label="Sort by" options={SORTS} value="cheapest" onChange={() => {}} />
      )
      expect(container.firstElementChild).toHaveAttribute('data-variant', 'secondary')
      expect(combobox('Sort by')).toHaveTextContent('Sort byCheapest')
    })

    it('keeps the listbox and the keyboard of the other variants, with a check on the chosen option', async () => {
      const user = userEvent.setup()
      const onChange = vi.fn()
      render(<Dropdown variant="secondary" label="Sort by" options={SORTS} value="newest" onChange={onChange} />)
      await user.click(combobox('Sort by'))
      const chosen = screen.getByRole('option', { name: 'Newest' })
      expect(chosen).toHaveAttribute('aria-selected', 'true')
      expect(chosen.querySelector('svg')).not.toBeNull()
      await user.keyboard('{ArrowDown}{Enter}')
      expect(onChange).toHaveBeenCalledWith('cheapest')
      expect(screen.queryByRole('listbox')).toBeNull()
    })

    it('hides the label inside the trigger with labelHidden and keeps it as the accessible name', () => {
      render(<Dropdown variant="secondary" label="Sort by" labelHidden options={SORTS} value="cheapest" onChange={() => {}} />)
      expect(combobox('Sort by')).toHaveTextContent(/^Cheapest$/)
    })

    it('shows the chosen value, not the placeholder, once a value is chosen', () => {
      render(
        <Dropdown variant="secondary" label="Sort by" placeholder="Choose" options={SORTS} value="cheapest" onChange={() => {}} />
      )
      expect(combobox('Sort by')).toHaveTextContent('Sort byCheapest')
      expect(combobox('Sort by')).not.toHaveTextContent('Choose')
    })

    it('reports expanded only while the list is open, closing on Escape, a choice and an outside press', async () => {
      const user = userEvent.setup()
      render(
        <>
          <Dropdown variant="secondary" label="Sort by" options={SORTS} value="newest" onChange={() => {}} />
          <button type="button">Outside</button>
        </>
      )
      const trigger = combobox('Sort by')
      expect(trigger).toHaveAttribute('aria-expanded', 'false')
      await user.click(trigger)
      expect(trigger).toHaveAttribute('aria-expanded', 'true')
      await user.keyboard('{Escape}')
      expect(trigger).toHaveAttribute('aria-expanded', 'false')
      expect(trigger).toHaveFocus()
      await user.keyboard('{Enter}')
      expect(trigger).toHaveAttribute('aria-expanded', 'true')
      await user.click(option('Cheapest'))
      expect(trigger).toHaveAttribute('aria-expanded', 'false')
      await user.click(trigger)
      await user.click(screen.getByRole('button', { name: 'Outside' }))
      expect(trigger).toHaveAttribute('aria-expanded', 'false')
    })
  })

  describe('when semi-transparent', () => {
    it('draws its own field and chevron over the dark list, with the same listbox and keyboard', async () => {
      const user = userEvent.setup()
      const onChange = vi.fn()
      const { container } = render(
        <Dropdown variant="semiTransparent" label="Sort listings" labelHidden options={SORTS} value="newest" onChange={onChange} />
      )
      expect(container.firstElementChild).toHaveAttribute('data-variant', 'semiTransparent')
      // Figma's 16px chevron, not the dark variant's caret.
      expect(combobox('Sort listings').querySelector('svg[viewBox="0 0 16 16"]')).not.toBeNull()
      await user.click(combobox('Sort listings'))
      expect(screen.getByRole('option', { name: 'Newest' })).toHaveAttribute('aria-selected', 'true')
      await user.keyboard('{ArrowDown}{Enter}')
      expect(onChange).toHaveBeenCalledWith('cheapest')
    })
  })

  describe('when disabled', () => {
    it('closes the list and omits its value from the form', async () => {
      const user = userEvent.setup()
      const field = (disabled: boolean) => (
        <form aria-label="Preferences">
          <Dropdown name="sort" label="Sort by" options={SORTS} value="newest" disabled={disabled} onChange={() => {}} />
        </form>
      )
      const { rerender } = render(field(false))
      await user.click(combobox())
      expect(screen.getByRole('listbox')).toBeVisible()
      rerender(field(true))
      expect(screen.queryByRole('listbox')).toBeNull()
      expect(new FormData(screen.getByRole<HTMLFormElement>('form')).has('sort')).toBe(false)
      rerender(field(false))
      expect(combobox()).toHaveAttribute('aria-expanded', 'false')
    })

    it('is a disabled native control that does not open', async () => {
      const user = userEvent.setup()
      render(<Dropdown label="Sort by" options={SORTS} value="newest" disabled onChange={() => {}} />)
      expect(combobox()).toBeDisabled()
      await user.click(combobox())
      expect(combobox()).toHaveAttribute('aria-expanded', 'false')
    })
  })

  describe('when it has help', () => {
    it('should close the list and leave Escape with the help button after focus moves there', async () => {
      const user = userEvent.setup()
      render(
        <Dropdown
          label="Sort by"
          help="Items not for sale have no price."
          options={SORTS}
          value="newest"
          onChange={() => {}}
        />
      )
      const control = combobox()
      const help = screen.getByRole('button', { name: 'More information' })
      await user.click(control)
      act(() => help.focus())
      expect(screen.queryByRole('listbox')).toBeNull()

      await user.keyboard('{Enter}{Escape}')
      expect(help).toHaveAttribute('aria-expanded', 'false')
      expect(help).toHaveFocus()
      await user.tab()
      expect(control).toHaveFocus()
      expect(control).toHaveAttribute('aria-expanded', 'false')
    })

    it('should replace the open list with help when a pointer does not move focus', async () => {
      const user = userEvent.setup()
      render(
        <Dropdown
          label="Sort by"
          help="Items not for sale have no price."
          options={SORTS}
          value="newest"
          onChange={() => {}}
        />
      )
      const help = screen.getByRole('button', { name: 'More information' })
      await user.click(combobox())
      help.addEventListener('mousedown', (event) => event.preventDefault(), { once: true })

      await user.click(help)
      expect(screen.queryByRole('listbox')).toBeNull()
      expect(help).toHaveAttribute('aria-expanded', 'true')
    })

    it('describes the control, and shows the text from the help button until Escape', async () => {
      const user = userEvent.setup()
      render(
        <Dropdown label="Sort by" help="Items not for sale have no price." options={SORTS} value="newest" disabled onChange={() => {}} />
      )
      expect(combobox()).toHaveAccessibleDescription('Items not for sale have no price.')
      const help = screen.getByRole('button', { name: 'More information' })
      expect(help).toHaveAttribute('aria-expanded', 'false')
      await user.click(help)
      expect(help).toHaveAttribute('aria-expanded', 'true')
      expect(document.getElementById(help.getAttribute('aria-controls')!)).toBeVisible()
      await user.keyboard('{Escape}')
      expect(help).toHaveAttribute('aria-expanded', 'false')
      expect(help).toHaveFocus()
    })
  })

  describe('when the focus leaves its open help', () => {
    it('closes the help text', async () => {
      const user = userEvent.setup()
      render(
        <>
          <Dropdown label="Sort by" help="Items not for sale have no price." options={SORTS} value="newest" onChange={() => {}} />
          <button type="button">Outside</button>
        </>
      )
      const help = screen.getByRole('button', { name: 'More information' })
      await user.click(help)
      expect(help).toHaveAttribute('aria-expanded', 'true')
      await user.tab()
      expect(combobox()).toHaveFocus()
      expect(help).toHaveAttribute('aria-expanded', 'false')
    })
  })

  describe('when the open list would pass the edge of the viewport', () => {
    it('moves the list back inside, a gutter from the edge', async () => {
      const user = userEvent.setup()
      const rect = (left: number, width: number) =>
        ({ left, right: left + width, top: 0, bottom: 40, width, height: 40, x: left, y: 0, toJSON: () => ({}) }) as DOMRect
      Object.defineProperty(document.documentElement, 'clientWidth', { configurable: true, value: 390 })
      Object.defineProperty(document.documentElement, 'clientHeight', { configurable: true, value: 800 })
      const measure = vi
        .spyOn(HTMLElement.prototype, 'getBoundingClientRect')
        .mockImplementation(function (this: HTMLElement) {
          return this.getAttribute('role') === 'listbox' ? rect(200, 344) : rect(200, 150)
        })
      render(<Single />)
      await user.click(combobox())
      // 200 + 344 passes 390 - 16 by 170, and the list can go no further left than the 16px gutter.
      expect(screen.getByRole('listbox').style.getPropertyValue('--dropdown-shift')).toBe('-170px')
      measure.mockRestore()
    })
  })
})

describe('when the Dropdown is the white dropdown-field', () => {
  it('keeps the chosen value visible and the control disabled when disabled', () => {
    render(<Dropdown variant="white" label="Sort by" options={SORTS} value="cheapest" disabled onChange={() => {}} />)
    expect(combobox('Sort by')).toBeDisabled()
    expect(combobox('Sort by')).toHaveTextContent('Cheapest')
  })

  it('shows the placeholder only while nothing is chosen, and nothing when no placeholder is given', () => {
    const { rerender } = render(
      <Dropdown variant="white" label="Sort by" placeholder="Choose" options={SORTS} value={null} disabled onChange={() => {}} />
    )
    expect(combobox('Sort by')).toHaveTextContent('Choose')
    rerender(<Dropdown variant="white" label="Sort by" options={SORTS} value={null} disabled onChange={() => {}} />)
    expect(combobox('Sort by')).toHaveTextContent(/^$/)
  })

  const MEMBERSHIP: DropdownOption[] = [
    { value: 'public', label: 'Public', detail: 'Anyone can become a member' },
    { value: 'private', label: 'Private', detail: 'Membership by request' }
  ]

  it('should name the trigger with an element label and describe it with the description', () => {
    render(
      <Dropdown
        variant="white"
        label={
          <span>
            Membership <span aria-hidden="true">*</span>
          </span>
        }
        description="Who can join"
        options={MEMBERSHIP}
        value="public"
        onChange={() => {}}
      />
    )
    const trigger = screen.getByRole('combobox', { name: 'Membership' })
    expect(trigger).toHaveAccessibleDescription('Who can join')
    expect(trigger).toHaveTextContent('Public Anyone can become a member')
  })

  it('should list each option with its detail and choose one', async () => {
    const onChange = vi.fn()
    render(<Dropdown variant="white" label="Membership" options={MEMBERSHIP} value="public" onChange={onChange} />)
    await userEvent.click(screen.getByRole('combobox', { name: 'Membership' }))
    const list = screen.getByRole('listbox')
    const option = within(list).getByRole('option', { name: /^Private/ })
    expect(option).toHaveTextContent('Private Membership by request')
    expect(option).toHaveAttribute('aria-selected', 'false')
    await userEvent.click(option)
    expect(onChange).toHaveBeenCalledWith('private')
  })

  it('should leave the detail out of every other variant', () => {
    render(<Dropdown label="Membership" options={MEMBERSHIP} value="public" onChange={() => {}} />)
    expect(screen.getByRole('combobox', { name: 'Membership' })).toHaveTextContent(/^Public$/)
  })
})
