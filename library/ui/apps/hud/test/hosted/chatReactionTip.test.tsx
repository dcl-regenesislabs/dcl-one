import { describe, it, expect, afterEach } from 'vitest'
import { act, fireEvent, render, screen } from '@testing-library/react'
import { Chat } from '../../features/chat/Chat'
import type { ChatLine, ChatState } from '../../features/session/useEngineSession'
import { fakeSession } from '../harness'

// DOMAIN: a reaction pill's tooltip says who reacted with it. It opens after a short hover, over the page rather
// than inside the scrolling list, and leaves when the pointer does or when it is dismissed.
const FIRE = String.fromCodePoint(0x1f525)
const ANA = '0x5854cce95d5e25817b41f4c41f06b695a83bc495'
const me = { address: '0xme', name: 'me' }

const line: ChatLine = {
  sender: ANA,
  message: 'hello',
  channel: 'Nearby',
  messageId: `${ANA}:45000.5`,
  id: 1,
  ts: 1_700_000_000_000,
  reactions: [{ emoji: FIRE, from: [ANA, me.address] }]
}

function renderChat() {
  const chat: ChatState = { ...fakeSession().chat, open: true, channel: 'Nearby', messages: [line], nearby: [line], conversations: [] }
  return render(<Chat chat={chat} me={me} />)
}

const pill = () => screen.getByRole('button', { name: /and you reacted with :fire:$/ })
// The chat draws other tooltips too (its conversation rail's), so the pill's is found by what it says.
const TIP = { selector: '[role=tooltip]' }
const pillTip = () => screen.queryByText(/and you reacted with :fire:$/, TIP)

async function hoverPill() {
  fireEvent.mouseEnter(pill())
  const tip = await screen.findByText(/and you reacted with :fire:$/, TIP, { timeout: 1000 })
  // The tip listens for what closes it from an effect, which runs after it shows.
  await act(async () => {})
  return tip
}

afterEach(() => {
  fireEvent.keyDown(document, { key: 'Escape' })
})

describe('reaction pill tooltip', () => {
  it('opens on hover with who reacted, drawn on the page outside the chat', async () => {
    const { container } = renderChat()
    const tip = await hoverPill()
    expect(container.contains(tip)).toBe(false)
    expect(document.body.contains(tip)).toBe(true)
  })

  it('names the pill as the pill names itself, so it is not described twice', async () => {
    renderChat()
    await hoverPill()
    expect(pill()).not.toHaveAttribute('aria-describedby')
  })

  it('waits a moment before opening, and does not open when the pointer leaves first', async () => {
    renderChat()
    fireEvent.mouseEnter(pill())
    await act(() => new Promise((resolve) => setTimeout(resolve, 100)))
    expect(pillTip()).toBeNull()
    fireEvent.mouseLeave(pill())
    await act(() => new Promise((resolve) => setTimeout(resolve, 400)))
    expect(pillTip()).toBeNull()
  })

  it('closes when the pointer leaves the pill', async () => {
    renderChat()
    await hoverPill()
    fireEvent.mouseLeave(pill())
    expect(pillTip()).toBeNull()
  })

  it('closes on Escape while the pointer is still on the pill', async () => {
    renderChat()
    await hoverPill()
    fireEvent.keyDown(document, { key: 'Escape' })
    expect(pillTip()).toBeNull()
  })

  it('closes on a press outside the pill', async () => {
    renderChat()
    await hoverPill()
    fireEvent.pointerDown(document.body)
    expect(pillTip()).toBeNull()
  })
})
