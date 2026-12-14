import '@testing-library/jest-dom/vitest'
import { fireEvent, render, screen } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import { RangeSlider } from './RangeSlider'

const names = { lowLabel: 'Minimum price', highLabel: 'Maximum price' }

describe('RangeSlider', () => {
  describe('when rendered', () => {
    it('should be two named native sliders over one range, from min to max', () => {
      render(<RangeSlider low={20} high={60} min={0} max={80} step={5} onChange={() => {}} {...names} lowValueText="20 Credits" />)
      const low = screen.getByRole('slider', { name: 'Minimum price' })
      const high = screen.getByRole('slider', { name: 'Maximum price' })
      expect(low).toHaveValue('20')
      expect(high).toHaveValue('60')
      expect(low).toHaveAttribute('min', '0')
      expect(high).toHaveAttribute('max', '80')
      expect(high).toHaveAttribute('step', '5')
      expect(low).toHaveAttribute('aria-valuetext', '20 Credits')
      const root = low.parentElement!
      expect(root.style.getPropertyValue('--low')).toBe('0.25')
      expect(root.style.getPropertyValue('--high')).toBe('0.75')
    })
  })

  describe('when a handle is moved past the other one', () => {
    it('should report the handle stopped at the other', () => {
      const onChange = vi.fn()
      render(<RangeSlider low={20} high={60} onChange={onChange} {...names} />)
      fireEvent.change(screen.getByRole('slider', { name: 'Minimum price' }), { target: { value: '90' } })
      expect(onChange).toHaveBeenLastCalledWith('low', 60)
      fireEvent.change(screen.getByRole('slider', { name: 'Maximum price' }), { target: { value: '5' } })
      expect(onChange).toHaveBeenLastCalledWith('high', 20)
    })
  })

  describe('when a move ends', () => {
    it('should commit on the pointer release, a key release and the focus leaving', () => {
      const onCommit = vi.fn()
      render(<RangeSlider low={20} high={60} onChange={() => {}} onCommit={onCommit} {...names} />)
      const low = screen.getByRole('slider', { name: 'Minimum price' })
      fireEvent.pointerUp(low)
      fireEvent.keyUp(low, { key: 'ArrowRight' })
      fireEvent.blur(low)
      expect(onCommit).toHaveBeenCalledTimes(3)
    })

    it('should not commit on the release of a key that moves nothing, such as the Tab that reached the handle', () => {
      const onCommit = vi.fn()
      render(<RangeSlider low={20} high={60} onChange={() => {}} onCommit={onCommit} {...names} />)
      fireEvent.keyUp(screen.getByRole('slider', { name: 'Minimum price' }), { key: 'Tab' })
      expect(onCommit).not.toHaveBeenCalled()
    })
  })

  describe('when both handles meet', () => {
    it('should draw the low handle on top past the middle, so it can be pulled back down', () => {
      const { rerender } = render(<RangeSlider low={100} high={100} onChange={() => {}} {...names} />)
      expect(screen.getByRole('slider', { name: 'Minimum price' })).toHaveAttribute('data-on-top')
      rerender(<RangeSlider low={0} high={0} onChange={() => {}} {...names} />)
      expect(screen.getByRole('slider', { name: 'Minimum price' })).not.toHaveAttribute('data-on-top')
    })
  })

  describe('when disabled', () => {
    it('should disable both handles', () => {
      render(<RangeSlider low={0} high={100} disabled onChange={() => {}} {...names} />)
      for (const slider of screen.getAllByRole('slider')) expect(slider).toBeDisabled()
    })
  })
})
