import { describe, it, expect, vi, afterEach, beforeEach } from 'vitest'
import { render, screen, act } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { PopupHost, ToastHost, closeTopPopup, resetPopups } from '../../design'
import { confirmChangeRealm, confirmOpenLink, confirmTeleport, destinationHostFor, resetTrustedLinks } from '../../features/chat/chatLinkPrompts'
import { fetchPlaceAt } from '@explorer-core/features/map/mapApi'

const host = vi.hoisted(() => ({ native: false }))
vi.mock('@hud-host', async (importOriginal) => ({
  ...(await importOriginal<object>()),
  DEFAULT_REALM: 'https://realm.example/main',
  isNativeHud: () => host.native
}))
vi.mock('@explorer-core/features/map/mapApi', () => ({
  fetchPlaceAt: vi.fn(async () => ({ id: 'p1', title: 'Genesis Plaza', contact_name: 'Decentraland Foundation', image: '' })),
  isEmptyPlace: (place: { id: string }) => place.id === 'fake_id'
}))

beforeEach(() => {
  host.native = false
  render(
    <>
      <PopupHost />
      <ToastHost />
    </>
  )
})
afterEach(() => {
  resetPopups()
  resetTrustedLinks()
  vi.restoreAllMocks()
  vi.mocked(fetchPlaceAt).mockClear()
})

function start<T>(run: () => Promise<T>): Promise<T> {
  let done!: Promise<T>
  act(() => {
    done = run()
  })
  return done
}

describe('teleport confirmation', () => {
  it('loads the place first, Jump in disabled meanwhile, then teleports only after Jump in', async () => {
    const teleport = vi.fn()
    const done = start(() => confirmTeleport(52, 2, 'https://realm.example/main', teleport))
    const dialog = screen.getByRole('dialog', { name: 'Jump to this location?' })
    expect(dialog.querySelector('[aria-busy="true"]')).not.toBeNull()
    expect((screen.getByRole('button', { name: 'Jump in' }) as HTMLButtonElement).disabled).toBe(true)
    expect(screen.getByRole('button', { name: 'Cancel' })).toBeTruthy()
    expect(await screen.findByText('Genesis Plaza')).toBeTruthy()
    expect(dialog.querySelector('[aria-busy="true"]')).toBeNull()
    expect((screen.getByRole('button', { name: 'Jump in' }) as HTMLButtonElement).disabled).toBe(false)
    expect(screen.getByText('Decentraland Foundation')).toBeTruthy()
    expect(screen.getByText(/created by/)).toBeTruthy()
    expect(fetchPlaceAt).toHaveBeenCalledWith({ x: 52, y: 2 }, undefined)
    expect(teleport).not.toHaveBeenCalled()
    await userEvent.click(screen.getByRole('button', { name: 'Jump in' }))
    await done
    expect(teleport).toHaveBeenCalledWith(52, 2)
  })

  it('in a World, shows that World’s place', async () => {
    const done = start(() => confirmTeleport(1, 1, 'boedo.dcl.eth', vi.fn()))
    await screen.findByText('Genesis Plaza')
    expect(fetchPlaceAt).toHaveBeenCalledWith({ x: 1, y: 1 }, 'boedo.dcl.eth')
    act(() => closeTopPopup())
    await done
  })

  it('a parcel no place covers is an empty parcel by an unknown creator', async () => {
    vi.mocked(fetchPlaceAt).mockResolvedValueOnce({ id: 'fake_id', title: 'Empty place' } as never)
    const done = start(() => confirmTeleport(1, 1, 'https://realm.example/main', vi.fn()))
    expect(await screen.findByText('Empty parcel')).toBeTruthy()
    expect(screen.getByText('Unknown')).toBeTruthy()
    act(() => closeTopPopup())
    await done
  })

  it('a lookup that answers with no place there is an empty parcel too', async () => {
    vi.mocked(fetchPlaceAt).mockResolvedValueOnce(null)
    const done = start(() => confirmTeleport(1, 1, 'https://realm.example/main', vi.fn()))
    expect(await screen.findByText('Empty parcel')).toBeTruthy()
    act(() => closeTopPopup())
    await done
  })

  it('without a named realm, names the parcel by its coordinates without asking the places API', async () => {
    const done = start(() => confirmTeleport(-9, 7, null, vi.fn()))
    expect(await screen.findByRole('heading', { name: '-9,7' })).toBeTruthy()
    expect(screen.getByText('Unknown')).toBeTruthy()
    expect(screen.queryByText('Empty parcel')).toBeNull()
    expect(fetchPlaceAt).not.toHaveBeenCalled()
    act(() => closeTopPopup())
    await done
  })

  it('a lookup that fails or times out names the parcel by its coordinates, not as empty', async () => {
    vi.mocked(fetchPlaceAt).mockRejectedValueOnce(new Error('The bridge did not answer'))
    const done = start(() => confirmTeleport(52, 2, 'https://realm.example/main', vi.fn()))
    expect(await screen.findByRole('heading', { name: '52,2' })).toBeTruthy()
    expect(screen.getByText('Unknown')).toBeTruthy()
    expect(screen.queryByText('Empty parcel')).toBeNull()
    expect(screen.getByRole('button', { name: 'Jump in' })).toBeTruthy()
    act(() => closeTopPopup())
    await done
  })

  it('a place without a title or creator shows the coordinates and an unknown creator, never an empty heading', async () => {
    vi.mocked(fetchPlaceAt).mockResolvedValueOnce({ id: 'p2', title: '', contact_name: '', image: '' } as never)
    const done = start(() => confirmTeleport(3, -4, 'https://realm.example/main', vi.fn()))
    const heading = await screen.findByRole('heading', { name: '3,-4' })
    expect(heading.textContent).toBe('3,-4')
    expect(screen.getByText('Unknown')).toBeTruthy()
    act(() => closeTopPopup())
    await done
  })

  it('Cancel answers while the place still loads', async () => {
    vi.mocked(fetchPlaceAt).mockReturnValueOnce(new Promise(() => {}))
    const teleport = vi.fn()
    const done = start(() => confirmTeleport(52, 2, 'https://realm.example/main', teleport))
    expect((screen.getByRole('button', { name: 'Jump in' }) as HTMLButtonElement).disabled).toBe(true)
    await userEvent.click(screen.getByRole('button', { name: 'Cancel' }))
    await done
    expect(screen.queryByRole('dialog')).toBeNull()
    expect(teleport).not.toHaveBeenCalled()
  })

  it('Cancel and dismissal leave the player in place', async () => {
    const teleport = vi.fn()
    let done = start(() => confirmTeleport(52, 2, null, teleport))
    await userEvent.click(await screen.findByRole('button', { name: 'Cancel' }))
    await done
    done = start(() => confirmTeleport(52, 2, null, teleport))
    act(() => closeTopPopup()) // Escape closes the top popup, also while the place loads
    await done
    expect(teleport).not.toHaveBeenCalled()
  })
})

describe('realm change confirmation', () => {
  it('asks to enter the World, naming it, and changes realm only after Continue', async () => {
    const onConfirm = vi.fn()
    const done = start(() => confirmChangeRealm('boedo.dcl.eth', onConfirm))
    expect(screen.getByRole('dialog', { name: 'Are you sure you want to enter this World?' })).toBeTruthy()
    expect(screen.getByText('boedo.dcl.eth')).toBeTruthy()
    expect(screen.queryByRole('button', { name: 'Close' })).toBeNull()
    expect(onConfirm).not.toHaveBeenCalled()
    await userEvent.click(screen.getByRole('button', { name: 'Continue' }))
    await done
    expect(onConfirm).toHaveBeenCalledTimes(1)
  })

  it('Cancel and dismissal stay in the realm', async () => {
    const onConfirm = vi.fn()
    let done = start(() => confirmChangeRealm('boedo.dcl.eth', onConfirm))
    await userEvent.click(screen.getByRole('button', { name: 'Cancel' }))
    await done
    done = start(() => confirmChangeRealm('boedo.dcl.eth', onConfirm))
    act(() => closeTopPopup())
    await done
    expect(onConfirm).not.toHaveBeenCalled()
  })

  it.each([
    ['a world name unchanged', 'boedo.dcl.eth', 'boedo.dcl.eth'],
    ['a realm URL as its host and port', 'https://realm.example:8443/main?x=1', 'realm.example:8443'],
    ['the real host of a user@host URL', 'https://decentraland.org@evil.example/main', 'evil.example']
  ])('names %s', (_, realm, shown) => {
    expect(destinationHostFor(realm)).toBe(shown)
  })
})

describe('link confirmation', () => {
  it('shows the full link under the title and opens a new tab only after Continue', async () => {
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    const openExternal = vi.fn(async () => true)
    const done = start(() => confirmOpenLink('https://decentraland.org/play', openExternal))
    expect(await screen.findByRole('dialog', { name: 'Are you sure you want to follow this link?' })).toBeTruthy()
    const title = screen.getByRole('heading', { name: 'Are you sure you want to follow this link?' })
    expect(title.nextElementSibling?.textContent).toBe('https://decentraland.org/play')
    expect(screen.queryByText('decentraland.org')).toBeNull()
    expect(open).not.toHaveBeenCalled()
    await userEvent.click(screen.getByRole('button', { name: 'Continue' }))
    await done
    expect(open).toHaveBeenCalledWith('https://decentraland.org/play', '_blank', 'noopener,noreferrer')
    expect(openExternal).not.toHaveBeenCalled()
  })

  it.each([
    ['the real host of a user@host URL, without the userinfo', 'https://decentraland.org@evil.example/', 'https://evil.example'],
    ['the port', 'https://decentraland.org:8443/', 'https://decentraland.org:8443'],
    ['a non-Latin host as punycode', 'https://d\u0435centraland.org/', 'https://xn--dcentraland-okj.org'] // Cyrillic е
  ])('the link starts with %s', async (_, url, origin) => {
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    const done = start(() => confirmOpenLink(url, vi.fn(async () => true)))
    expect(await screen.findByText(origin)).toBeTruthy()
    await userEvent.click(screen.getByRole('button', { name: 'Continue' }))
    await done
    expect(open).toHaveBeenCalledWith(`${origin}/`, '_blank', 'noopener,noreferrer')
  })

  it('shows a long lookalike host whole, with the domain it really belongs to, and cuts only the end of a long link', async () => {
    const host = `decentraland.org.account-verify-session-${'x'.repeat(160)}.evil.example`
    const path = `/login?next=${'y'.repeat(400)}`
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    const done = start(() => confirmOpenLink(`https://${host}${path}`, vi.fn(async () => true)))
    // The scheme and host sit whole in an element of their own, and the line that holds them is never clamped.
    const origin = await screen.findByText(`https://${host}`)
    expect(origin.textContent?.endsWith('.evil.example')).toBe(true)
    const line = origin.parentElement as HTMLElement
    expect(line.textContent?.startsWith(`https://${host}/login?next=`)).toBe(true)
    expect(line.textContent?.endsWith('…')).toBe(true)
    expect(line.textContent?.length).toBeLessThan(`https://${host}${path}`.length)
    // What opens is the whole link, not the shortened text.
    await userEvent.click(screen.getByRole('button', { name: 'Continue' }))
    await done
    expect(open).toHaveBeenCalledWith(`https://${host}${path}`, '_blank', 'noopener,noreferrer')
  })

  it('dismissal opens nothing', async () => {
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    const done = start(() => confirmOpenLink('https://decentraland.org', vi.fn(async () => true)))
    await screen.findByRole('button', { name: 'Continue' })
    act(() => closeTopPopup())
    await done
    expect(open).not.toHaveBeenCalled()
  })

  it('shows and opens the parsed URL, so bidi controls in the path are percent-encoded', async () => {
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    const done = start(() => confirmOpenLink('https://evil.example/\u202Egro.dnalartnecd', vi.fn(async () => true)))
    const origin = await screen.findByText('https://evil.example')
    expect(origin.parentElement?.textContent).toBe('https://evil.example/%E2%80%AEgro.dnalartnecd')
    await userEvent.click(screen.getByRole('button', { name: 'Continue' }))
    await done
    expect(open).toHaveBeenCalledWith('https://evil.example/%E2%80%AEgro.dnalartnecd', '_blank', 'noopener,noreferrer')
  })

  it('marks a link that is not https on web', async () => {
    const done = start(() => confirmOpenLink('http://example.com', vi.fn(async () => true)))
    expect(await screen.findByText('Not a secure (https) link')).toBeTruthy()
    act(() => closeTopPopup())
    await done
  })

  it('on the native HUD the engine opens it, and a refusal is shown', async () => {
    host.native = true
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    const openExternal = vi.fn(async () => false)
    const done = start(() => confirmOpenLink('https://example.com/', openExternal))
    await userEvent.click(await screen.findByRole('button', { name: 'Continue' }))
    await done
    expect(openExternal).toHaveBeenCalledWith('https://example.com/')
    expect(open).not.toHaveBeenCalled()
    expect(await screen.findByText("Couldn't open this link")).toBeTruthy()
  })

  it('on the native HUD an http link is refused without a prompt', async () => {
    host.native = true
    const openExternal = vi.fn(async () => true)
    await start(() => confirmOpenLink('http://example.com', openExternal))
    expect(await screen.findByText('Only https links can be opened')).toBeTruthy()
    expect(screen.queryByRole('button', { name: 'Continue' })).toBeNull()
    expect(openExternal).not.toHaveBeenCalled()
  })

  it.each([
    ['an unparsable URL', 'https://exa\u202Emple.com', "This link can't be opened"],
    ['a scheme other than http and https', 'javascript:alert(1)//https://x', 'Only http and https links can be opened']
  ])('refuses %s without a prompt', async (_, url, toast) => {
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    const openExternal = vi.fn(async () => true)
    await start(() => confirmOpenLink(url, openExternal))
    expect(await screen.findByText(toast)).toBeTruthy()
    expect(screen.queryByRole('button', { name: 'Continue' })).toBeNull()
    expect(open).not.toHaveBeenCalled()
    expect(openExternal).not.toHaveBeenCalled()
  })

  it('a host the player always allows opens without asking again, by scheme and host', async () => {
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    let done = start(() => confirmOpenLink('https://decentraland.org/play', vi.fn(async () => true)))
    const trust = await screen.findByRole('checkbox', { name: 'Always allow links from this domain' })
    expect((trust as HTMLInputElement).checked).toBe(false)
    await userEvent.click(trust)
    await userEvent.click(screen.getByRole('button', { name: 'Continue' }))
    await done
    await start(() => confirmOpenLink('https://decentraland.org/blog', vi.fn(async () => true)))
    expect(open).toHaveBeenLastCalledWith('https://decentraland.org/blog', '_blank', 'noopener,noreferrer')
    expect(screen.queryByRole('dialog')).toBeNull()
    done = start(() => confirmOpenLink('http://decentraland.org/blog', vi.fn(async () => true)))
    expect(await screen.findByRole('dialog', { name: 'Are you sure you want to follow this link?' })).toBeTruthy()
    act(() => closeTopPopup())
    await done
    expect(open).toHaveBeenCalledTimes(2)
  })

  it('a host is trusted only when the box was ticked and the link followed', async () => {
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    let done = start(() => confirmOpenLink('https://example.com/', vi.fn(async () => true)))
    await userEvent.click(await screen.findByRole('checkbox', { name: 'Always allow links from this domain' }))
    await userEvent.click(screen.getByRole('button', { name: 'Cancel' }))
    await done
    done = start(() => confirmOpenLink('https://example.com/', vi.fn(async () => true)))
    expect(await screen.findByRole('dialog')).toBeTruthy()
    act(() => closeTopPopup())
    await done
    expect(open).not.toHaveBeenCalled()
  })

  it('on the native HUD a trusted host is still refused over http', async () => {
    host.native = true
    const openExternal = vi.fn(async () => true)
    const done = start(() => confirmOpenLink('https://example.com/', openExternal))
    await userEvent.click(await screen.findByRole('checkbox', { name: 'Always allow links from this domain' }))
    await userEvent.click(screen.getByRole('button', { name: 'Continue' }))
    await done
    await start(() => confirmOpenLink('http://example.com/', openExternal))
    expect((await screen.findAllByText('Only https links can be opened')).length).toBeGreaterThan(0)
    expect(screen.queryByRole('dialog')).toBeNull()
    expect(openExternal).toHaveBeenCalledTimes(1)
  })
})
