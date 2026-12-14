import { afterEach, describe, expect, it, vi } from 'vitest'
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { UiSoundRoot } from '../../features/sound/UiSoundRoot'
import { SearchField, WearableCard } from '../../design'
import { PopupHost, resetPopups, showConfirm } from '../../design/popups'
import { FakeDriver, renderSession, type Harness } from '../harness'

// DOMAIN: the HUD's control sounds, from the controls under the HUD's root to the engine.
describe('HUD sound root', () => {
  afterEach(() => act(() => resetPopups()))

  const sounding = (ui: React.ReactNode): (() => string[]) => {
    const play = vi.fn()
    render(<UiSoundRoot play={play}>{ui}</UiSoundRoot>)
    return () => {
      const sounds = play.mock.calls.map((c) => c[0] as string)
      play.mockClear()
      return sounds
    }
  }

  it('a button under it highlights and presses, and one that closes presses softer', async () => {
    const played = sounding(
      <>
        <button type="button">Jump in</button>
        <button type="button" aria-label="Close">
          x
        </button>
      </>
    )
    await userEvent.click(screen.getByRole('button', { name: 'Jump in' }))
    expect(played()).toEqual(['buttonHover', 'buttonPress'])
    await userEvent.click(screen.getByRole('button', { name: 'Close' }))
    expect(played()).toEqual(['buttonHover', 'buttonClose'])
  })

  it('a surface that keeps its clicks to itself still sounds', async () => {
    const played = sounding(
      <div onClick={(e) => e.stopPropagation()} onPointerOver={(e) => e.stopPropagation()}>
        <button type="button">Accept</button>
      </div>
    )
    await userEvent.click(screen.getByRole('button', { name: 'Accept' }))
    expect(played()).toEqual(['buttonHover', 'buttonPress'])
  })

  it("a popup's buttons sound", async () => {
    const played = sounding(<PopupHost />)
    let answer: Promise<boolean> | undefined
    act(() => {
      answer = showConfirm({ title: 'Leave the community?', confirmLabel: 'Leave' })
    })
    await userEvent.click(await screen.findByRole('button', { name: 'Leave' }))
    expect(played()).toEqual(['buttonHover', 'buttonPress'])
    await expect(answer).resolves.toBe(true)
  })

  it('a switch sounds once, on or off, from its label as from itself', async () => {
    const played = sounding(
      <label>
        <span>Show names</span>
        <input type="checkbox" role="switch" />
      </label>
    )
    await userEvent.click(screen.getByText('Show names'))
    expect(played()).toEqual(['toggleOn'])
    await userEvent.click(screen.getByRole('switch'))
    expect(played()).toEqual(['toggleOff'])
  })

  it('a slider sounds as it moves', () => {
    const played = sounding(<input type="range" aria-label="Master volume" min={0} max={100} defaultValue={50} />)
    fireEvent.change(screen.getByRole('slider'), { target: { value: '60' } })
    expect(played()).toEqual(['sliderStep'])
  })

  it('a search field sounds as its text changes, and its clear button presses', async () => {
    const played = sounding(<SearchField placeholder="Search item" clearable />)
    await userEvent.type(screen.getByRole('textbox', { name: 'Search item' }), 'hat')
    expect(played()).toEqual(['searchInput', 'searchInput', 'searchInput'])
    await userEvent.click(screen.getByRole('button', { name: 'Clear search' }))
    expect(played()).toEqual(['buttonHover', 'buttonPress'])
  })

  it("an item card presses, and its EQUIP and UNEQUIP sound the item going on and coming off", async () => {
    const card = (equipped: boolean): React.JSX.Element => <WearableCard name="Cool Hat" rarity="rare" equipped={equipped} onEquip={() => undefined} />
    const played = sounding(card(false))
    fireEvent.click(screen.getByRole('button', { name: 'Cool Hat' }))
    expect(played()).toEqual(['buttonPress'])
    fireEvent.click(screen.getByRole('button', { name: 'EQUIP' }))
    expect(played()).toEqual(['backpackEquip'])
    cleanup()
    const playedOn = sounding(card(true))
    fireEvent.click(screen.getByRole('button', { name: 'UNEQUIP' }))
    expect(playedOn()).toEqual(['backpackUnequip'])
  })

  it('an item named after an action still presses as a card', () => {
    const played = sounding(<WearableCard name="Unequip Hat" rarity="rare" pick />)
    fireEvent.click(screen.getByRole('button', { name: 'Unequip Hat' }))
    expect(played()).toEqual(['buttonPress'])
  })

  it('a touch presses without a highlight', () => {
    const played = sounding(<button type="button">Jump in</button>)
    const button = screen.getByRole('button')
    fireEvent.pointerOver(button, { pointerType: 'touch' })
    fireEvent.click(button)
    expect(played()).toEqual(['buttonPress'])
  })

  it('what a control shows changing under a still pointer is not coming onto it again', () => {
    const played = sounding(
      <>
        <button type="button" aria-label="Map">
          <span data-testid="icon" />
        </button>
        <p>World</p>
      </>
    )
    const button = screen.getByRole('button')
    fireEvent.pointerOver(screen.getByTestId('icon'))
    expect(played()).toEqual(['buttonHover'])
    // the browser reports the pointer over the content that replaced the icon, coming from nowhere
    fireEvent.pointerOver(button, { relatedTarget: null })
    expect(played()).toEqual([])
    // off the button and back is coming onto it
    fireEvent.pointerOver(screen.getByText('World'))
    fireEvent.pointerOver(button)
    expect(played()).toEqual(['buttonHover'])
    // and so is out of the page and back
    fireEvent.pointerOut(button, { relatedTarget: null })
    fireEvent.pointerOver(button)
    expect(played()).toEqual(['buttonHover'])
  })

  it('a silenced subtree stays silent', async () => {
    const played = sounding(
      <div data-ui-sound="off">
        <button type="button">Step</button>
      </div>
    )
    await userEvent.click(screen.getByRole('button', { name: 'Step' }))
    expect(played()).toEqual([])
  })
})

describe('HUD sounds reaching the engine', () => {
  afterEach(() => vi.restoreAllMocks())

  const sounds = (driver: FakeDriver): string[] => driver.sent.filter((m) => m.kind === 'playUiSound').map((m) => m.sound)

  // The session reads the stored sign-in as it mounts.
  async function mountSession(driver?: FakeDriver): Promise<Harness> {
    let h!: Harness
    await act(async () => {
      h = renderSession(undefined, driver)
    })
    return h
  }

  it('a sound from before the bridge scene answers is dropped, not held to play late', async () => {
    const driver = new FakeDriver()
    let ready = false
    driver.bridgeReady = () => ready
    const h = await mountSession(driver)
    act(() => h.session().playSound('buttonHover'))
    act(() => h.session().playSound('buttonPress'))
    expect(sounds(driver)).toEqual([])
    ready = true
    act(() => h.session().playSound('buttonPress'))
    expect(sounds(driver)).toEqual(['buttonPress'])
  })

  it('a friend coming online sounds with their toast, once for several arriving together', async () => {
    let now = 1_000
    vi.spyOn(Date, 'now').mockImplementation(() => now)
    const h = await mountSession()
    act(() => h.driver.emit({ kind: 'friendOnline', address: '0x' + '1'.repeat(40) }))
    act(() => h.driver.emit({ kind: 'friendOnline', address: '0x' + '2'.repeat(40) }))
    expect(sounds(h.driver)).toEqual(['toastFriendOnline'])
    now += 100
    act(() => h.driver.emit({ kind: 'friendOnline', address: '0x' + '3'.repeat(40) }))
    expect(sounds(h.driver)).toEqual(['toastFriendOnline', 'toastFriendOnline'])
  })

  it('typing in a search field repeats no faster than it can be heard', async () => {
    let now = 1_000
    vi.spyOn(Date, 'now').mockImplementation(() => now)
    const h = await mountSession()
    for (let i = 0; i < 3; i++) {
      now += 10
      act(() => h.session().playSound('searchInput'))
    }
    expect(sounds(h.driver)).toEqual(['searchInput'])
    now += 100
    act(() => h.session().playSound('searchInput'))
    expect(sounds(h.driver)).toEqual(['searchInput', 'searchInput'])
  })

  it('a slider step repeats no faster than it can be heard; a highlight and a press always sound', async () => {
    let now = 1_000
    vi.spyOn(Date, 'now').mockImplementation(() => now)
    const h = await mountSession()
    // a drag's steps, and the pointer crossing a row of buttons, 10 ms apart
    for (let i = 0; i < 3; i++) {
      now += 10
      act(() => h.session().playSound('sliderStep'))
      act(() => h.session().playSound('buttonHover'))
      act(() => h.session().playSound('buttonPress'))
    }
    expect(sounds(h.driver)).toEqual(['sliderStep', 'buttonHover', 'buttonPress', 'buttonHover', 'buttonPress', 'buttonHover', 'buttonPress'])
    now += 100
    act(() => h.session().playSound('sliderStep'))
    expect(sounds(h.driver).filter((s) => s === 'sliderStep')).toHaveLength(2)
  })
})
