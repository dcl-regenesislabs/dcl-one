import '@testing-library/jest-dom/vitest'
import { render, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import { FieldLabel } from './FieldLabel'

describe('FieldLabel', () => {
  describe('when it has only its text', () => {
    it('is a label that names the field it points at', () => {
      render(
        <>
          <FieldLabel htmlFor="name" className="mine">
            Name
          </FieldLabel>
          <input id="name" />
        </>
      )
      expect(screen.getByLabelText('Name')).toHaveAttribute('id', 'name')
      expect(screen.getByText('Name')).toHaveClass('mine')
      expect(screen.getByText('Name').parentElement?.tagName).not.toBe('SPAN')
    })
  })

  describe('when it has a notice', () => {
    it('writes it as a superscript inside the label', () => {
      render(<FieldLabel notice="Optional">Name</FieldLabel>)
      const notice = screen.getByText('Optional')
      expect(notice.tagName).toBe('SUP')
      expect(notice.parentElement?.tagName).toBe('LABEL')
    })
  })

  describe('when it has an icon', () => {
    it('draws the mark before the text and keeps it out of the name', () => {
      render(
        <>
          <FieldLabel htmlFor="gender" icon={<svg data-testid="mark" />}>
            Gender
          </FieldLabel>
          <input id="gender" />
        </>
      )
      const mark = screen.getByTestId('mark').parentElement
      expect(mark).toHaveAttribute('aria-hidden', 'true')
      expect(mark?.parentElement?.firstElementChild).toBe(mark)
      expect(screen.getByRole('textbox', { name: 'Gender' })).toBeInTheDocument()
    })
  })

  describe('when it is in capitals', () => {
    it('marks the caps look on the label', () => {
      render(<FieldLabel variant="caps">Gender</FieldLabel>)
      expect(screen.getByText('Gender').closest('label')?.className).toMatch(/caps/)
    })

    it('wraps its text, so a label longer than its cell is cut and the icon and the notice are not', () => {
      render(
        <>
          <FieldLabel variant="caps" htmlFor="status" icon={<svg />} notice="i">
            Relationship status
          </FieldLabel>
          <input id="status" />
        </>
      )
      const text = screen.getByText('Relationship status')
      expect(text.tagName).toBe('SPAN')
      expect(text.className).toMatch(/text/)
      expect(text.parentElement?.tagName).toBe('LABEL')
      expect(screen.getByRole('textbox', { name: /Relationship status/ })).toBeInTheDocument()
    })

    it('has no caps look otherwise', () => {
      render(<FieldLabel>Gender</FieldLabel>)
      expect(screen.getByText('Gender').className).not.toMatch(/caps/)
    })
  })

  describe('when it has a sublabel', () => {
    it('writes the helper line after the label, outside it', () => {
      render(<FieldLabel sublabel="Shown on your passport">Name</FieldLabel>)
      const helper = screen.getByText('Shown on your passport')
      const label = screen.getByText('Name')
      expect(label.tagName).toBe('LABEL')
      expect(label).not.toContainElement(helper)
      expect(label.nextElementSibling).toBe(helper)
    })
  })
})
