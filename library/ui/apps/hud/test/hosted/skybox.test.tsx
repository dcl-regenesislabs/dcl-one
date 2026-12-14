import { describe, it, expect, vi } from 'vitest'
import { act, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { Sidebar } from '../../features/sidebar/Sidebar'
import { SkyboxTime, formatHours } from '../../features/minimap/SkyboxTime'
import { enterAsGuest, fakeSession, renderSession } from '../harness'

// the bar's Shop opens the in-world Shop page where the host runs it, not a panel beside the bar
vi.mock('@hud-host', async (original) => ({ ...(await original<object>()), IN_WORLD_SHOP: true }))
// the Map button shows the minimap, which reads the map's layers and the place under the player
vi.mock('@explorer-core/features/map/mapApi', async (original) => ({
  ...await original<typeof import('@explorer-core/features/map/mapApi')>(),
  fetchLiveEvents: vi.fn(async () => []),
  fetchPoiParcels: vi.fn(async () => []),
  fetchPeers: vi.fn(async () => []),
  fetchPlaceAt: vi.fn(async () => null)
}))

describe('skybox', () => {
  it('has no button on the bar: its button is in the minimap footer', () => {
    render(<Sidebar session={fakeSession()} />)
    expect(screen.queryByRole('button', { name: 'Skybox' })).toBeNull()
    expect(screen.queryByRole('button', { name: 'Night/Day' })).toBeNull()
  })

  it('shows the time beside its button, which shows and hides the Auto switch and the slider', async () => {
    const skybox = { ...fakeSession().skybox, hours: 15.15 }
    const { rerender } = render(<SkyboxTime skybox={skybox} />)
    expect(screen.getByText('15:09')).toBeInTheDocument()
    expect(screen.queryByRole('switch')).toBeNull()
    expect(screen.queryByRole('slider')).toBeNull()
    const button = screen.getByRole('button', { name: 'Night/Day' })
    expect(button).toHaveAttribute('aria-expanded', 'false')
    await userEvent.click(button)
    expect(skybox.toggle).toHaveBeenCalledTimes(1)
    rerender(<SkyboxTime skybox={{ ...skybox, open: true }} />)
    expect(screen.getByRole('switch', { name: 'Auto' })).toBeChecked()
    expect(screen.getByRole('slider', { name: 'Time of day' })).toBeInTheDocument()
  })

  it('asks the engine for the time while it is shown', () => {
    const skybox = fakeSession().skybox
    const stop = vi.fn()
    vi.mocked(skybox.watch).mockReturnValue(stop)
    const { unmount } = render(<SkyboxTime skybox={skybox} />)
    expect(skybox.watch).toHaveBeenCalledTimes(1)
    unmount()
    expect(stop).toHaveBeenCalledTimes(1)
  })

  it('shows and hides its controls without closing a panel or the chat', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().settings.toggle())
    act(() => h.session().skybox.toggle())
    expect(h.session().skybox.open).toBe(true)
    expect(h.session().settings.open).toBe(true)
    act(() => h.session().settings.toggle())
    expect(h.session().skybox.open).toBe(true)
  })

  it('is off where the scene holds the time of day', () => {
    render(<SkyboxTime skybox={{ ...fakeSession().skybox, open: true, progressing: false, sceneLocked: true }} />)
    expect(screen.getByRole('switch')).toBeDisabled()
    expect(screen.getByRole('slider')).toBeDisabled()
  })

  it('locks the slider while time progression is on', async () => {
    const skybox = { ...fakeSession().skybox, open: true, hours: 18.5 }
    render(<SkyboxTime skybox={skybox} />)
    expect(screen.getByText('18:30')).toBeInTheDocument()
    expect(screen.getByRole('slider')).toBeDisabled()
    await userEvent.click(screen.getByRole('switch'))
    expect(skybox.setProgressing).toHaveBeenCalledWith(false)
  })

  it('watches the time of day while a footer shows it, freezes the clock at the hour shown, and drives /time off the chat path', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    expect(h.driver.sentOf('watchSkyTime')).toHaveLength(0)
    let stop = (): void => {}
    act(() => {
      stop = h.session().skybox.watch()
    })
    expect(h.driver.sentOf('watchSkyTime')).toEqual([{ kind: 'watchSkyTime', on: true }])
    h.driver.emit({ kind: 'skyTime', state: { hours: 18.5, locked: false, speed: 12, followsClock: true } })
    expect(h.session().skybox.hours).toBe(18.5)
    expect(h.session().skybox.progressing).toBe(true)

    // the clock ran on since the footer showed it
    h.driver.emit({ kind: 'skyTime', state: { hours: 19, locked: false, speed: 12, followsClock: true } })
    act(() => h.session().skybox.setProgressing(false))
    expect(h.session().skybox.hours).toBe(19)
    act(() => h.session().skybox.setHours(20))
    act(() => h.session().skybox.setProgressing(true))
    // Auto on asks for the day cycle's own time, not for the hour the slider was left on
    expect(h.driver.commands.filter(command => command.startsWith('/time'))).toEqual(['/time 19.00 0', '/time 20.00 0', '/time --day-cycle'])
    expect(h.driver.sentOf('consoleCommand')).toHaveLength(0)

    act(() => stop())
    expect(h.driver.sentOf('watchSkyTime')).toEqual([{ kind: 'watchSkyTime', on: true }, { kind: 'watchSkyTime', on: false }])
  })

  it('takes the lock, the hour and the clock from the engine as they change, without reading /time', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => void h.session().skybox.watch())
    // the day cycle runs and the player walks into a scene that sets the time
    h.driver.emit({ kind: 'skyTime', state: { hours: 23.75, locked: false, speed: 12, followsClock: true } })
    expect(h.session().skybox.sceneLocked).toBe(false)
    expect(h.session().skybox.hours).toBe(23.75)
    h.driver.emit({ kind: 'skyTime', state: { hours: 0.25, locked: false, speed: 12, followsClock: true } })
    expect(h.session().skybox.hours).toBe(0.25)
    h.driver.emit({ kind: 'skyTime', state: { hours: 22, locked: true, speed: 12, followsClock: false } })
    expect(h.session().skybox.sceneLocked).toBe(true)
    expect(h.session().skybox.hours).toBe(22)
    expect(h.session().skybox.progressing).toBe(true)

    // the player walks out with the clock stopped at six
    h.driver.emit({ kind: 'skyTime', state: { hours: 6, locked: false, speed: 0, followsClock: true } })
    expect(h.session().skybox.sceneLocked).toBe(false)
    expect(h.session().skybox.progressing).toBe(false)
    // the sky skips there, and the slider with it
    expect(h.session().skybox.hours).toBe(6)
    h.driver.emit({ kind: 'skyTime', state: { hours: 6.5, locked: false, speed: 0, followsClock: true } })
    expect(h.session().skybox.hours).toBe(6.5)
    expect(h.driver.commands.filter((command) => command.startsWith('/time'))).toHaveLength(0)
  })

  it('follows a stopped clock until the player drags the slider, then keeps the hour dragged to', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => void h.session().skybox.watch())
    h.driver.emit({ kind: 'skyTime', state: { hours: 6, locked: false, speed: 0, followsClock: true } })
    expect(h.session().skybox.hours).toBe(6)
    act(() => h.session().skybox.setHours(9))
    await new Promise((r) => setTimeout(r, 350))
    // the sky is still on its way to nine
    h.driver.emit({ kind: 'skyTime', state: { hours: 7.5, locked: false, speed: 0, followsClock: true } })
    expect(h.session().skybox.hours).toBe(9)

    // a scene's time takes the sky, and after it the stopped clock is followed again
    h.driver.emit({ kind: 'skyTime', state: { hours: 22, locked: false, speed: 0, followsClock: false } })
    expect(h.session().skybox.hours).toBe(22)
    h.driver.emit({ kind: 'skyTime', state: { hours: 9, locked: false, speed: 0, followsClock: true } })
    expect(h.session().skybox.hours).toBe(9)

    // shown again after another drag, it shows where the sky is
    act(() => h.session().skybox.setHours(12))
    await new Promise((r) => setTimeout(r, 350))
    act(() => h.session().skybox.toggle())
    act(() => h.session().skybox.toggle())
    h.driver.emit({ kind: 'skyTime', state: { hours: 11, locked: false, speed: 0, followsClock: true } })
    expect(h.session().skybox.hours).toBe(11)
  })

  it('goes back to the time of the day cycle when Auto is turned on again', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => void h.session().skybox.watch())
    h.driver.emit({ kind: 'skyTime', state: { hours: 10, locked: false, speed: 12, followsClock: true } })
    act(() => h.session().skybox.setProgressing(false))
    act(() => h.session().skybox.setHours(22))
    await new Promise((r) => setTimeout(r, 350))
    h.driver.emit({ kind: 'skyTime', state: { hours: 22, locked: false, speed: 0, followsClock: true } })
    expect(h.session().skybox.hours).toBe(22)

    act(() => h.session().skybox.setProgressing(true))
    expect(h.session().skybox.progressing).toBe(true)
    expect(h.driver.commands.at(-1)).toBe('/time --day-cycle')
    await new Promise((r) => setTimeout(r, 350))
    // the sky skips from the hour picked to where the cycle is, and the footer follows it
    h.driver.emit({ kind: 'skyTime', state: { hours: 16, locked: false, speed: 12, followsClock: true } })
    expect(h.session().skybox.hours).toBe(16)
    h.driver.emit({ kind: 'skyTime', state: { hours: 10.5, locked: false, speed: 12, followsClock: true } })
    expect(h.session().skybox.hours).toBe(10.5)
    expect(h.session().skybox.progressing).toBe(true)
  })

  it("shows a scene's hour over a stopped clock where overriding is allowed", async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => void h.session().skybox.watch())
    h.driver.emit({ kind: 'skyTime', state: { hours: 10, locked: false, speed: 0, followsClock: true } })
    // the player walks into a scene at 22:00: its time takes the sky and the menu stays usable
    h.driver.emit({ kind: 'skyTime', state: { hours: 22, locked: false, speed: 0, followsClock: false } })
    expect(h.session().skybox.hours).toBe(22)
    expect(h.session().skybox.sceneLocked).toBe(false)
  })

  it('drops a report read before the engine applied what the menu just sent', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => void h.session().skybox.watch())
    h.driver.emit({ kind: 'skyTime', state: { hours: 10, locked: false, speed: 12, followsClock: true } })
    act(() => h.session().skybox.setProgressing(false))
    // the clock as it was a moment before
    h.driver.emit({ kind: 'skyTime', state: { hours: 10, locked: false, speed: 12, followsClock: true } })
    expect(h.session().skybox.progressing).toBe(false)
    await new Promise((r) => setTimeout(r, 350))
    h.driver.emit({ kind: 'skyTime', state: { hours: 10, locked: false, speed: 0, followsClock: true } })
    expect(h.session().skybox.progressing).toBe(false)
  })

  it('formats hours as HH:MM', () => {
    expect(formatHours(0)).toBe('00:00')
    expect(formatHours(9.75)).toBe('09:45')
    expect(formatHours(24)).toBe('00:00')
  })
})
