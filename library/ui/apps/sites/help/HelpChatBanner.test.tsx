// @vitest-environment jsdom
import { cleanup, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi, type MockInstance } from 'vitest'

import { HelpChatBanner } from './HelpChatBanner'

const EMAIL = {
  address: 'support@example.com',
  label: 'Email support',
  copyLabel: 'Copy email',
  copiedLabel: 'Copied',
  copySuccessAnnouncement: 'Support email copied.',
  copyFailureAnnouncement: 'Could not copy the support email.',
  copyFailureHint: 'Copy failed. Try again'
}
const COPY = { title: 'Need help?', subtitle: 'Contact the support team.', actionLabel: 'Chat Now' }

afterEach(cleanup)

describe('HelpChatBanner', () => {
  describe('when the email-only banner first appears', () => {
    beforeEach(() => {
      const view = render(<button type="button">Keep focus here</button>)
      screen.getByRole('button', { name: 'Keep focus here' }).focus()
      view.rerender(
        <>
          <button type="button">Keep focus here</button>
          <HelpChatBanner {...COPY} emailAction={EMAIL} />
        </>
      )
    })

    it('should offer the support email link with no chat action', () => {
      expect(screen.getByRole('link', { name: EMAIL.label })).toHaveAttribute(
        'href',
        'mailto:support@example.com'
      )
      expect(screen.queryByRole('button', { name: COPY.actionLabel })).toBeNull()
    })

    it('should leave focus outside the banner', () => {
      expect(screen.getByRole('button', { name: 'Keep focus here' })).toHaveFocus()
    })
  })

  describe('when the visitor copies the support address', () => {
    let user: ReturnType<typeof userEvent.setup>
    let writeText: MockInstance<Clipboard['writeText']>

    beforeEach(() => {
      user = userEvent.setup()
      writeText = vi.spyOn(navigator.clipboard, 'writeText')
      render(<HelpChatBanner {...COPY} emailAction={EMAIL} />)
    })

    afterEach(() => writeText.mockRestore())

    it('should copy the address and show confirmation', async () => {
      writeText.mockResolvedValueOnce(undefined)
      await user.click(screen.getByRole('button', { name: 'Copy email' }))
      expect(writeText).toHaveBeenCalledWith(EMAIL.address)
      await waitFor(() => expect(screen.getByText('Copied')).toBeVisible())
    })

    it('should allow a retry if clipboard access fails', async () => {
      writeText.mockRejectedValueOnce(new Error('Clipboard access denied'))
      writeText.mockResolvedValueOnce(undefined)
      await user.click(screen.getByRole('button', { name: 'Copy email' }))
      expect(await screen.findByText(EMAIL.copyFailureHint)).toBeVisible()
      expect(screen.getByRole('status')).toHaveTextContent(EMAIL.copyFailureAnnouncement)
      await user.click(screen.getByRole('button', { name: EMAIL.copyLabel }))
      await waitFor(() => expect(screen.getByText('Copied')).toBeVisible())
    })
  })

  describe('when chat becomes unavailable after the email option is shown', () => {
    beforeEach(() => {
      const view = render(<HelpChatBanner {...COPY} emailAction={EMAIL} onAction={() => {}} />)
      screen.getByRole('button', { name: COPY.actionLabel }).focus()
      view.rerender(<HelpChatBanner {...COPY} emailAction={EMAIL} />)
    })

    it('should move focus from the removed chat button to the existing email action', () => {
      expect(screen.getByRole('link', { name: EMAIL.label })).toHaveFocus()
    })
  })
})
