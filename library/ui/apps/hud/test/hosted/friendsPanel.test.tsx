import { describe, it, expect, vi } from 'vitest'
import { screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { Sidebar } from '../../features/sidebar/Sidebar'
import { FriendsPanel } from '../../features/friends/FriendsPanel'
import { useEngineSession, type EngineSession } from '../../features/session/useEngineSession'
import { enterAsGuest, FakeDriver, renderSettled, type Harness } from '../harness'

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

/** The bar and the Friends panel on the real session, in the world, as App draws them beside each other. */
async function barWithFriends(): Promise<Pick<Harness, 'driver' | 'session'>> {
  const driver = new FakeDriver()
  let current: EngineSession | undefined
  function Hud(): React.JSX.Element {
    current = useEngineSession(() => driver)
    return (
      <>
        <Sidebar session={current} />
        <FriendsPanel friends={current.friends} onMessage={vi.fn()} />
        <div data-testid="world" />
      </>
    )
  }
  await renderSettled(<Hud />)
  const h = { driver, session: () => current! }
  await enterAsGuest(h)
  return h
}

const barButton = (name: string): HTMLElement => within(screen.getByRole('navigation', { name: 'Main navigation' })).getByRole('button', { name })
const press = (name: string): Promise<void> => userEvent.click(barButton(name))
const dialog = (name: string): HTMLElement | null => screen.queryByRole('dialog', { name })
const friendsPanel = (): HTMLElement | null => screen.queryByRole('tablist', { name: 'Friends sections' })

/** The panels the bar opens beside itself, by button, with the name of the dialog each opens. */
const RAIL_PANELS: [string, string][] = [
  ['Me', 'Me'],
  ['Discover', 'Discover'],
  ['System', 'System'],
  ['Volume', 'Volume'],
  ['Camera', 'Camera'],
  ['Scene permissions', 'Scene permissions'],
  ['Nearby Voice', 'Nearby voice'],
  ['Sidebar settings', 'Sidebar settings']
]

describe('friends panel beside the bar', () => {
  it.each(RAIL_PANELS)('opening %s from the bar closes the Friends panel', async (button, name) => {
    const h = await barWithFriends()
    await press('Friends')
    expect(friendsPanel()).not.toBeNull()
    await press(button)
    expect(dialog(name)).not.toBeNull()
    expect(friendsPanel()).toBeNull()
    expect(h.session().friends.open).toBe(false)
    expect(barButton('Friends')).toHaveAttribute('aria-pressed', 'false')
  })

  it.each(RAIL_PANELS)('opening the Friends panel closes %s', async (button, name) => {
    await barWithFriends()
    await press(button)
    expect(dialog(name)).not.toBeNull()
    await press('Friends')
    expect(dialog(name)).toBeNull()
    expect(friendsPanel()).not.toBeNull()
    expect(screen.queryAllByRole('dialog')).toHaveLength(0)
  })

  it('Map, pressed with the Friends panel open, closes it and shows the minimap', async () => {
    const h = await barWithFriends()
    await press('Friends')
    await press('Map')
    expect(friendsPanel()).toBeNull()
    expect(h.session().friends.open).toBe(false)
    expect(barButton('Map')).toHaveAttribute('aria-pressed', 'true')
  })

  it.each([
    ['Notifications', 'notifications'],
    ['Emotes', 'emotes'],
    ['Backpack', 'backpack'],
    ['Chat', 'chat']
  ] as const)('%s, pressed with the Friends panel open, closes it and opens its own panel', async (button, slice) => {
    const h = await barWithFriends()
    await press('Friends')
    await press(button)
    expect(friendsPanel()).toBeNull()
    expect(h.session().friends.open).toBe(false)
    expect(h.session()[slice].open).toBe(true)
  })

  it('Chat, pressed while the scene left the chat open behind the Friends panel, closes both', async () => {
    const h = await barWithFriends()
    await press('Friends')
    h.driver.emit({ kind: 'chatVisibility', open: true })
    expect(h.session().chat.open).toBe(true)
    expect(h.session().friends.open).toBe(true)
    await press('Chat')
    expect(h.session().chat.open).toBe(false)
    expect(h.session().friends.open).toBe(false)
  })

  it('a press outside the Friends panel closes only the panel, leaving the chat open', async () => {
    const h = await barWithFriends()
    await press('Friends')
    h.driver.emit({ kind: 'chatVisibility', open: true })
    expect(h.session().friends.open).toBe(true)
    expect(h.session().chat.open).toBe(true)
    await userEvent.click(screen.getByTestId('world'))
    expect(h.session().friends.open).toBe(false)
    expect(h.session().chat.open).toBe(true)
  })

  it('the Friends button opens the panel and a second press closes it, once each', async () => {
    await barWithFriends()
    await press('Friends')
    expect(friendsPanel()).not.toBeNull()
    expect(barButton('Friends')).toHaveAttribute('aria-pressed', 'true')
    await press('Friends')
    expect(friendsPanel()).toBeNull()
    expect(barButton('Friends')).toHaveAttribute('aria-pressed', 'false')
    await press('Friends')
    expect(friendsPanel()).not.toBeNull()
  })

  it('stays open on a press inside it; a press on the world closes it', async () => {
    await barWithFriends()
    await press('Friends')
    await userEvent.click(screen.getByRole('tab', { name: /Requests/ }))
    expect(friendsPanel()).not.toBeNull()
    await userEvent.click(screen.getByTestId('world'))
    expect(friendsPanel()).toBeNull()
  })

  it('the Cancel action (Escape) closes it', async () => {
    const h = await barWithFriends()
    await press('Friends')
    h.driver.emit({ kind: 'systemAction', action: 'Cancel', pressed: true })
    expect(h.session().friends.open).toBe(false)
    expect(friendsPanel()).toBeNull()
  })

  it('its close button closes it', async () => {
    const h = await barWithFriends()
    await press('Friends')
    await userEvent.click(screen.getByRole('button', { name: 'Close friends' }))
    expect(h.session().friends.open).toBe(false)
  })
})
