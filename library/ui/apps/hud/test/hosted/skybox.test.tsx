import { describe, it, expect, vi } from 'vitest'
import { act, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { Sidebar } from '../../features/sidebar/Sidebar'
import { SkyboxMenu, formatHours } from '../../features/skybox/SkyboxMenu'
import { useEngineSession, type EngineSession } from '../../features/session/useEngineSession'
import { enterAsGuest, FakeDriver, fakeSession, renderSession, renderSettled, type Harness } from '../harness'

// the bar draws the Shop panel where the host runs the in-world Shop
vi.mock('@hud-host', async (original) => ({ ...(await original<object>()), IN_WORLD_SHOP: true }))
// the Map button shows the minimap, which reads the map's layers and the place under the player
vi.mock('@explorer-core/features/map/mapApi', async (original) => ({
  ...await original<typeof import('@explorer-core/features/map/mapApi')>(),
  fetchLiveEvents: vi.fn(async () => []),
  fetchPoiParcels: vi.fn(async () => []),
  fetchPeers: vi.fn(async () => []),
  fetchPlaceAt: vi.fn(async () => null)
}))

/** The bar and the Skybox menu on the real session, in the world, as App draws them beside each other. */
async function barWithSkybox(): Promise<Harness> {
  const driver = new FakeDriver()
  let current: EngineSession | undefined
  function Hud(): React.JSX.Element {
    current = useEngineSession(() => driver)
    return (
      <>
        <Sidebar session={current} />
        <SkyboxMenu skybox={current.skybox} />
        <div data-testid="world" />
      </>
    )
  }
  const { unmount } = await renderSettled(<Hud />)
  const h = { driver, session: () => current!, unmount } as Harness
  await enterAsGuest(h)
  return h
}

const barButton = (name: string): HTMLElement => within(screen.getByRole('navigation', { name: 'Main navigation' })).getByRole('button', { name })
const press = (name: string): Promise<void> => userEvent.click(barButton(name))
const dialog = (name: string): HTMLElement | null => screen.queryByRole('dialog', { name })

/** The panels the bar opens beside itself, by button, with the name of the dialog each opens. */
const RAIL_PANELS: [string, string][] = [
  ['Me', 'Me'],
  ['Discover', 'Discover'],
  ['Shop', 'Shop'],
  ['System', 'System'],
  ['Volume', 'Volume'],
  ['Camera', 'Camera'],
  ['Scene permissions', 'Scene permissions'],
  ['Nearby Voice', 'Nearby voice'],
  ['Sidebar settings', 'Sidebar settings']
]

describe('skybox', () => {
  it('sidebar has Skybox after Scene permissions, before Volume, and it toggles the menu', async () => {
    const s = fakeSession()
    render(<Sidebar session={s} />)
    const labels = screen.getAllByRole('button').map((b) => b.getAttribute('aria-label'))
    expect(labels.slice(labels.indexOf('Scene permissions'), labels.indexOf('Volume') + 1)).toEqual(['Scene permissions', 'Skybox', 'Volume'])
    await userEvent.click(screen.getByRole('button', { name: 'Skybox' }))
    expect(vi.mocked(s.skybox.toggle)).toHaveBeenCalledTimes(1)
  })

  it('locks the slider while time progression is on', async () => {
    const skybox = { ...fakeSession().skybox, open: true, hours: 18.5 }
    render(<SkyboxMenu skybox={skybox} />)
    expect(screen.getByText('18:30')).toBeInTheDocument()
    expect(screen.getByRole('slider')).toBeDisabled()
    await userEvent.click(screen.getByRole('switch'))
    expect(skybox.setProgressing).toHaveBeenCalledWith(false)
  })

  it('watches the time of day while open, freezes the clock at the hour shown, and drives /time off the chat path', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    expect(h.driver.sentOf('watchSkyTime')).toHaveLength(0)
    act(() => h.session().skybox.toggle())
    expect(h.driver.sentOf('watchSkyTime')).toEqual([{ kind: 'watchSkyTime', on: true }])
    h.driver.emit({ kind: 'skyTime', state: { hours: 18.5, locked: false, speed: 12, followsClock: true } })
    expect(h.session().skybox.hours).toBe(18.5)
    expect(h.session().skybox.progressing).toBe(true)

    // the clock ran on since the menu opened
    h.driver.emit({ kind: 'skyTime', state: { hours: 19, locked: false, speed: 12, followsClock: true } })
    act(() => h.session().skybox.setProgressing(false))
    expect(h.session().skybox.hours).toBe(19)
    act(() => h.session().skybox.setHours(20))
    act(() => h.session().skybox.setProgressing(true))
    expect(h.driver.commands.filter(command => command.startsWith('/time'))).toEqual(['/time 19.00 0', '/time 20.00 0', '/time 20.00 12'])
    expect(h.driver.sentOf('consoleCommand')).toHaveLength(0)

    act(() => h.session().skybox.toggle())
    expect(h.driver.sentOf('watchSkyTime')).toEqual([{ kind: 'watchSkyTime', on: true }, { kind: 'watchSkyTime', on: false }])
  })

  it.each(RAIL_PANELS)('opening %s from the bar closes the Skybox menu', async (button, name) => {
    await barWithSkybox()
    await press('Skybox')
    expect(dialog('Skybox')).not.toBeNull()
    await press(button)
    expect(dialog(name)).not.toBeNull()
    expect(dialog('Skybox')).toBeNull()
    expect(barButton('Skybox')).toHaveAttribute('aria-pressed', 'false')
  })

  it.each(RAIL_PANELS)('opening the Skybox menu closes %s', async (button, name) => {
    await barWithSkybox()
    await press(button)
    expect(dialog(name)).not.toBeNull()
    await press('Skybox')
    expect(dialog(name)).toBeNull()
    expect(dialog('Skybox')).not.toBeNull()
    expect(screen.getAllByRole('dialog')).toHaveLength(1)
  })

  it('Map, pressed with the Skybox menu open, closes it and shows the minimap', async () => {
    await barWithSkybox()
    await press('Skybox')
    await press('Map')
    expect(dialog('Skybox')).toBeNull()
    expect(barButton('Map')).toHaveAttribute('aria-pressed', 'true')
  })

  it.each([
    ['Notifications', 'notifications'],
    ['Emotes', 'emotes'],
    ['Friends', 'friends'],
    ['Chat', 'chat']
  ] as const)('%s, pressed with the Skybox menu open, closes it and opens its own panel', async (button, slice) => {
    const h = await barWithSkybox()
    await press('Skybox')
    await press(button)
    expect(dialog('Skybox')).toBeNull()
    expect(h.session().skybox.open).toBe(false)
    expect(h.session()[slice].open).toBe(true)
  })

  it('Chat, pressed while Enter left the chat open beside the Skybox menu, closes both', async () => {
    const h = await barWithSkybox()
    await press('Skybox')
    h.driver.emit({ kind: 'focusChat' })
    expect(h.session().chat.open).toBe(true)
    expect(h.session().skybox.open).toBe(true)
    await press('Chat')
    expect(h.session().chat.open).toBe(false)
    expect(h.session().skybox.open).toBe(false)
  })

  it('a press outside the Skybox menu closes only the menu', async () => {
    const h = await barWithSkybox()
    await press('Skybox')
    h.driver.emit({ kind: 'focusChat' })
    await userEvent.click(screen.getByTestId('world'))
    expect(h.session().skybox.open).toBe(false)
    expect(h.session().chat.open).toBe(true)
  })

  it('the Skybox button opens the menu and a second press closes it, once each', async () => {
    await barWithSkybox()
    await press('Skybox')
    expect(dialog('Skybox')).not.toBeNull()
    expect(barButton('Skybox')).toHaveAttribute('aria-pressed', 'true')
    await press('Skybox')
    expect(dialog('Skybox')).toBeNull()
    expect(barButton('Skybox')).toHaveAttribute('aria-pressed', 'false')
    await press('Skybox')
    expect(dialog('Skybox')).not.toBeNull()
  })

  it('stays open on a press on its own controls; a press on the world closes it', async () => {
    await barWithSkybox()
    await press('Skybox')
    await userEvent.click(within(dialog('Skybox')!).getByRole('switch'))
    expect(dialog('Skybox')).not.toBeNull()
    await userEvent.click(screen.getByTestId('world'))
    expect(dialog('Skybox')).toBeNull()
  })

  it("the Cancel action closes the open Skybox menu", async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().skybox.toggle())
    expect(h.session().skybox.open).toBe(true)
    h.driver.emit({ kind: 'systemAction', action: 'Cancel', pressed: true })
    expect(h.session().skybox.open).toBe(false)
  })

  it('is off, with the reason, where the scene holds the time of day', () => {
    const skybox = { ...fakeSession().skybox, open: true, progressing: false, sceneLocked: true }
    render(<SkyboxMenu skybox={skybox} />)
    expect(screen.getByRole('switch')).toBeDisabled()
    expect(screen.getByRole('slider')).toBeDisabled()
    const note = screen.getByRole('note')
    expect(note).toHaveTextContent('Allow overriding scene controls')
    expect(screen.getByRole('switch')).toHaveAttribute('aria-describedby', note.id)
    expect(screen.getByRole('slider')).toHaveAttribute('aria-describedby', note.id)
  })

  it('says nothing about scenes where the player holds the time of day', () => {
    render(<SkyboxMenu skybox={{ ...fakeSession().skybox, open: true }} />)
    expect(screen.queryByRole('note')).toBeNull()
  })

  it('takes the lock, the hour and the clock from the engine as they change, without reading /time', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().skybox.toggle())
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
    act(() => h.session().skybox.toggle())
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

    // reopened after another drag, it shows where the sky is
    act(() => h.session().skybox.setHours(12))
    await new Promise((r) => setTimeout(r, 350))
    act(() => h.session().skybox.toggle())
    act(() => h.session().skybox.toggle())
    h.driver.emit({ kind: 'skyTime', state: { hours: 11, locked: false, speed: 0, followsClock: true } })
    expect(h.session().skybox.hours).toBe(11)
  })

  it("shows a scene's hour over a stopped clock where overriding is allowed", async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().skybox.toggle())
    h.driver.emit({ kind: 'skyTime', state: { hours: 10, locked: false, speed: 0, followsClock: true } })
    // the player walks into a scene at 22:00: its time takes the sky and the menu stays usable
    h.driver.emit({ kind: 'skyTime', state: { hours: 22, locked: false, speed: 0, followsClock: false } })
    expect(h.session().skybox.hours).toBe(22)
    expect(h.session().skybox.sceneLocked).toBe(false)
  })

  it('drops a report read before the engine applied what the menu just sent', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().skybox.toggle())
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
