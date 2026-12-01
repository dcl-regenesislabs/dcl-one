import { render, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'

import { FieldError as PublicFieldError } from '../../index'
import { InputExplorerNames } from '../InputExplorerNames/InputExplorerNames'
import { InputWebCreatorTools } from '../InputWebCreatorTools/InputWebCreatorTools'
import { FieldError } from './InputField'
import { WebTextarea } from './InputFieldWebControls'

/** The parts that decide how an error line looks: the row, its icon and its message. */
function anatomy(message: HTMLElement) {
  const row = message.parentElement!
  const icon = row.querySelector('svg')!
  return {
    row: row.className,
    surface: row.getAttribute('data-surface'),
    children: row.childElementCount,
    icon: [icon.getAttribute('class'), icon.getAttribute('width'), icon.getAttribute('height')],
    iconHidden: icon.getAttribute('aria-hidden'),
    message: message.className
  }
}

describe('when a FieldError has a message', () => {
  it('should be the public FieldError of the package entry', () => {
    expect(PublicFieldError).toBe(FieldError)
  })

  it('should draw the hidden web icon beside the message, under the id a control describes itself with', () => {
    render(
      <>
        <button type="button" aria-describedby="evidence-error">
          Add File
        </button>
        <FieldError id="evidence-error">Please upload the evidence of your issue</FieldError>
      </>
    )
    const message = screen.getByText('Please upload the evidence of your issue')
    expect(message).toHaveAttribute('id', 'evidence-error')
    expect(anatomy(message)).toEqual({
      row: 'errorRow',
      surface: 'web',
      children: 2,
      icon: ['errorIcon', '16', '16'],
      iconHidden: 'true',
      message: 'error'
    })
    expect(
      screen.getByRole('button', {
        name: 'Add File',
        description: 'Please upload the evidence of your issue'
      })
    ).toBeInTheDocument()
  })

  it('should draw the Explorer icon on the explorer surface', () => {
    render(<FieldError surface="explorer">Name taken</FieldError>)
    expect(anatomy(screen.getByText('Name taken'))).toMatchObject({
      surface: 'explorer',
      icon: ['errorIcon', '15', '15']
    })
  })

  it('should not announce itself as a live status or alert', () => {
    render(<FieldError>Name taken</FieldError>)
    expect(screen.queryByRole('status')).toBeNull()
    expect(screen.queryByRole('alert')).toBeNull()
  })
})

describe('when a FieldError has no message', () => {
  it.each([
    ['missing', undefined],
    ['empty', ''],
    ['blank', '   ']
  ])('should render nothing when the message is %s', (_, message) => {
    const { container } = render(<FieldError id="evidence-error">{message}</FieldError>)
    expect(container).toBeEmptyDOMElement()
  })
})

describe('when a shared field shows its error', () => {
  it.each([
    ['InputWebCreatorTools', 'web', <InputWebCreatorTools key="f" id="f" label="Email" error="Bad" />],
    ['WebTextarea', 'web', <WebTextarea key="f" id="f" label="Details" error="Bad" />],
    ['InputExplorerNames', 'explorer', <InputExplorerNames key="f" id="f" label="Name" error="Bad" />]
  ] as const)('should draw the %s error as a FieldError on its surface', (_, surface, field) => {
    const { unmount } = render(field)
    const shared = anatomy(screen.getByText('Bad'))
    expect(screen.getByText('Bad')).toHaveAttribute('id', 'f-error')
    unmount()
    render(
      <FieldError id="f-error" surface={surface}>
        Bad
      </FieldError>
    )
    expect(shared).toEqual(anatomy(screen.getByText('Bad')))
  })
})
