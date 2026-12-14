import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { createRef, type FormEvent, type MouseEvent } from 'react'
import { beforeEach, describe, expect, it, vi, type Mock } from 'vitest'
import { GeneralLeftArrow, GeneralRightArrow } from '../../foundations/icons/general'
import { NavArrow, type NavArrowProps } from './NavArrow'

function iconMarkup(Icon: typeof GeneralLeftArrow) {
  const { container, unmount } = render(<Icon />)
  const markup = container.querySelector('svg')!.innerHTML
  unmount()
  return markup
}

describe('NavArrow', () => {
  describe('when it renders with only the required props', () => {
    let button: HTMLElement

    beforeEach(() => {
      render(<NavArrow direction="left" aria-label="Previous events" />)
      button = screen.getByRole('button', { name: 'Previous events' })
    })

    it('should be a native button named by its aria-label, with a hidden icon', () => {
      expect(button.tagName).toBe('BUTTON')
      expect(button).toHaveAttribute('type', 'button')
      expect(button.querySelector('svg')).toHaveAttribute('aria-hidden', 'true')
      expect(button).toHaveTextContent('')
    })

    it('should default to the filled desktop arrow', () => {
      expect(button).toHaveAttribute('data-appearance', 'filled')
      expect(button).toHaveAttribute('data-viewport', 'desktop')
    })
  })

  describe.each([
    ['left', GeneralLeftArrow, GeneralRightArrow],
    ['right', GeneralRightArrow, GeneralLeftArrow]
  ] as const)('when the direction is %s', (direction, Shown, Other) => {
    it('should draw that chevron and not the other one', () => {
      const shown = iconMarkup(Shown)
      const other = iconMarkup(Other)
      expect(shown).not.toBe(other)
      render(<NavArrow direction={direction} aria-label="Arrow" />)
      const svg = screen.getByRole('button', { name: 'Arrow' }).querySelector('svg')!
      expect(svg.innerHTML).toBe(shown)
    })
  })

  describe('when the caller picks the appearance and the viewport', () => {
    it('should expose both on the button for its styles', () => {
      render(<NavArrow direction="right" appearance="none" viewport="mobile" aria-label="Next" />)
      const button = screen.getByRole('button', { name: 'Next' })
      expect(button).toHaveAttribute('data-appearance', 'none')
      expect(button).toHaveAttribute('data-viewport', 'mobile')
    })
  })

  describe('when the caller asks for the responsive arrow', () => {
    it('should mark it responsive, so its size follows the viewport width', () => {
      render(<NavArrow direction="left" viewport="responsive" aria-label="Previous" />)
      expect(screen.getByRole('button', { name: 'Previous' })).toHaveAttribute(
        'data-viewport',
        'responsive'
      )
    })
  })

  describe('when the caller passes a class name and a ref', () => {
    it('should keep its own class next to the caller\'s and forward the ref to the button', () => {
      const ref = createRef<HTMLButtonElement>()
      render(<NavArrow ref={ref} direction="right" className="callerArrow" aria-label="Next" />)
      const button = screen.getByRole('button', { name: 'Next' })
      expect(ref.current).toBe(button)
      expect(button).toHaveClass('callerArrow')
      expect(button.classList.length).toBeGreaterThan(1)
    })
  })

  describe('when a caller forces another type through the props', () => {
    it('should stay a plain button that cannot submit', () => {
      const props = { type: 'submit' } as unknown as Partial<NavArrowProps>
      render(<NavArrow {...props} direction="right" aria-label="Next" />)
      expect(screen.getByRole('button', { name: 'Next' })).toHaveAttribute('type', 'button')
    })
  })

  describe('when a caller forces content or aria-disabled through the props', () => {
    it('should keep its chevron and leave the unavailable state to native disabled', () => {
      const props = {
        'aria-disabled': true,
        dangerouslySetInnerHTML: { __html: '<b>x</b>' }
      } as unknown as Partial<NavArrowProps>
      render(<NavArrow {...props} direction="right" aria-label="Next" />)
      const button = screen.getByRole('button', { name: 'Next' })
      expect(button).not.toHaveAttribute('aria-disabled')
      expect(button.querySelector('b')).toBeNull()
      expect(button.querySelector('svg')).not.toBeNull()
    })
  })

  describe('when the arrow is pressed', () => {
    let onClick: Mock<(event: MouseEvent<HTMLButtonElement>) => void>

    beforeEach(() => {
      onClick = vi.fn()
      render(<NavArrow direction="right" aria-label="Next page" onClick={onClick} />)
    })

    it('should call onClick once for a pointer click', async () => {
      await userEvent.click(screen.getByRole('button', { name: 'Next page' }))
      expect(onClick).toHaveBeenCalledOnce()
    })

    it('should call onClick for Space as for Enter', async () => {
      const user = userEvent.setup()
      await user.tab()
      await user.keyboard(' ')
      await user.keyboard('{Enter}')
      expect(onClick).toHaveBeenCalledTimes(2)
    })
  })

  describe('when the arrow is used in a form', () => {
    let onClick: Mock<(event: MouseEvent<HTMLButtonElement>) => void>
    let onSubmit: Mock<(event: FormEvent<HTMLFormElement>) => void>

    beforeEach(() => {
      onClick = vi.fn()
      onSubmit = vi.fn((event: FormEvent<HTMLFormElement>) => event.preventDefault())
      render(
        <form onSubmit={onSubmit}>
          <NavArrow direction="right" aria-label="Next page" onClick={onClick} />
        </form>
      )
    })

    it('should activate from the keyboard without submitting the form', async () => {
      const user = userEvent.setup()
      await user.tab()
      expect(screen.getByRole('button', { name: 'Next page' })).toHaveFocus()
      await user.keyboard('{Enter}')
      expect(onClick).toHaveBeenCalledOnce()
      expect(onSubmit).not.toHaveBeenCalled()
    })
  })

  describe('when the caller disables the arrow', () => {
    let onClick: Mock<(event: MouseEvent<HTMLButtonElement>) => void>

    beforeEach(() => {
      onClick = vi.fn()
      render(<NavArrow direction="left" aria-label="Previous page" disabled onClick={onClick} />)
    })

    it('should ignore pointer activation', async () => {
      await userEvent.click(screen.getByRole('button', { name: 'Previous page' }))
      expect(onClick).not.toHaveBeenCalled()
    })

    it('should leave the tab order and ignore the keyboard', async () => {
      const user = userEvent.setup()
      await user.tab()
      expect(screen.getByRole('button', { name: 'Previous page' })).not.toHaveFocus()
      await user.keyboard('{Enter} ')
      expect(onClick).not.toHaveBeenCalled()
    })
  })
})
