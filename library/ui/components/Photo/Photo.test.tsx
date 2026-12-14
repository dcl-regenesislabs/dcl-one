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
