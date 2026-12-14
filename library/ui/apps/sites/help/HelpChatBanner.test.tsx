// @vitest-environment jsdom
import { act, cleanup, render, screen, waitFor } from '@testing-library/react'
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

    it('should announce the copy once, keeping the visible confirmation out of the accessibility tree', async () => {
      writeText.mockResolvedValueOnce(undefined)
      await user.click(screen.getByRole('button', { name: EMAIL.copyLabel }))
      expect((await screen.findByRole('status')).textContent).toBe(EMAIL.copySuccessAnnouncement)
      expect(screen.getByText(EMAIL.copiedLabel).closest('[aria-hidden="true"]')).not.toBeNull()
    })

    it('should keep the failure hint out of the reading order and describe Copy email with it', async () => {
      writeText.mockRejectedValueOnce(new Error('Clipboard access denied'))
      await user.click(screen.getByRole('button', { name: EMAIL.copyLabel }))
      const hint = await screen.findByText(EMAIL.copyFailureHint)
      expect(hint.closest('[aria-hidden="true"]')).not.toBeNull()
      expect(screen.getByRole('button', { name: EMAIL.copyLabel })).toHaveAccessibleDescription(
        EMAIL.copyFailureHint
      )
    })

    it('should keep the failure hint until a retry copies the address, then clear it', async () => {
      writeText.mockRejectedValueOnce(new Error('Clipboard access denied'))
      let finishCopy!: () => void
      writeText.mockReturnValueOnce(new Promise<void>((resolve) => (finishCopy = resolve)))
      await user.click(screen.getByRole('button', { name: EMAIL.copyLabel }))
      expect(await screen.findByText(EMAIL.copyFailureHint)).toBeVisible()
      await user.click(screen.getByRole('button', { name: EMAIL.copyLabel }))
      expect(screen.getByText(EMAIL.copyFailureHint)).toBeVisible()
      await act(async () => finishCopy())
      await waitFor(() =>
        expect(screen.getByRole('status')).toHaveTextContent(EMAIL.copySuccessAnnouncement)
      )
      expect(screen.queryByText(EMAIL.copyFailureHint)).toBeNull()
      expect(
        screen.getByRole('button', { name: EMAIL.copyLabel })
      ).not.toHaveAccessibleDescription()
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

  describe('when clipboard access fails and the visitor waits', () => {
    let writeText: MockInstance<Clipboard['writeText']>

    beforeEach(() => {
      vi.useFakeTimers({ shouldAdvanceTime: true })
      writeText = vi.spyOn(navigator.clipboard, 'writeText')
      writeText.mockRejectedValue(new Error('Clipboard access denied'))
      render(<HelpChatBanner {...COPY} emailAction={EMAIL} />)
    })

    afterEach(() => {
      writeText.mockRestore()
      vi.useRealTimers()
    })

    it('should keep the failure hint visible after the announcement clears', async () => {
      const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime })
      await user.click(screen.getByRole('button', { name: EMAIL.copyLabel }))
      expect(await screen.findByText(EMAIL.copyFailureHint)).toBeVisible()
      await act(() => vi.advanceTimersByTimeAsync(10_000))
      expect(screen.getByRole('status')).toBeEmptyDOMElement()
      expect(screen.getByText(EMAIL.copyFailureHint)).toBeVisible()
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
