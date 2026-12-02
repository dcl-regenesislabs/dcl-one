import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { getPref, PREF, setPref } from '@explorer-core/lib/prefs'
import type { UnattendedRun } from '@explorer-core/hostContract'
import { dismissToast, openPopup, resetPopups, ToastHost } from '../design'
import {
  describePerformanceIssue,
  offerPerformanceIssueReport,
  PERFORMANCE_ISSUE_TOAST_KEY
} from '../features/performance/performanceIssueToast'
import { enterAsGuest, renderSession } from './harness'

const host = vi.hoisted(() => ({ native: false, unattended: false }))
vi.mock('@hud-host', async (importOriginal) => ({
  ...(await importOriginal<object>()),
  isNativeHud: () => host.native,
  unattendedRun: () => (host.unattended ? ({} as UnattendedRun) : null)
}))

const freeze = { type: 'freeze', seconds: 2.5 } as const

beforeEach(() => setPref(PREF.performanceIssuePromptDismissed, '0'))
afterEach(() => {
  act(() => dismissToast(PERFORMANCE_ISSUE_TOAST_KEY))
  act(() => resetPopups())
  host.native = false
  host.unattended = false
  vi.restoreAllMocks()
})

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

  it('keeps the shown offer until it goes, then offers the next issue', async () => {
    render(<ToastHost />)
    act(() => offerPerformanceIssueReport(freeze, { popupOpen: false, report: () => undefined }))
    act(() => offerPerformanceIssueReport({ type: 'lowFrameRate', fps: 9 }, { popupOpen: false, report: () => undefined }))
    expect(screen.getAllByText('Performance issue detected')).toHaveLength(1)
    expect(screen.getByText('The client froze for 2.5 seconds.')).toBeTruthy()
    await userEvent.click(screen.getByRole('button', { name: 'Dismiss the performance issue offer' }))
    act(() => offerPerformanceIssueReport({ type: 'lowFrameRate', fps: 9 }, { popupOpen: false, report: () => undefined }))
    expect(screen.getByText('The frame rate averaged 9 FPS.')).toBeTruthy()
  })

  it('unticking writes the choice back, and Report keeps a ticked one', async () => {
    const report = vi.fn()
    render(<ToastHost />)
    act(() => offerPerformanceIssueReport(freeze, { popupOpen: false, report }))
    const box = screen.getByRole('checkbox', { name: "Don't show this again" })
    await userEvent.click(box)
    await userEvent.click(box)
    expect(getPref(PREF.performanceIssuePromptDismissed)).toBe('0')
    await userEvent.click(box)
    await userEvent.click(screen.getByRole('button', { name: 'Report the performance issue' }))
    expect(report).toHaveBeenCalledOnce()
    expect(getPref(PREF.performanceIssuePromptDismissed)).toBe('1')
  })

  it('a popup opening takes the offer down', () => {
    render(<ToastHost />)
    act(() => offerPerformanceIssueReport(freeze, { popupOpen: false, report: () => undefined }))
    act(() => {
      openPopup(() => null)
    })
    expect(screen.queryByText('Performance issue detected')).toBeNull()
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
    await userEvent.click(screen.getByRole('button', { name: 'Dismiss the performance issue offer' }))
    act(() => offerPerformanceIssueReport(freeze, { popupOpen: false, report: () => undefined }))
    expect(screen.queryByText('Performance issue detected')).toBeNull()
  })
})

describe('performance issue report offer in the session', () => {
  const issue = { kind: 'performanceIssue', issue: freeze } as const
  const report = () => screen.queryByRole('button', { name: 'Report the performance issue' })

  it('Report opens the help page on the web', async () => {
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    const h = renderSession()
    await enterAsGuest(h)
    render(<ToastHost />)
    act(() => h.driver.emit(issue))
    await userEvent.click(report()!)
    expect(open).toHaveBeenCalledWith('https://decentraland.org/help/', '_blank', 'noopener')
  })

  it('Report asks the engine for its support page on the native HUD', async () => {
    host.native = true
    const h = renderSession()
    await enterAsGuest(h)
    render(<ToastHost />)
    act(() => h.driver.emit(issue))
    await userEvent.click(report()!)
    expect(h.driver.last('navAction')).toEqual({ kind: 'navAction', action: 'support' })
  })

  it('offers a low frame rate through the session', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    render(<ToastHost />)
    act(() => h.driver.emit({ kind: 'performanceIssue', issue: { type: 'lowFrameRate', fps: 9 } }))
    expect(screen.getByText('The frame rate averaged 9 FPS.')).toBeTruthy()
  })

  it('offers nothing on an unattended run', async () => {
    host.unattended = true
    const h = renderSession()
    await enterAsGuest(h)
    render(<ToastHost />)
    act(() => h.driver.emit(issue))
    expect(report()).toBeNull()
  })

  it('offers nothing while a popup is open', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    render(<ToastHost />)
    act(() => {
      openPopup(() => null)
    })
    act(() => h.driver.emit(issue))
    expect(report()).toBeNull()
  })

  it('takes the offer down when the account signs out', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    render(<ToastHost />)
    act(() => h.driver.emit(issue))
    expect(report()).not.toBeNull()
    act(() => h.session().logout())
    expect(report()).toBeNull()
  })
})
