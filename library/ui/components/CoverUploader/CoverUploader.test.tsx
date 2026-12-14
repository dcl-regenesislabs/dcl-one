import '@testing-library/jest-dom/vitest'
import { fireEvent, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it, vi } from 'vitest'
import { CoverUploader } from './CoverUploader'

const picture = () => new File(['x'], 'cover.png', { type: 'image/png' })

describe('when CoverUploader is empty', () => {
  it('should show its texts and pass the picked file on', async () => {
    const onSelect = vi.fn()
    const { container } = render(
      <CoverUploader
        label="Choose a cover"
        title="Select an event cover"
        description="Choose a picture from your gallery or drop it here"
        sizeHint="Recommended size: 1340 × 670"
        accept="image/png"
        onSelect={onSelect}
      />
    )
    expect(container.firstElementChild).toHaveAttribute('data-state', 'empty')
    expect(screen.getByText('Select an event cover')).toBeInTheDocument()
    expect(screen.getByText('Recommended size: 1340 × 670')).toBeInTheDocument()
    const input = container.querySelector('input[type="file"]') as HTMLInputElement
    expect(input).toHaveAttribute('accept', 'image/png')
    const file = picture()
    await userEvent.upload(input, file)
    expect(onSelect).toHaveBeenCalledWith(file)
    expect(input.value).toBe('')
  })

  it('should open the picker from the box and from its edit button', async () => {
    const { container } = render(<CoverUploader label="Choose a picture" editLabel="Edit picture" onSelect={() => {}} />)
    const input = container.querySelector('input[type="file"]') as HTMLInputElement
    const click = vi.spyOn(input, 'click')
    await userEvent.click(screen.getByRole('button', { name: 'Choose a picture' }))
    await userEvent.click(screen.getByRole('button', { name: 'Edit picture' }))
    expect(click).toHaveBeenCalledTimes(2)
  })

  it('should take a dropped file and mark the drag over it', () => {
    const onSelect = vi.fn()
    const { container } = render(<CoverUploader label="Choose a picture" onSelect={onSelect} />)
    const root = container.firstElementChild as HTMLElement
    fireEvent.dragOver(root, { dataTransfer: { files: [] } })
    expect(root).toHaveAttribute('data-dragging', 'true')
    const file = picture()
    fireEvent.drop(root, { dataTransfer: { files: [file] } })
    expect(root).not.toHaveAttribute('data-dragging')
    expect(onSelect).toHaveBeenCalledWith(file)
  })

  it('should keep the drag over the box children and end it outside the box', () => {
    const { container } = render(<CoverUploader label="Choose a picture" title="Select" editLabel="Edit" onSelect={() => {}} />)
    const root = container.firstElementChild as HTMLElement
    fireEvent.dragOver(root, { dataTransfer: { files: [] } })
    // jsdom has no DragEvent to carry `relatedTarget`; a mouse event of the same type does.
    const leave = (from: Element, to: Element) =>
      fireEvent(from, new MouseEvent('dragleave', { bubbles: true, relatedTarget: to }))
    leave(screen.getByText('Select'), screen.getByRole('button', { name: 'Edit' }))
    expect(root).toHaveAttribute('data-dragging', 'true')
    leave(root, document.body)
    expect(root).not.toHaveAttribute('data-dragging')
  })
})

describe('when CoverUploader has a picture or an error', () => {
  it('should show the picture without the empty content', () => {
    const { container } = render(
      <CoverUploader label="Choose a picture" title="Select" image="data:image/png;base64,AA==" onSelect={() => {}} />
    )
    const root = container.firstElementChild as HTMLElement
    expect(root).toHaveAttribute('data-state', 'filled')
    expect(root.style.getPropertyValue('--cover-image')).toContain('data:image/png;base64,AA==')
    expect(screen.queryByText('Select')).not.toBeInTheDocument()
  })

  it('should describe the box with the error message', () => {
    const { container } = render(<CoverUploader label="Choose a picture" error="The file is too large." onSelect={() => {}} />)
    expect(container.firstElementChild).toHaveAttribute('data-state', 'error')
    expect(screen.getByRole('button', { name: 'Choose a picture' })).toHaveAccessibleDescription('The file is too large.')
  })

  it('should keep the picture and describe the box with the error when both are set', () => {
    const { container } = render(
      <CoverUploader
        label="Choose a picture"
        title="Select"
        image="data:image/png;base64,AA=="
        error="The file is too large."
        onSelect={() => {}}
      />
    )
    const root = container.firstElementChild as HTMLElement
    expect(root).toHaveAttribute('data-state', 'error')
    expect(root).toHaveAttribute('data-filled', 'true')
    expect(root.style.getPropertyValue('--cover-image')).toContain('data:image/png;base64,AA==')
    expect(container.querySelector('svg rect')).toBeInTheDocument()
    expect(screen.queryByText('Select')).not.toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Choose a picture' })).toHaveAccessibleDescription('The file is too large.')
  })

  it('should refuse a pick and a drop while disabled', async () => {
    const onSelect = vi.fn()
    const { container } = render(<CoverUploader label="Choose a picture" editLabel="Edit" disabled onSelect={onSelect} />)
    expect(screen.getByRole('button', { name: 'Choose a picture' })).toBeDisabled()
    expect(screen.getByRole('button', { name: 'Edit' })).toBeDisabled()
    fireEvent.drop(container.firstElementChild as HTMLElement, { dataTransfer: { files: [picture()] } })
    expect(onSelect).not.toHaveBeenCalled()
  })
})
