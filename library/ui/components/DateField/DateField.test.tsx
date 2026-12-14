import '@testing-library/jest-dom/vitest'
import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it, vi } from 'vitest'
import { DateField } from './DateField'

// A date built from three HUD selects. `input type="date"` opens a native popup, which an offscreen host
// (the Explorer's CEF HUD) cannot composite: the picker replaced the whole HUD image there.

const pick = async (label: string, option: string): Promise<void> => {
  await userEvent.click(screen.getByRole('button', { name: label }))
  await userEvent.click(screen.getByRole('option', { name: option }))
}

describe('DateField', () => {
  it('shows the parts of the date it was given', () => {
    render(<DateField label="Birth Date" value="2003-02-01" onChange={vi.fn()} />)
    expect(screen.getByRole('button', { name: 'Birth Date day' })).toHaveTextContent('1')
    expect(screen.getByRole('button', { name: 'Birth Date month' })).toHaveTextContent('February')
    expect(screen.getByRole('button', { name: 'Birth Date year' })).toHaveTextContent('2003')
  })

  it('reports nothing until every part is chosen, then the whole date', async () => {
    const onChange = vi.fn()
    render(<DateField label="Birth Date" value="" onChange={onChange} />)

    await pick('Birth Date year', '2003')
    expect(onChange).toHaveBeenLastCalledWith('')
    await pick('Birth Date month', 'February')
    expect(onChange).toHaveBeenLastCalledWith('')
    await pick('Birth Date day', '1')
    expect(onChange).toHaveBeenLastCalledWith('2003-02-01')
  })

  it('never offers, or keeps, a day the month does not have', async () => {
    const onChange = vi.fn()
    render(<DateField label="Birth Date" value="2003-01-31" onChange={onChange} />)
    await pick('Birth Date month', 'February')
    // The 31st becomes the 28th rather than emitting a date that does not exist.
    expect(onChange).toHaveBeenLastCalledWith('2003-02-28')
    expect(screen.queryByRole('option', { name: '31' })).toBeNull()
  })

  it('offers the 29th in a leap year', async () => {
    render(<DateField label="Birth Date" value="2004-02-01" onChange={vi.fn()} />)
    await userEvent.click(screen.getByRole('button', { name: 'Birth Date day' }))
    expect(screen.getByRole('option', { name: '29' })).toBeTruthy()
  })

  it('clears back to nothing', async () => {
    const onChange = vi.fn()
    render(<DateField label="Birth Date" value="2003-02-01" onChange={onChange} />)
    await pick('Birth Date year', 'Year')
    expect(onChange).toHaveBeenLastCalledWith('')
  })

  it('draws three list buttons and no native date input', () => {
    const view = render(<DateField label="Birth Date" value="2003-02-01" onChange={vi.fn()} />)
    expect(screen.getAllByRole('button')).toHaveLength(3)
    expect(view.container.querySelector('input')).toBeNull()
    for (const button of screen.getAllByRole('button'))
      expect(button).toHaveAttribute('aria-haspopup', 'listbox')
  })

  it('shows the three prompts for an empty or a malformed date, and reports nothing by itself', () => {
    const onChange = vi.fn()
    const view = render(<DateField label="Birth Date" value="" onChange={onChange} />)
    const prompts = () => screen.getAllByRole('button').map((button) => button.textContent)
    expect(prompts()).toEqual(['Day', 'Month', 'Year'])
    for (const value of ['2003-2-1', 'yesterday', '2003-02-01T00:00:00Z']) {
      view.rerender(<DateField label="Birth Date" value={value} onChange={onChange} />)
      expect(prompts()).toEqual(['Day', 'Month', 'Year'])
    }
    expect(onChange).not.toHaveBeenCalled()
  })

  it('offers 31 days until a month is chosen', async () => {
    render(<DateField label="Birth Date" value="" onChange={vi.fn()} />)
    await userEvent.click(screen.getByRole('button', { name: 'Birth Date day' }))
    expect(screen.getAllByRole('option')).toHaveLength(32)
  })

  it('adopts a whole date arriving from outside, and keeps a chosen part when the value stays empty', async () => {
    const view = render(<DateField label="Birth Date" value="" onChange={vi.fn()} />)
    await pick('Birth Date month', 'March')
    view.rerender(<DateField label="Birth Date" value="" onChange={vi.fn()} />)
    expect(screen.getByRole('button', { name: 'Birth Date month' })).toHaveTextContent('March')
    view.rerender(<DateField label="Birth Date" value="1990-12-25" onChange={vi.fn()} />)
    expect(screen.getByRole('button', { name: 'Birth Date day' })).toHaveTextContent('25')
    expect(screen.getByRole('button', { name: 'Birth Date month' })).toHaveTextContent('December')
    expect(screen.getByRole('button', { name: 'Birth Date year' })).toHaveTextContent('1990')
  })

  it('offers the years from this one back to 1900', async () => {
    render(<DateField label="Birth Date" value="" onChange={vi.fn()} />)
    await userEvent.click(screen.getByRole('button', { name: 'Birth Date year' }))
    const years = screen.getAllByRole('option').map((option) => option.textContent)
    expect(years[1]).toBe(String(new Date().getUTCFullYear()))
    expect(years.at(-1)).toBe('1900')
  })

  it('opens nothing and reports nothing while disabled', async () => {
    const onChange = vi.fn()
    render(<DateField label="Birth Date" value="2003-02-01" onChange={onChange} disabled />)
    for (const button of screen.getAllByRole('button')) {
      expect(button).toBeDisabled()
      await userEvent.click(button)
    }
    expect(screen.queryByRole('option')).toBeNull()
    expect(onChange).not.toHaveBeenCalled()
  })

  describe('when the date is typed (entry="text")', () => {
    it('writes the date it was given as DD/MM/YYYY in one field', () => {
      render(<DateField entry="text" label="Birth Date" value="2003-02-01" onChange={vi.fn()} />)
      expect(screen.getByRole('textbox', { name: 'Birth Date' })).toHaveValue('01/02/2003')
      expect(screen.getByRole('textbox', { name: 'Birth Date' })).toHaveAttribute('placeholder', 'DD/MM/YYYY')
      expect(screen.queryByRole('button', { name: 'Birth Date day' })).toBeNull()
    })

    it('reports nothing until the text is a date, then the whole date', async () => {
      const onChange = vi.fn()
      const onValidityChange = vi.fn()
      render(<DateField entry="text" label="Birth Date" value="" onChange={onChange} onValidityChange={onValidityChange} />)
      const field = screen.getByRole('textbox', { name: 'Birth Date' })

      await userEvent.type(field, '09/11/199')
      expect(onChange).toHaveBeenLastCalledWith('')
      expect(onValidityChange).toHaveBeenLastCalledWith(false)
      await userEvent.type(field, '5')
      expect(onChange).toHaveBeenLastCalledWith('1995-11-09')
      expect(onValidityChange).toHaveBeenLastCalledWith(true)
    })

    it('takes the date without its slashes', async () => {
      const onChange = vi.fn()
      render(<DateField entry="text" label="Birth Date" value="" onChange={onChange} />)
      await userEvent.type(screen.getByRole('textbox', { name: 'Birth Date' }), '09111995')
      expect(onChange).toHaveBeenLastCalledWith('1995-11-09')
    })

    it('marks a date that does not exist once the reader leaves the field, not while typing', async () => {
      const onChange = vi.fn()
      render(<DateField entry="text" label="Birth Date" value="" onChange={onChange} />)
      const field = screen.getByRole('textbox', { name: 'Birth Date' })
      await userEvent.type(field, '31/02/2003')
      expect(onChange).toHaveBeenLastCalledWith('')
      expect(field).not.toHaveAttribute('aria-invalid')
      await userEvent.tab()
      expect(field).toHaveAttribute('aria-invalid', 'true')
    })

    it('is valid again, and empty, once the text is cleared', async () => {
      const onChange = vi.fn()
      const onValidityChange = vi.fn()
      render(<DateField entry="text" label="Birth Date" value="2003-02-01" onChange={onChange} onValidityChange={onValidityChange} />)
      await userEvent.clear(screen.getByRole('textbox', { name: 'Birth Date' }))
      expect(onChange).toHaveBeenLastCalledWith('')
      expect(onValidityChange).toHaveBeenLastCalledWith(true)
    })

    it('adopts a date that arrives from outside', () => {
      const { rerender } = render(<DateField entry="text" label="Birth Date" value="" onChange={vi.fn()} />)
      rerender(<DateField entry="text" label="Birth Date" value="1990-12-25" onChange={vi.fn()} />)
      expect(screen.getByRole('textbox', { name: 'Birth Date' })).toHaveValue('25/12/1990')
    })

    it('reports a valid field as it appears, and an invalid one for a stored date before 1900', () => {
      const onValidityChange = vi.fn()
      const { unmount } = render(<DateField entry="text" label="Birth Date" value="2003-02-01" onChange={vi.fn()} onValidityChange={onValidityChange} />)
      expect(onValidityChange).toHaveBeenLastCalledWith(true)
      unmount()
      render(<DateField entry="text" label="Birth Date" value="1899-12-31" onChange={vi.fn()} onValidityChange={onValidityChange} />)
      expect(onValidityChange).toHaveBeenLastCalledWith(false)
      expect(screen.getByRole('textbox', { name: 'Birth Date' })).toHaveAttribute('aria-invalid', 'true')
    })

    it('is valid again when a date arrives from outside over text that was not one', async () => {
      const onValidityChange = vi.fn()
      const { rerender } = render(<DateField entry="text" label="Birth Date" value="" onChange={vi.fn()} onValidityChange={onValidityChange} />)
      await userEvent.type(screen.getByRole('textbox', { name: 'Birth Date' }), '31/02/2003')
      expect(onValidityChange).toHaveBeenLastCalledWith(false)
      rerender(<DateField entry="text" label="Birth Date" value="1990-12-25" onChange={vi.fn()} onValidityChange={onValidityChange} />)
      expect(screen.getByRole('textbox', { name: 'Birth Date' })).toHaveValue('25/12/1990')
      expect(onValidityChange).toHaveBeenLastCalledWith(true)
    })

    it('clears a whole date when the value is emptied from outside, and keeps unfinished text', async () => {
      const { rerender } = render(<DateField entry="text" label="Birth Date" value="2003-02-01" onChange={vi.fn()} />)
      rerender(<DateField entry="text" label="Birth Date" value="" onChange={vi.fn()} />)
      const field = screen.getByRole('textbox', { name: 'Birth Date' })
      expect(field).toHaveValue('')
      await userEvent.type(field, '12/05')
      rerender(<DateField entry="text" label="Birth Date" value="" onChange={vi.fn()} />)
      expect(field).toHaveValue('12/05')
    })

    it.each([
      ['a year before 1900', '01/01/1899'],
      ['a year after this one', `01/01/${new Date().getUTCFullYear() + 1}`],
      ['a 29th of February outside a leap year', '29/02/2003'],
      ['a thirteenth month', '01/13/2003']
    ])('takes %s for no date', async (_what, typed) => {
      const onChange = vi.fn()
      const onValidityChange = vi.fn()
      render(<DateField entry="text" label="Birth Date" value="" onChange={onChange} onValidityChange={onValidityChange} />)
      await userEvent.type(screen.getByRole('textbox', { name: 'Birth Date' }), typed)
      expect(onChange).toHaveBeenLastCalledWith('')
      expect(onValidityChange).toHaveBeenLastCalledWith(false)
    })

    it('says what it was given under a field marked as not a date, as its description, and not before', async () => {
      render(
        <>
          <DateField entry="text" label="Birth Date" value="" onChange={vi.fn()} error="Enter a date as DD/MM/YYYY" />
          <button type="button">elsewhere</button>
        </>
      )
      const field = screen.getByRole('textbox', { name: 'Birth Date' })
      await userEvent.type(field, '31/02/2003')
      expect(screen.queryByText('Enter a date as DD/MM/YYYY')).toBeNull()
      expect(field).not.toHaveAttribute('aria-describedby')
      await userEvent.click(screen.getByRole('button', { name: 'elsewhere' }))
      expect(field).toHaveAccessibleDescription('Enter a date as DD/MM/YYYY')
      await userEvent.clear(field)
      await userEvent.click(screen.getByRole('button', { name: 'elsewhere' }))
      expect(screen.queryByText('Enter a date as DD/MM/YYYY')).toBeNull()
    })

    it('takes a day and a month written with one digit', async () => {
      const onChange = vi.fn()
      render(<DateField entry="text" label="Birth Date" value="" onChange={onChange} />)
      await userEvent.type(screen.getByRole('textbox', { name: 'Birth Date' }), '1/2/2003')
      expect(onChange).toHaveBeenLastCalledWith('2003-02-01')
    })

    it('takes no typing while disabled', async () => {
      const onChange = vi.fn()
      render(<DateField entry="text" label="Birth Date" value="2003-02-01" onChange={onChange} disabled />)
      const field = screen.getByRole('textbox', { name: 'Birth Date' })
      expect(field).toBeDisabled()
      await userEvent.type(field, '1')
      expect(onChange).not.toHaveBeenCalled()
    })

    it('takes the box of a dropdown control and an id for a label outside it', () => {
      render(
        <>
          <label htmlFor="born">Born</label>
          <DateField entry="text" fieldSize="control" id="born" label="Birth Date" value="" onChange={vi.fn()} />
        </>
      )
      const field = screen.getByLabelText('Born')
      expect(field).toHaveAttribute('id', 'born')
      expect(field.className).toMatch(/hudControl/)
    })
  })
})
