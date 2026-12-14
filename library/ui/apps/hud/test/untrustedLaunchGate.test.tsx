// The launch gate's option to stop asking about the exact values shown
// (features/gate/UntrustedLaunchGate.tsx, over @explorer-core/lib/launchAllowed).
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import type { UntrustedParam } from '@explorer-core/hostContract'
import { allowedLaunchValues, isLaunchValueAllowed, resetLaunchAllowed } from '@explorer-core/lib/launchAllowed'
import { UntrustedLaunchGate } from '../features/gate/UntrustedLaunchGate'

const REALM: UntrustedParam = { name: 'realm', value: 'https://realm.example.test', warning: 'Starts you in a realm on this server.', canRemember: true }
const CATALYST: UntrustedParam = { name: 'catalyst', value: 'https://peer.example.test', warning: 'Points the catalyst at this server.', canRemember: true }
const SCENE_JS: UntrustedParam = { name: 'sceneJs', value: 'on', warning: 'Runs scenes in the browser.', canRemember: false }
const LAN_REALM: UntrustedParam = { name: 'realm', value: 'http://192.168.1.20:8000', warning: 'Starts you in a realm on this server.', canRemember: true }

beforeEach(() => {
  localStorage.clear()
  resetLaunchAllowed()
})

describe("the launch gate's always-allow option", () => {
  it('is out of sight until Advanced, and off', async () => {
    render(<UntrustedLaunchGate params={[REALM]} onProceed={vi.fn()} />)
    expect(screen.queryByRole('checkbox')).toBeNull()
    await userEvent.click(screen.getByRole('button', { name: /advanced/i }))
    expect(screen.getByRole('checkbox', { name: 'Always allow this exact realm on this device' })).not.toBeChecked()
  })

  it('is the label it shows, described by what it means, and toggles from its text', async () => {
    render(<UntrustedLaunchGate params={[REALM]} onProceed={vi.fn()} />)
    await userEvent.click(screen.getByRole('button', { name: /advanced/i }))
    const box = screen.getByRole('checkbox', { name: 'Always allow this exact realm on this device' })
    expect(box).toHaveAccessibleDescription(/The next link with exactly this value will not stop here\./)
    await userEvent.click(screen.getByText('Always allow this exact realm on this device'))
    expect(box).toBeChecked()
  })

  it('says how long the control lasts: this tab, or every later link once it is ticked', async () => {
    render(<UntrustedLaunchGate params={[REALM]} onProceed={vi.fn()} />)
    await userEvent.click(screen.getByRole('button', { name: /advanced/i }))
    expect(screen.getByText(/full control of your session for as long as this tab is open\./)).toBeInTheDocument()
    await userEvent.click(screen.getByRole('checkbox'))
    expect(screen.queryByText(/for as long as this tab is open/)).toBeNull()
    expect(screen.getByText(/full control of your session, now and each time a later link carries exactly this value\./)).toBeInTheDocument()
  })

  it('remembers nothing when the player continues without it', async () => {
    const onProceed = vi.fn()
    render(<UntrustedLaunchGate params={[REALM]} onProceed={onProceed} />)
    await userEvent.click(screen.getByRole('button', { name: /advanced/i }))
    await userEvent.click(screen.getByRole('button', { name: /continue anyway/i }))
    expect(onProceed).toHaveBeenCalledTimes(1)
    expect(allowedLaunchValues()).toEqual([])
  })

  it('remembers nothing when it is ticked and the player exits or never continues', async () => {
    render(<UntrustedLaunchGate params={[REALM]} onProceed={vi.fn()} />)
    await userEvent.click(screen.getByRole('button', { name: /advanced/i }))
    await userEvent.click(screen.getByRole('checkbox'))
    expect(screen.getByRole('checkbox')).toBeChecked()
    expect(allowedLaunchValues()).toEqual([])
  })

  it('remembers the exact values shown once ticked and continued', async () => {
    const onProceed = vi.fn()
    render(<UntrustedLaunchGate params={[REALM, CATALYST]} onProceed={onProceed} />)
    await userEvent.click(screen.getByRole('button', { name: /advanced/i }))
    await userEvent.click(screen.getByRole('checkbox', { name: 'Always allow these exact values on this device: realm, catalyst' }))
    await userEvent.click(screen.getByRole('button', { name: /continue anyway/i }))
    expect(onProceed).toHaveBeenCalledTimes(1)
    expect(allowedLaunchValues()).toEqual([
      ['realm', 'https://realm.example.test'],
      ['catalyst', 'https://peer.example.test']
    ])
    expect(isLaunchValueAllowed({ ...REALM, value: 'https://other.example.test' })).toBe(false)
  })

  it('names only the rows it covers, and leaves the others asking', async () => {
    render(<UntrustedLaunchGate params={[SCENE_JS, REALM]} onProceed={vi.fn()} />)
    await userEvent.click(screen.getByRole('button', { name: /advanced/i }))
    await userEvent.click(screen.getByRole('checkbox', { name: 'Always allow this exact realm on this device' }))
    await userEvent.click(screen.getByRole('button', { name: /continue anyway/i }))
    expect(allowedLaunchValues()).toEqual([['realm', 'https://realm.example.test']])
  })

  it('is not offered for a cleartext address off this machine', async () => {
    render(<UntrustedLaunchGate params={[LAN_REALM]} onProceed={vi.fn()} />)
    await userEvent.click(screen.getByRole('button', { name: /advanced/i }))
    expect(screen.queryByRole('checkbox')).toBeNull()
  })

  it('is not offered when no row can be remembered', async () => {
    const onProceed = vi.fn()
    render(<UntrustedLaunchGate params={[SCENE_JS]} onProceed={onProceed} />)
    await userEvent.click(screen.getByRole('button', { name: /advanced/i }))
    expect(screen.queryByRole('checkbox')).toBeNull()
    await userEvent.click(screen.getByRole('button', { name: /continue anyway/i }))
    expect(onProceed).toHaveBeenCalledTimes(1)
    expect(allowedLaunchValues()).toEqual([])
  })
})
