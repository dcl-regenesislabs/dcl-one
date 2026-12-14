import { fireEvent, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it, vi } from 'vitest'
import { Photo } from './Photo'

describe('Photo', () => {
  it('enables the HUD viewer after load and opens the menu independently', async () => {
    const onOpen = vi.fn()
    const onMenu = vi.fn()
    const user = userEvent.setup()
    render(
      <Photo
        src="/thumbnail.jpg"
        label="Open photo"
        waitForImage
        onOpen={onOpen}
        menu={{ label: 'Photo options', onClick: onMenu }}
      />
    )
    const open = screen.getByRole('button', { name: 'Open photo' })
    expect(open).toBeDisabled()
    expect(screen.queryByRole('button', { name: 'Photo options' })).not.toBeInTheDocument()
    fireEvent.load(open.querySelector('img')!)
    await user.click(screen.getByRole('button', { name: 'Photo options' }))
    expect(onMenu).toHaveBeenCalledOnce()
    expect(onOpen).not.toHaveBeenCalled()
    await user.click(open)
    expect(onOpen).toHaveBeenCalledOnce()
  })

  it('keeps the Sites viewer available if its private thumbnail fails', async () => {
    const onOpen = vi.fn()
    const user = userEvent.setup()
    render(
      <Photo
        src="/unavailable.jpg"
        label="Forest"
        privateLabel="private"
        loading="lazy"
        onOpen={onOpen}
      />
    )
    const open = screen.getByRole('button', { name: 'Forest, private' })
    const image = open.querySelector('img')!
    expect(image).toHaveAttribute('loading', 'lazy')
    fireEvent.error(image)
    expect(open.querySelector('img')).not.toBeInTheDocument()
    await user.click(open)
    expect(onOpen).toHaveBeenCalledOnce()
  })

  it('keeps the Figma frame unless the host asks for the HUD tile', () => {
    const { container, rerender } = render(<Photo src="/thumbnail.jpg" label="Photo" />)
    expect(container.firstElementChild).not.toHaveAttribute('data-appearance')
    rerender(<Photo src="/thumbnail.jpg" label="Photo" appearance="hud" />)
    expect(container.firstElementChild).toHaveAttribute('data-appearance', 'hud')
  })

  it('offers the same viewer and options controls as a HUD tile', async () => {
    const onOpen = vi.fn()
    const onMenu = vi.fn()
    const user = userEvent.setup()
    render(
      <Photo
        appearance="hud"
        src="/thumbnail.jpg"
        label="Open photo"
        waitForImage
        onOpen={onOpen}
        menu={{ label: 'Photo options', expanded: true, onClick: onMenu }}
      />
    )
    const open = screen.getByRole('button', { name: 'Open photo' })
    expect(open).toBeDisabled()
    expect(screen.queryByRole('button', { name: 'Photo options' })).not.toBeInTheDocument()
    fireEvent.load(open.querySelector('img')!)
    const options = screen.getByRole('button', { name: 'Photo options' })
    expect(options).toHaveAttribute('aria-expanded', 'true')
    expect(options.querySelector('svg')).toHaveAttribute('aria-hidden', 'true')
    await user.click(options)
    expect(onMenu).toHaveBeenCalledOnce()
    await user.click(open)
    expect(onOpen).toHaveBeenCalledOnce()
  })

  it('waits for the new thumbnail if the previous source was already ready', () => {
    const onOpen = vi.fn()
    const { rerender } = render(
      <Photo src="/first.jpg" label="Open photo" onOpen={onOpen} waitForImage />
    )
    const open = screen.getByRole('button', { name: 'Open photo' })
    fireEvent.load(open.querySelector('img')!)
    expect(open).toBeEnabled()
    rerender(<Photo src="/second.jpg" label="Open photo" onOpen={onOpen} waitForImage />)
    const next = screen.getByRole('button', { name: 'Open photo' })
    expect(next).toBeDisabled()
    fireEvent.error(next.querySelector('img')!)
    expect(next).toBeDisabled()
  })
})
