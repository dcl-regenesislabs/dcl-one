import { describe, it, expect, vi, afterEach } from 'vitest'
import { act, fireEvent, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { ToastHost } from '../../design'
import { Sidebar } from '../../features/sidebar/Sidebar'
import { NEARBY_VOICE_BLOCKED } from '../../features/voice/NearbyVoiceRefusals'
import { setBindingsSnapshot } from '../../lib/bindingLabels'
import type { Setting } from '@explorer-core/engine/protocol'
import { fakeSession } from '../harness'

const setting = (name: string, value: number): Setting => ({ name, category: 'audio', description: '', minValue: 0, maxValue: 100, namedVariants: [], value, default: 100, stepSize: 1, disabled: false })
const audio = (hear: number, volume = 70): Setting[] => [setting('Hear Nearby Voice', hear), setting('Voice Volume', volume)]

function renderSidebar(over: { enabled?: boolean; available?: boolean; sceneBlocked?: boolean; keyHeld?: boolean; list?: Setting[] } = {}) {
  const { list = audio(1), ...mic } = over
  const s = fakeSession()
  s.mic = { ...s.mic, available: true, enabled: false, toggle: vi.fn(), ...mic }
  s.settings = { ...s.settings, list, set: vi.fn(), load: vi.fn() }
  const view = render(<><Sidebar session={s} /><ToastHost /></>)
  return Object.assign(s, {
    rerender: (mic: Partial<typeof s.mic>, list = s.settings.list) =>
      view.rerender(<><Sidebar session={{ ...s, mic: { ...s.mic, ...mic }, settings: { ...s.settings, list } }} /><ToastHost /></>)
  })
}

afterEach(() => {
  localStorage.clear()
  setBindingsSnapshot([]) // module store leaks across tests
})

describe('nearby voice', () => {
  it('the voice button opens the popover instead of toggling the mic', async () => {
    const s = renderSidebar()
    await userEvent.click(screen.getByRole('button', { name: 'Nearby Voice' }))
    expect(screen.getByRole('dialog', { name: 'Nearby voice' })).toBeInTheDocument()
    expect(vi.mocked(s.mic.toggle)).not.toHaveBeenCalled()
    expect(vi.mocked(s.settings.load)).toHaveBeenCalled()
  })

  it('a press on the popover keeps it open, a press outside closes it', async () => {
    renderSidebar()
    await userEvent.click(screen.getByRole('button', { name: 'Nearby Voice' }))
    fireEvent.pointerDown(screen.getByRole('dialog', { name: 'Nearby voice' }))
    expect(screen.getByRole('dialog', { name: 'Nearby voice' })).toBeInTheDocument()
    fireEvent.pointerDown(document.body)
    expect(screen.queryByRole('dialog', { name: 'Nearby voice' })).toBeNull()
  })

  it('Speak opens the mic, and the hint follows it', async () => {
    const s = renderSidebar()
    await userEvent.click(screen.getByRole('button', { name: 'Nearby Voice' }))
    await userEvent.click(screen.getByRole('button', { name: 'Speak' }))
    expect(vi.mocked(s.mic.toggle)).toHaveBeenCalledTimes(1)
  })

  it('a mic the talk key holds open says to release the key, one Speak opened says to press it', async () => {
    act(() => setBindingsSnapshot([[{ System: 'Microphone' }, ['KeyT']]]))
    const s = renderSidebar({ enabled: true, keyHeld: true })
    await userEvent.click(screen.getByRole('button', { name: 'Nearby Voice' }))
    expect(screen.getByRole('dialog', { name: 'Nearby voice' })).toHaveTextContent('Release [T] to stop speaking')
    s.rerender({ enabled: true, keyHeld: false })
    expect(screen.getByRole('dialog', { name: 'Nearby voice' })).toHaveTextContent('Press [T] to stop speaking')
    s.rerender({ enabled: false, keyHeld: false })
    expect(screen.getByRole('dialog', { name: 'Nearby voice' })).toHaveTextContent('Hold [T] to speak momentarily')
  })

  it('the slider sets the incoming voice volume', async () => {
    const s = renderSidebar()
    await userEvent.click(screen.getByRole('button', { name: 'Nearby Voice' }))
    const slider = screen.getByRole('slider', { name: 'Voice volume' })
    expect(slider).toHaveValue('70')
    fireEvent.change(slider, { target: { value: '40' } })
    expect(vi.mocked(s.settings.set)).toHaveBeenLastCalledWith('Voice Volume', 40)
  })

  it('the Hear others switch writes the engine setting and closes the popover; the volume and the mic are the engine\'s to change', async () => {
    const s = renderSidebar({ enabled: true })
    await userEvent.click(screen.getByRole('button', { name: 'Nearby Voice' }))
    await userEvent.click(screen.getByRole('switch', { name: 'Hear others' }))
    expect(vi.mocked(s.settings.set).mock.calls).toEqual([['Hear Nearby Voice', 0]])
    expect(vi.mocked(s.mic.toggle)).not.toHaveBeenCalled()
    expect(screen.queryByRole('dialog', { name: 'Nearby voice' })).toBeNull()
    s.rerender({ enabled: false }, audio(0))
    expect(screen.getByRole('button', { name: 'Nearby Voice' })).toHaveAttribute('data-voice', 'off')
    await userEvent.click(screen.getByRole('button', { name: 'Nearby Voice' }))
    expect(screen.queryByRole('slider', { name: 'Voice volume' })).toBeNull()
    await userEvent.click(screen.getByRole('switch', { name: 'Hear others' }))
    expect(vi.mocked(s.settings.set)).toHaveBeenLastCalledWith('Hear Nearby Voice', 1)
  })

  it('a device that stores Hear others as off hands the choice and the volume to the engine once', () => {
    localStorage.setItem('nearbyVoiceDisabled', 'true')
    localStorage.setItem('nearbyVoiceVolume', '55')
    const s = renderSidebar({ list: [] })
    expect(vi.mocked(s.settings.set)).not.toHaveBeenCalled()
    s.rerender({}, audio(1, 0))
    expect(vi.mocked(s.settings.set).mock.calls).toEqual([['Hear Nearby Voice', 0], ['Voice Volume', 55]])
    s.rerender({}, audio(0, 55))
    expect(vi.mocked(s.settings.set)).toHaveBeenCalledTimes(2)
    expect(localStorage.getItem('nearbyVoiceDisabled')).toBe('false')
  })

  it('without a microphone, Speak is disabled and says why', async () => {
    renderSidebar({ available: false })
    await userEvent.click(screen.getByRole('button', { name: 'Nearby Voice' }))
    expect(screen.getByRole('button', { name: 'Speak' })).toBeDisabled()
    expect(screen.getByText('No microphone available')).toBeInTheDocument()
  })

  it('in a scene that turns nearby voice off, the popover opens with Speak disabled and hearing adjustable', async () => {
    const s = renderSidebar({ sceneBlocked: true })
    const button = screen.getByRole('button', { name: 'Nearby Voice' })
    expect(button).toHaveAttribute('data-voice', 'blocked')
    expect(button.querySelector('[data-indicator]')).toBeNull()
    await userEvent.click(button)
    expect(screen.getByRole('dialog', { name: 'Nearby voice' })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Speak' })).toBeDisabled()
    expect(screen.getByText(NEARBY_VOICE_BLOCKED)).toBeInTheDocument()
    expect(screen.getByRole('switch', { name: 'Hear others' })).toBeEnabled()
    fireEvent.change(screen.getByRole('slider', { name: 'Voice volume' }), { target: { value: '40' } })
    expect(vi.mocked(s.settings.set)).toHaveBeenLastCalledWith('Voice Volume', 40)
  })

  it('walking into a scene that turns nearby voice off keeps the open popover and disables Speak', async () => {
    const s = renderSidebar()
    await userEvent.click(screen.getByRole('button', { name: 'Nearby Voice' }))
    expect(screen.getByRole('button', { name: 'Speak' })).toBeEnabled()
    s.rerender({ sceneBlocked: true })
    expect(screen.getByRole('dialog', { name: 'Nearby voice' })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Speak' })).toBeDisabled()
  })
})
