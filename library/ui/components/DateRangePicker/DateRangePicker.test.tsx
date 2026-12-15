import { act, render, screen, within } from '@testing-library/react'
import userEvent, { type UserEvent } from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { DateRangeDropdown, DateRangePicker, DateRangePickerMobile, formatDateRange } from './DateRangePicker'

describe('DateRangePickerMobile', () => {
  const apply = vi.fn()
  const cancel = vi.fn()
  let user: UserEvent

  beforeEach(() => {
    apply.mockClear()
    cancel.mockClear()
    user = userEvent.setup()
    render(
      <DateRangePickerMobile
        value={{ start: '2026-10-06', end: '2026-10-10' }}
        locale="en-US"
        max="2026-10-26"
        onApply={apply}
        onCancel={cancel}
      />
    )
  })

  describe('when a new interval starts', () => {
    beforeEach(async () => {
      await user.click(screen.getByRole('button', { name: 'Tuesday, October 20, 2026' }))
    })

    it('should require a second endpoint and submit earlier dates first', async () => {
      expect(screen.getByRole('button', { name: 'Apply' })).toBeDisabled()
      await user.click(screen.getByRole('button', { name: 'Thursday, October 15, 2026' }))
      await user.click(screen.getByRole('button', { name: 'Apply' }))
      expect(apply).toHaveBeenCalledWith({ start: '2026-10-15', end: '2026-10-20' })
    })

    it('should not commit the draft when cancelled', async () => {
      await user.click(screen.getByRole('button', { name: 'Cancel' }))
      expect(cancel).toHaveBeenCalledOnce()
      expect(apply).not.toHaveBeenCalled()
    })
  })

  describe('when days exceed the allowed range', () => {
    it('should disable those days and prevent navigation beyond the last month', () => {
      expect(screen.getByRole('button', { name: 'Tuesday, October 27, 2026' })).toBeDisabled()
      expect(screen.getByRole('button', { name: 'Next month' })).toBeDisabled()
    })
  })
})

describe('DateRangePicker', () => {
  describe('when the range ends in the first month that has selectable days', () => {
    it('should open on that month and the next instead of the disabled month before it', () => {
      render(
        <DateRangePicker
          value={{ start: '2026-10-06', end: '2026-10-10' }}
          locale="en-US"
          min="2026-10-05"
          onApply={vi.fn()}
          onCancel={vi.fn()}
        />
      )
      expect(screen.getAllByText(/^[A-Z][a-z]+ 2026$/).map((heading) => heading.textContent)).toEqual(['October 2026', 'November 2026'])
    })
  })

  describe('when the range ends after the last selectable day', () => {
    it('should open the compact calendar on the month of the last selectable day', () => {
      render(
        <DateRangePickerMobile
          value={{ start: '2026-11-02', end: '2026-11-06' }}
          locale="en-US"
          max="2026-10-26"
          onApply={vi.fn()}
          onCancel={vi.fn()}
        />
      )
      expect(screen.getByText(/^[A-Z][a-z]+ 2026$/)).toHaveTextContent('October 2026')
      expect(screen.getByRole('button', { name: 'Monday, October 26, 2026' })).toHaveAttribute('tabindex', '0')
    })
  })

  describe('when the value spans far ahead and openOn names an earlier day', () => {
    it('should open on that day and its month instead of the end of the value', () => {
      render(
        <DateRangePicker
          value={{ start: '2026-10-06', end: '2027-10-06' }}
          openOn="2026-10-06"
          locale="en-US"
          min="2026-10-06"
          max="2027-10-06"
          onApply={vi.fn()}
          onCancel={vi.fn()}
        />
      )
      expect(screen.getAllByText(/^[A-Z][a-z]+ 202[67]$/).map((heading) => heading.textContent)).toEqual(['October 2026', 'November 2026'])
      expect(screen.getByRole('button', { name: 'Tuesday, October 6, 2026' })).toHaveAttribute('tabindex', '0')
    })
  })

  describe('when openOn is not given', () => {
    it('should open on the end of the value', () => {
      render(
        <DateRangePicker
          value={{ start: '2026-10-06', end: '2027-10-06' }}
          locale="en-US"
          min="2026-10-06"
          max="2027-10-06"
          onApply={vi.fn()}
          onCancel={vi.fn()}
        />
      )
      expect(screen.getAllByText(/^[A-Z][a-z]+ 202[67]$/).map((heading) => heading.textContent)).toEqual(['September 2027', 'October 2027'])
    })
  })

  describe('when a day has the keyboard focus', () => {
    let user: UserEvent
    const apply = vi.fn()

    beforeEach(async () => {
      apply.mockClear()
      user = userEvent.setup()
      render(
        <DateRangePicker
          value={{ start: '2026-10-06', end: '2026-10-14' }}
          locale="en-US"
          min="2026-08-01"
          max="2026-10-26"
          onApply={apply}
          onCancel={vi.fn()}
        />
      )
      // Wednesday, the end of the range, is the calendar's only Tab stop.
      act(() => screen.getByRole('button', { name: 'Previous month' }).focus())
      await user.tab()
    })

    const focused = () => document.activeElement?.getAttribute('aria-label')

    it('should keep one Tab stop, on the end of the range', () => {
      expect(focused()).toBe('Wednesday, October 14, 2026')
      expect(document.querySelectorAll('[data-date][tabindex="0"]')).toHaveLength(1)
    })

    it.each([
      ['{ArrowLeft}', 'Tuesday, October 13, 2026'],
      ['{ArrowRight}', 'Thursday, October 15, 2026'],
      ['{ArrowUp}', 'Wednesday, October 7, 2026'],
      ['{ArrowDown}', 'Wednesday, October 21, 2026'],
      ['{Home}', 'Monday, October 12, 2026'],
      ['{End}', 'Sunday, October 18, 2026'],
      ['{PageUp}', 'Monday, September 14, 2026']
    ])('should move the focus with %s', async (keys, day) => {
      await user.keyboard(keys)
      expect(focused()).toBe(day)
    })

    it('should show the month the focus moves into', async () => {
      await user.keyboard('{PageUp}{PageUp}')
      expect(focused()).toBe('Friday, August 14, 2026')
      expect(screen.getAllByText(/^[A-Z][a-z]+ 2026$/).map((heading) => heading.textContent)).toEqual(['August 2026', 'September 2026'])
      await user.keyboard('{PageDown}{PageDown}')
      expect(focused()).toBe('Wednesday, October 14, 2026')
      expect(screen.getAllByText(/^[A-Z][a-z]+ 2026$/).map((heading) => heading.textContent)).toEqual(['September 2026', 'October 2026'])
    })

    it('should stop at the first and the last selectable day', async () => {
      await user.keyboard('{Shift>}{PageDown}{/Shift}')
      expect(focused()).toBe('Monday, October 26, 2026')
      await user.keyboard('{Shift>}{PageUp}{PageUp}{/Shift}')
      expect(focused()).toBe('Saturday, August 1, 2026')
    })

    it('should leave the focus on a month button pressed after a key that leads past the last day', async () => {
      await user.keyboard('{Shift>}{PageDown}{/Shift}{ArrowRight}')
      expect(focused()).toBe('Monday, October 26, 2026')
      await user.click(screen.getByRole('button', { name: 'Previous month' }))
      expect(focused()).toBe('Previous month')
    })

    it('should expose each month as a grid of weeks named by its month and described by its keys', () => {
      const grids = screen.getAllByRole('grid')
      expect(grids).toHaveLength(2)
      expect(grids[0]).toHaveAccessibleName('September 2026')
      const october = grids[1]!
      expect(october).toHaveAccessibleName('October 2026')
      expect(october).toHaveAccessibleDescription(/Arrow keys move between days/)
      const rows = within(october).getAllByRole('row')
      // October 2026 starts on a Thursday: a header row and five weeks.
      expect(rows).toHaveLength(6)
      expect(within(rows[0]!).getAllByRole('columnheader').map((header) => header.getAttribute('aria-label'))).toEqual(['Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday', 'Sunday'])
      expect(within(rows[1]!).getAllByRole('gridcell')).toHaveLength(7)
      expect(within(rows[1]!).getAllByRole('gridcell')[3]).toContainElement(screen.getByRole('button', { name: 'Thursday, October 1, 2026' }))
      expect(within(october).getAllByRole('gridcell').filter((cell) => cell.querySelector('[data-date]'))).toHaveLength(31)
    })

    it('should pick the focused days with Enter and Space', async () => {
      await user.keyboard('{ArrowLeft}{Enter}{ArrowDown} ')
      await user.click(screen.getByRole('button', { name: 'Apply' }))
      expect(apply).toHaveBeenCalledWith({ start: '2026-10-13', end: '2026-10-20' })
    })
  })

  describe('when the footer actions render', () => {
    it('should size Cancel and Apply as the mobile medium Button in the compact picker and keep the desktop small one otherwise', () => {
      const props = { value: { start: '2026-10-06', end: '2026-10-10' }, locale: 'en-US', onApply: vi.fn(), onCancel: vi.fn() }
      const compact = render(<DateRangePickerMobile {...props} />)
      for (const name of ['Cancel', 'Apply']) {
        const button = within(compact.container).getByRole('button', { name })
        expect([button.dataset.size, button.dataset.viewport]).toEqual(['md', 'mobile'])
      }
      const wide = render(<DateRangePicker {...props} />)
      for (const name of ['Cancel', 'Apply']) {
        const button = within(wide.container).getByRole('button', { name })
        expect([button.dataset.size, button.dataset.viewport]).toEqual(['sm', 'desktop'])
      }
    })
  })

  describe('when a compact picker with presets widens', () => {
    it('should show the calendar and Apply beside the presets', () => {
      const props = {
        value: { start: '2026-10-06', end: '2026-10-10' },
        locale: 'en-US',
        presets: [{ id: 'week', label: 'Last 7 days', range: { start: '2026-10-04', end: '2026-10-10' } }],
        onApply: vi.fn(),
        onCancel: vi.fn()
      }
      const { rerender } = render(<DateRangePicker {...props} compact />)
      expect(screen.queryByRole('button', { name: 'Apply' })).toBeNull()
      rerender(<DateRangePicker {...props} compact={false} />)
      expect(screen.getByRole('button', { name: 'Last 7 days' })).toBeInTheDocument()
      expect(screen.getAllByRole('grid')).toHaveLength(2)
      expect(screen.getByRole('button', { name: 'Apply' })).toBeInTheDocument()
    })
  })

  describe('when a wide picker with presets narrows', () => {
    const props = {
      value: { start: '2026-10-20', end: '2026-10-26' },
      locale: 'en-US',
      max: '2026-10-26',
      presets: [{ id: 'week', label: 'Last 7 days', range: { start: '2026-10-20', end: '2026-10-26' } }],
      onApply: vi.fn(),
      onCancel: vi.fn()
    }

    it('should keep the calendar on the focused day of its second month, with the focus on it', () => {
      const { rerender } = render(<DateRangePicker {...props} />)
      act(() => screen.getByRole('button', { name: 'Monday, October 26, 2026' }).focus())
      rerender(<DateRangePicker {...props} compact />)
      expect(screen.getAllByRole('grid')).toHaveLength(1)
      expect(document.activeElement).toHaveAccessibleName('Monday, October 26, 2026')
      expect(screen.getByRole('button', { name: 'Apply' })).toBeInTheDocument()
    })

    it('should keep the calendar while the focus is on its buttons, and leave it there', () => {
      const { rerender } = render(<DateRangePicker {...props} />)
      const cancel = screen.getByRole('button', { name: 'Cancel' })
      act(() => cancel.focus())
      rerender(<DateRangePicker {...props} compact />)
      expect(screen.getAllByRole('grid')).toHaveLength(1)
      expect(cancel).toHaveFocus()
    })

    it('should give the focus to the active day when it widens while Custom has it', () => {
      const { rerender } = render(<DateRangePicker {...props} compact />)
      act(() => screen.getByRole('button', { name: 'Custom' }).focus())
      rerender(<DateRangePicker {...props} />)
      expect(screen.queryByRole('button', { name: 'Custom' })).toBeNull()
      expect(document.activeElement).toHaveAccessibleName('Monday, October 26, 2026')
    })

    it('should leave a focused preset where it is when it widens', () => {
      const { rerender } = render(<DateRangePicker {...props} compact />)
      const preset = screen.getByRole('button', { name: 'Last 7 days' })
      act(() => preset.focus())
      rerender(<DateRangePicker {...props} />)
      expect(preset).toHaveFocus()
    })

    it('should show the presets alone when the focus is not in the calendar', () => {
      const { rerender } = render(<DateRangePicker {...props} />)
      const preset = screen.getByRole('button', { name: 'Last 7 days' })
      act(() => preset.focus())
      rerender(<DateRangePicker {...props} compact />)
      expect(screen.queryByRole('grid')).toBeNull()
      expect(preset).toHaveFocus()
    })
  })

  describe('when the compact calendar opens from Custom', () => {
    it('should move the focus to the calendar instead of losing it with the presets', async () => {
      const user = userEvent.setup()
      render(
        <DateRangePickerMobile
          value={{ start: '2026-10-06', end: '2026-10-10' }}
          locale="en-US"
          presets={[{ id: 'week', label: 'Last 7 days', range: { start: '2026-10-04', end: '2026-10-10' } }]}
          onApply={vi.fn()}
          onCancel={vi.fn()}
        />
      )
      await user.click(screen.getByRole('button', { name: 'Custom' }))
      expect(document.activeElement).toHaveAccessibleName('Saturday, October 10, 2026')
    })
  })
})

describe('DateRangeDropdown', () => {
  let user: UserEvent
  const cancel = vi.fn()

  beforeEach(async () => {
    cancel.mockClear()
    user = userEvent.setup()
    render(
      <>
        <DateRangeDropdown
          triggerLabel="Last 7 days"
          value={{ start: '2026-10-04', end: '2026-10-10' }}
          locale="en-US"
          onApply={vi.fn()}
          onCancel={cancel}
        />
        <button type="button">After</button>
      </>
    )
    await user.click(screen.getByRole('button', { name: 'Last 7 days' }))
  })

  it('should open a dialog with the focus on the end of the range', () => {
    expect(screen.getByRole('dialog', { name: 'Last 7 days' })).toContainElement(document.activeElement as HTMLElement)
    expect(document.activeElement).toHaveAccessibleName('Saturday, October 10, 2026')
  })

  it('should close on Escape and give the focus back to the trigger', async () => {
    await user.keyboard('{ArrowLeft}{Escape}')
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Last 7 days' })).toHaveFocus()
    expect(cancel).not.toHaveBeenCalled()
  })

  it('should close on an outside press without cancelling or returning focus to the trigger', async () => {
    await user.pointer({ keys: '[MouseLeft>]', target: document.body })
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Last 7 days' })).not.toHaveFocus()
    expect(cancel).not.toHaveBeenCalled()
  })

  it('should close when tabbing past Apply and leave focus on the next control', async () => {
    act(() => screen.getByRole('button', { name: 'Apply' }).focus())
    await user.tab()
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'After' })).toHaveFocus()
    expect(cancel).not.toHaveBeenCalled()
  })

  it('should stay open while the focus moves inside it', async () => {
    await user.tab()
    expect(screen.getByRole('dialog')).toContainElement(document.activeElement as HTMLElement)
  })

  it('should give the focus back to the trigger on Cancel', async () => {
    await user.click(screen.getByRole('button', { name: 'Cancel' }))
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Last 7 days' })).toHaveFocus()
    expect(cancel).toHaveBeenCalledOnce()
  })
})

describe('when a single-day dropdown excludes today', () => {
  it('should disable Today and commit the chosen date immediately', async () => {
    const user = userEvent.setup()
    const onSelect = vi.fn()
    render(
      <DateRangeDropdown
        selection="day"
        today="2026-10-25"
        todayLabel="Today"
        min="2026-10-26"
        value="2026-10-26"
        locale="en-US"
        triggerLabel="Event dates"
        onSelect={onSelect}
      />
    )
    const trigger = screen.getByRole('button', { name: 'Event dates' })
    await user.click(trigger)
    expect(screen.getByRole('button', { name: 'Today' })).toBeDisabled()
    await user.click(screen.getByRole('button', { name: 'Tuesday, October 27, 2026' }))
    expect(onSelect).toHaveBeenCalledExactlyOnceWith('2026-10-27')
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument()
    expect(trigger).toHaveFocus()
  })
})

describe('formatDateRange', () => {
  const range = (start: string, end: string) => formatDateRange({ start, end }, 'es')

  describe.each([
    ['Node', '11\u2009–\u200913 dic 2026'],
    ['Chrome', '11–13 dic 2026'],
    ['Safari', '11 – 13 dic 2026']
  ])('when the engine is %s', (_engine, written) => {
    it('should write one plain space on each side of the separator', () => {
      const spy = vi.spyOn(Intl.DateTimeFormat.prototype, 'formatRange').mockReturnValue(written)
      try {
        expect(range('2026-12-11', '2026-12-13')).toBe('11 – 13 dic 2026')
      } finally {
        spy.mockRestore()
      }
    })
  })

  describe('when the range is one day', () => {
    it('should name the day once', () => {
      expect(formatDateRange({ start: '2026-12-11', end: '2026-12-11' }, 'en')).toBe('Dec 11, 2026')
    })
  })

  describe('when the range spans years', () => {
    it('should write plain spaces around the separator', () => {
      expect(formatDateRange({ start: '2026-12-30', end: '2027-01-02' }, 'en')).toBe('Dec 30, 2026 – Jan 2, 2027')
    })
  })
})

describe('DateRangePicker boundaries', () => {
  const props = {
    locale: 'en-US',
    min: '2026-10-05',
    max: '2026-12-10',
    value: { start: '2026-10-07', end: '2026-10-15' },
    onCancel: vi.fn()
  }

  it('hides presets crossing either bound and accepts a range touching both', async () => {
    const user = userEvent.setup()
    const apply = vi.fn()
    const range = { start: props.min, end: props.max }
    const presets = [
      { id: 'before', label: 'Too early', range: { ...range, start: '2026-10-04' } },
      { id: 'within', label: 'Full range', range },
      { id: 'after', label: 'Too late', range: { ...range, end: '2026-12-11' } }
    ]
    render(<DateRangePicker {...props} presets={presets} onApply={apply} />)
    expect(screen.queryByText('Too early')).not.toBeInTheDocument()
    expect(screen.queryByText('Too late')).not.toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Full range' }))
    expect(apply).not.toHaveBeenCalled()
    await user.click(screen.getByRole('button', { name: 'Apply' }))
    expect(apply).toHaveBeenCalledWith(range)
  })

  it('moves the pair one month at a time and stops at each limit', async () => {
    const user = userEvent.setup()
    render(<DateRangePicker {...props} onApply={vi.fn()} />)
    const months = () =>
      screen.getAllByText(/^[A-Z][a-z]+ 2026$/).map((heading) => heading.textContent)
    const previous = screen.getByRole('button', { name: 'Previous month' })
    const next = screen.getByRole('button', { name: 'Next month' })
    expect(previous).toBeDisabled()
    await user.click(next)
    expect(months()).toEqual(['November 2026', 'December 2026'])
    expect(next).toBeDisabled()
    await user.click(previous)
    expect(months()).toEqual(['October 2026', 'November 2026'])
    expect(previous).toBeDisabled()
  })

  it('keeps the focused day from the second month as the dropdown narrows and widens', async () => {
    const user = userEvent.setup()
    const media = new EventTarget()
    let width = 768
    vi.stubGlobal('matchMedia', (query: string) => ({
      matches: query === '(max-width: 767px)' && width < 768,
      addEventListener: media.addEventListener.bind(media),
      removeEventListener: media.removeEventListener.bind(media)
    }))
    try {
      const value = { ...props.value, end: '2026-11-20' }
      render(<DateRangeDropdown {...props} value={value} triggerLabel="Range" onApply={vi.fn()} />)
      await user.click(screen.getByRole('button', { name: 'Range' }))
      const day = () => screen.getByRole('button', { name: 'Friday, November 20, 2026' })
      expect(screen.getAllByRole('grid')).toHaveLength(2)
      expect(day()).toHaveFocus()
      for (width of [767, 768]) {
        act(() => {
          media.dispatchEvent(new Event('change'))
        })
        expect(screen.getAllByRole('grid')).toHaveLength(width === 767 ? 1 : 2)
        expect(screen.getByText('November 2026')).toBeVisible()
        expect(day()).toHaveFocus()
      }
    } finally {
      vi.unstubAllGlobals()
    }
  })
})
