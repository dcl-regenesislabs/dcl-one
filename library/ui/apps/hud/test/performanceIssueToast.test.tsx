import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { getPref, PREF, setPref } from '@explorer-core/lib/prefs'
import { dismissToast, ToastHost } from '../design'
import {
  describePerformanceIssue,
  offerPerformanceIssueReport,
  PERFORMANCE_ISSUE_TOAST_KEY
} from '../features/performance/performanceIssueToast'

const freeze = { type: 'freeze', seconds: 2.5 } as const

beforeEach(() => setPref(PREF.performanceIssuePromptDismissed, '0'))
afterEach(() => act(() => dismissToast(PERFORMANCE_ISSUE_TOAST_KEY)))

describe('performance issue report offer', () => {
  it('describes a freeze and a low frame rate', () => {
    expect(describePerformanceIssue(freeze)).toBe('The client froze for 2.5 seconds.')
    expect(describePerformanceIssue({ type: 'lowFrameRate', fps: 9.4 })).toBe('The frame rate averaged 9 FPS.')
  })

  it('offers a report that runs the report action', async () => {
    const report = vi.fn()
    render(<ToastHost />)
    act(() => offerPerformanceIssueReport(freeze, { popupOpen: false, report }))
    expect(screen.getByText('Performance issue detected')).toBeTruthy()
    expect(screen.getByText('The client froze for 2.5 seconds.')).toBeTruthy()
    await userEvent.click(screen.getByRole('button', { name: 'Report the performance issue' }))
    expect(report).toHaveBeenCalledOnce()
    expect(screen.queryByText('Performance issue detected')).toBeNull()
  })

  it('shows one offer, the latest issue', () => {
    render(<ToastHost />)
    act(() => offerPerformanceIssueReport(freeze, { popupOpen: false, report: () => undefined }))
    act(() => offerPerformanceIssueReport({ type: 'lowFrameRate', fps: 9 }, { popupOpen: false, report: () => undefined }))
    expect(screen.getAllByText('Performance issue detected')).toHaveLength(1)
    expect(screen.getByText('The frame rate averaged 9 FPS.')).toBeTruthy()
  })

  it('offers nothing while a popup is open', () => {
    render(<ToastHost />)
    act(() => offerPerformanceIssueReport(freeze, { popupOpen: true, report: () => undefined }))
    expect(screen.queryByText('Performance issue detected')).toBeNull()
  })

  it('stores "Don\'t show this again" and offers nothing after it', async () => {
    render(<ToastHost />)
    act(() => offerPerformanceIssueReport(freeze, { popupOpen: false, report: () => undefined }))
    await userEvent.click(screen.getByRole('checkbox', { name: "Don't show this again" }))
    expect(getPref(PREF.performanceIssuePromptDismissed)).toBe('1')
    await userEvent.click(screen.getByRole('button', { name: 'Dismiss' }))
    act(() => offerPerformanceIssueReport(freeze, { popupOpen: false, report: () => undefined }))
    expect(screen.queryByText('Performance issue detected')).toBeNull()
  })
})
