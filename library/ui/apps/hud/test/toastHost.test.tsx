import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest'
import { render, screen, fireEvent, act, within } from '@testing-library/react'
import { ToastHost, showToast, dismissToast } from '../design'

// The toast queue is the HUD's: one module list, its timers and the keys. ToastHost draws each item with the
// shared Toast, whose own timer is off (`duration={0}`). These tests pin what the queue owns: its order, one
// toast per key, the timers, and the toasts that stay until acted on.

const notices = (): string[] => screen.queryAllByRole('status').map((t) => t.textContent ?? '')

beforeEach(() => {
  vi.useFakeTimers()
})

// The queue is a module list with no reset: every test names its lasting toasts by key and takes them down here,
// and the timers take down the rest.
const KEYS = ['progress', 'other', 'offer']
afterEach(() => {
  act(() => {
    KEYS.forEach(dismissToast)
    vi.runAllTimers()
  })
  vi.useRealTimers()
  vi.restoreAllMocks()
})

describe('the queue', () => {
  it('draws the toasts in the order they were shown, in one polite live region', () => {
    const { container } = render(<ToastHost />)
    act(() => {
      showToast('first')
      showToast('second', { tone: 'error' })
      showToast('third')
    })
    expect(notices()).toEqual(['first', 'second', 'third'])
    const host = container.firstElementChild as HTMLElement
    expect(host).toHaveAttribute('aria-live', 'polite')
    expect(host.children).toHaveLength(3)
  })

  it('draws a placed toast at its place, out of the stack, in the same live region', () => {
    const { container } = render(<ToastHost />)
    act(() => {
      showToast('stacked')
      showToast('placed', { at: { y: 104 } })
      showToast('shifted', { at: { y: 44, dx: -240 } })
    })
    expect(notices()).toEqual(['stacked', 'placed', 'shifted'])
    const host = container.firstElementChild as HTMLElement
    const [stacked, placed, shifted] = [...host.children] as HTMLElement[]
    expect(within(stacked).getByRole('status')).toHaveTextContent('stacked')
    expect(stacked.style.getPropertyValue('--toast-y')).toBe('')
    expect(placed.style.getPropertyValue('--toast-y')).toBe('104px')
    expect(placed.style.getPropertyValue('--toast-dx')).toBe('0px')
    expect(within(placed).getByRole('status')).toHaveTextContent('placed')
    expect(shifted.style.getPropertyValue('--toast-y')).toBe('44px')
    expect(shifted.style.getPropertyValue('--toast-dx')).toBe('-240px')
  })

  it('stacks the toasts placed on one row under its first, which is centred on the row', () => {
    // jsdom lays nothing out: every toast is 40px tall here.
    vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockReturnValue(40)
    const { container } = render(<ToastHost />)
    const shifts = (): string[] => [...(container.firstElementChild as HTMLElement).children].map((slot) => (slot as HTMLElement).style.getPropertyValue('--toast-shift'))
    act(() => {
      showToast('failed', { key: 'progress', duration: null, at: { y: 104 } })
      showToast('copied', { key: 'other', duration: null, at: { y: 104 } })
      showToast('elsewhere', { key: 'offer', duration: null, at: { y: 44 } })
      showToast('same row, moved over', { at: { y: 104, dx: -240 } })
    })
    expect(shifts()).toEqual(['-20px', '28px', '-20px', '76px'])
    // The row closes up when its first toast leaves.
    act(() => dismissToast('progress'))
    expect(shifts()).toEqual(['-20px', '-20px', '28px'])
  })

  it('moves a keyed toast to the place it is shown at next, and back to the stack with none, without drawing it anew', () => {
    const { container } = render(<ToastHost />)
    const host = (): HTMLElement => container.firstElementChild as HTMLElement
    act(() => showToast('1 of 3', { key: 'progress', duration: null, at: { y: 104 } }))
    const slot = host().firstElementChild as HTMLElement
    const toast = screen.getByRole('status')
    expect(slot.style.getPropertyValue('--toast-y')).toBe('104px')
    expect(slot.style.getPropertyValue('--toast-shift')).toBe('0px')
    act(() => showToast('2 of 3', { key: 'progress', duration: null }))
    expect(host().children).toHaveLength(1)
    expect(host().firstElementChild).toBe(slot)
    expect(screen.getByRole('status')).toBe(toast)
    expect(slot.style.getPropertyValue('--toast-y')).toBe('')
    expect(slot.style.getPropertyValue('--toast-shift')).toBe('')
    expect(notices()).toEqual(['2 of 3'])
  })

  it('draws nothing with no toast, and a toast shown before the host mounts once it does', () => {
    act(() => {
      showToast('early')
    })
    const { container } = render(<ToastHost />)
    expect(notices()).toEqual(['early'])
    act(() => vi.advanceTimersByTime(5000))
    expect(notices()).toEqual([])
    expect(container.firstElementChild).toBeEmptyDOMElement()
  })

  it('takes each toast down after its own time: 5 seconds unless it says otherwise', () => {
    render(<ToastHost />)
    act(() => {
      showToast('default')
      showToast('short', { duration: 1000 })
      showToast('long', { duration: 8000 })
    })
    act(() => vi.advanceTimersByTime(1000))
    expect(notices()).toEqual(['default', 'long'])
    act(() => vi.advanceTimersByTime(4000))
    expect(notices()).toEqual(['long'])
    act(() => vi.advanceTimersByTime(3000))
    expect(notices()).toEqual([])
  })

  it('keeps the same elements mounted for the toasts that stay when another leaves', () => {
    render(<ToastHost />)
    act(() => {
      showToast('leaves', { duration: 1000 })
      showToast('stays')
    })
    const stays = screen.getByText('stays')
    act(() => vi.advanceTimersByTime(1000))
    expect(screen.getByText('stays')).toBe(stays)
  })
})

describe('a keyed toast', () => {
  it('replaces the toast shown under its key in place: one per key, where the first one was', () => {
    render(<ToastHost />)
    act(() => {
      showToast('before')
      showToast('1 / 3', { key: 'progress', duration: null, busy: true })
      showToast('after')
    })
    const region = screen.getByText('1 / 3').closest('[role="status"]') as HTMLElement
    expect(region).toHaveAttribute('aria-busy', 'true')

    act(() => showToast('2 / 3', { key: 'progress', duration: null, busy: true }))
    act(() => showToast('done', { key: 'progress', duration: null }))
    expect(notices()).toEqual(['before', 'done', 'after'])
    // the same toast changed its text: it was not taken down and shown again
    expect(screen.getByText('done').closest('[role="status"]')).toBe(region)
    expect(region).not.toHaveAttribute('aria-busy')
  })

  it('keeps a toast under another key apart', () => {
    render(<ToastHost />)
    act(() => {
      showToast('a', { key: 'progress', duration: null })
      showToast('b', { key: 'other', duration: null })
      showToast('a2', { key: 'progress', duration: null })
    })
    expect(notices()).toEqual(['a2', 'b'])
  })

  it('counts its time from the last change, and stays once a change says so', () => {
    render(<ToastHost />)
    act(() => showToast('timed', { key: 'progress', duration: 2000 }))
    act(() => vi.advanceTimersByTime(1500))
    act(() => showToast('timed again', { key: 'progress', duration: 2000 }))
    act(() => vi.advanceTimersByTime(1500))
    expect(notices()).toEqual(['timed again'])
    act(() => vi.advanceTimersByTime(500))
    expect(notices()).toEqual([])

    act(() => showToast('timed', { key: 'progress', duration: 2000 }))
    act(() => showToast('held', { key: 'progress', duration: null }))
    act(() => vi.advanceTimersByTime(60_000))
    expect(notices()).toEqual(['held'])
  })

  it('is taken down by dismissToast, which does nothing for a key that is not shown', () => {
    render(<ToastHost />)
    act(() => {
      showToast('keyed', { key: 'progress', duration: null })
      showToast('plain')
    })
    act(() => dismissToast('never shown'))
    expect(notices()).toEqual(['keyed', 'plain'])
    act(() => dismissToast('progress'))
    act(() => dismissToast('progress'))
    expect(notices()).toEqual(['plain'])
  })
})

describe('a toast that stays', () => {
  it('outlives the timed toasts around it until it is dismissed', () => {
    render(<ToastHost />)
    act(() => {
      showToast('timed')
      showToast('Reload to see them', { key: 'offer', duration: null, dismissible: true })
      showToast('timed too')
    })
    act(() => vi.advanceTimersByTime(60_000))
    expect(notices()).toEqual(['Reload to see them'])
    fireEvent.click(screen.getByRole('button', { name: 'Dismiss' }))
    expect(notices()).toEqual([])
  })

  it('runs its action once and goes away with it', () => {
    render(<ToastHost />)
    const onClick = vi.fn()
    act(() => {
      showToast('Textures optimized', {
        key: 'offer',
        duration: null,
        dismissible: true,
        action: { label: 'Reload', ariaLabel: 'Reload the scene', onClick }
      })
    })
    const toast = screen.getByRole('status')
    expect(within(toast).getAllByRole('button').map((b) => b.getAttribute('aria-label'))).toEqual(['Reload the scene', 'Dismiss'])
    fireEvent.click(within(toast).getByRole('button', { name: 'Reload the scene' }))
    expect(onClick).toHaveBeenCalledTimes(1)
    expect(notices()).toEqual([])
  })

  it('does not run its action when it is dismissed', () => {
    render(<ToastHost />)
    const onClick = vi.fn()
    act(() => {
      showToast('Textures optimized', { key: 'offer', duration: null, dismissible: true, action: { label: 'Reload', onClick } })
    })
    fireEvent.click(screen.getByRole('button', { name: 'Dismiss' }))
    expect(onClick).not.toHaveBeenCalled()
    expect(notices()).toEqual([])
  })

  it('names its action by its label when it has no other name, and offers no Dismiss unless asked', () => {
    render(<ToastHost />)
    act(() => {
      showToast('Saved', { key: 'offer', duration: null, action: { label: 'Undo', onClick: () => undefined } })
    })
    expect(screen.getAllByRole('button').map((b) => b.textContent)).toEqual(['Undo'])
    expect(screen.getByRole('button', { name: 'Undo' })).not.toHaveAttribute('aria-label')
  })
})

describe('what a toast draws', () => {
  it('has no button without an action or a Dismiss, and takes a leading visual', () => {
    render(<ToastHost />)
    act(() => {
      showToast('plain')
      showToast('with a picture', { icon: <img alt="Mojito" src="data:," /> })
    })
    expect(screen.queryByRole('button')).toBeNull()
    expect(screen.getByRole('img', { name: 'Mojito' })).toBeInTheDocument()
  })

  it('keeps a long text and rich content whole', () => {
    render(<ToastHost />)
    const long = 'A very long notice. '.repeat(80).trim()
    act(() => {
      showToast(long)
      showToast(
        <>
          <b>Mojito</b> is online
        </>
      )
    })
    expect(notices()).toEqual([long, 'Mojito is online'])
  })

  it('keeps its place for empty content, which draws no notice', () => {
    render(<ToastHost />)
    act(() => {
      showToast('')
      showToast('next')
    })
    expect(notices()).toEqual(['', 'next'])
    expect(screen.getAllByRole('status')[0]).toBeEmptyDOMElement()
  })
})
