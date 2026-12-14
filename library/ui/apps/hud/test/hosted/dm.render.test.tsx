import { describe, it, expect, vi } from 'vitest'
import { fireEvent, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { Chat } from '../../features/chat/Chat'
import type { ChatState, Conversation } from '../../features/session/useEngineSession'
import { fakeSession } from '../harness'

// DOMAIN: direct messages in the chat panel — the conversation rail, the DM title bar and its
// menu, and the input replaced by the reason while the partner cannot be messaged.
const BOB = '0x2b6d2d8cd70b5e9548e87f871d4642e0d6387cd7'
const convo = (over: Partial<Conversation> = {}): Conversation => ({ address: BOB, unread: 0, state: 'connected', online: true, ...over })
const chatWith = (over: Partial<ChatState>): ChatState => ({ ...fakeSession().chat, open: true, ...over })

/** The rail's scrolling list. */
const railList = (): HTMLElement => screen.getByTestId('conversation-list')
/** Sizes the list as a browser laid it out: jsdom lays nothing out, so the test says how tall the list and its tabs are. */
function sizeList(list: HTMLElement, at: { scrollTop: number; scrollHeight: number; clientHeight: number }): void {
  for (const [key, value] of Object.entries(at)) Object.defineProperty(list, key, { configurable: true, writable: true, value })
}
function scrollList(list: HTMLElement, at: { scrollTop: number; scrollHeight: number; clientHeight: number }): void {
  sizeList(list, at)
  fireEvent.scroll(list)
}
/** A rectangle from `top` to `bottom`, as getBoundingClientRect answers. */
const rect = (top: number, bottom: number): DOMRect => ({ top, bottom, height: bottom - top, left: 0, right: 44, width: 44, x: 0, y: top, toJSON: () => ({}) })
const CAROL = '0x3c6d2d8cd70b5e9548e87f871d4642e0d6387cd8'
const arrow = (way: 'up' | 'down'): HTMLElement | null => screen.queryByRole('button', { name: `Scroll conversations ${way}` })

describe('DM chat panel', () => {
  it('shows the rail once a DM tab exists, with Nearby first and the tab selectable', async () => {
    const chat = chatWith({ conversations: [convo({ unread: 3 })], select: vi.fn() })
    render(<Chat chat={chat} />)
    const rail = screen.getByRole('navigation', { name: 'Conversations' })
    expect(rail).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Nearby chat' })).toHaveAttribute('aria-pressed', 'true')
    expect(screen.getByText('3')).toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: /^Chat with/ }))
    expect(vi.mocked(chat.select)).toHaveBeenCalledWith(BOB)
  })

  it('without DM tabs the rail holds Nearby alone', () => {
    render(<Chat chat={chatWith({})} />)
    const rail = screen.getByRole('navigation', { name: 'Conversations' })
    expect(within(rail).getByRole('button', { name: 'Nearby chat' })).toHaveAttribute('aria-pressed', 'true')
    expect(within(rail).queryByRole('button', { name: /^Chat with / })).toBeNull()
  })

  it('Nearby and the tabs share one scrolling list, under the close button', () => {
    render(<Chat chat={chatWith({ conversations: [convo()] })} />)
    const list = railList()
    expect(list).toContainElement(screen.getByRole('button', { name: /^Chat with / }))
    expect(list).not.toContainElement(screen.getByRole('button', { name: 'Close chat' }))
  })

  it('a rail that fits offers no scroll arrow', () => {
    render(<Chat chat={chatWith({ conversations: [convo()] })} />)
    scrollList(railList(), { scrollTop: 0, scrollHeight: 486, clientHeight: 486 })
    expect(arrow('up')).toBeNull()
    expect(arrow('down')).toBeNull()
  })

  it('a rail with more tabs than fit offers an arrow toward each edge with tabs past it', () => {
    render(<Chat chat={chatWith({ conversations: [convo()] })} />)
    const list = railList()
    scrollList(list, { scrollTop: 0, scrollHeight: 1000, clientHeight: 486 })
    expect(arrow('up')).toBeNull()
    expect(arrow('down')).toBeInTheDocument()
    scrollList(list, { scrollTop: 300, scrollHeight: 1000, clientHeight: 486 })
    expect(arrow('up')).toBeInTheDocument()
    expect(arrow('down')).toBeInTheDocument()
    scrollList(list, { scrollTop: 514, scrollHeight: 1000, clientHeight: 486 })
    expect(arrow('up')).toBeInTheDocument()
    expect(arrow('down')).toBeNull()
  })

  it('a scroll arrow moves the list 250px its way and stays out of the Tab order', async () => {
    render(<Chat chat={chatWith({ conversations: [convo()] })} />)
    const list = railList()
    const scrollBy = vi.fn()
    list.scrollBy = scrollBy
    scrollList(list, { scrollTop: 300, scrollHeight: 1000, clientHeight: 486 })
    expect(arrow('down')).toHaveAttribute('tabindex', '-1')
    await userEvent.click(arrow('down')!)
    expect(scrollBy).toHaveBeenLastCalledWith({ top: 250, behavior: 'smooth' })
    await userEvent.click(arrow('up')!)
    expect(scrollBy).toHaveBeenLastCalledWith({ top: -250, behavior: 'smooth' })
  })

  it('a tab added to a full rail brings the arrow without a scroll', () => {
    const { rerender } = render(<Chat chat={chatWith({ conversations: [convo()] })} />)
    sizeList(railList(), { scrollTop: 0, scrollHeight: 1000, clientHeight: 486 })
    expect(arrow('down')).toBeNull()
    rerender(<Chat chat={chatWith({ conversations: [convo(), convo({ address: CAROL })] })} />)
    expect(arrow('down')).toBeInTheDocument()
  })

  it('the wheel on a scroll arrow scrolls the list the arrow names', () => {
    render(<Chat chat={chatWith({ conversations: [convo()] })} />)
    const list = railList()
    const scrollBy = vi.fn()
    list.scrollBy = scrollBy
    scrollList(list, { scrollTop: 0, scrollHeight: 1000, clientHeight: 486 })
    const over = arrow('down')!.closest('[data-scrolls]')!
    expect(document.getElementById(over.getAttribute('data-scrolls')!)).toBe(list)
    fireEvent.wheel(arrow('down')!, { deltaY: 120 })
    expect(scrollBy).toHaveBeenLastCalledWith({ top: 120 })
  })

  it("the shown conversation's tab is brought into view, clear of the list's faded edge", () => {
    const conversations = [convo(), convo({ address: CAROL })]
    const { rerender } = render(<Chat chat={chatWith({ conversations })} />)
    const list = railList()
    sizeList(list, { scrollTop: 0, scrollHeight: 1000, clientHeight: 486 })
    // drawn at half size: the list's 486px are 243 on screen and its 25px fade 12.5; the tab ends 100 screen pixels under it
    Object.defineProperty(list, 'offsetHeight', { configurable: true, value: 486 })
    list.getBoundingClientRect = () => rect(100, 343)
    const [, carol] = screen.getAllByRole('button', { name: /^Chat with / })
    carol.getBoundingClientRect = () => rect(423, 443)
    rerender(<Chat chat={chatWith({ conversations, channel: CAROL })} />)
    expect(list.scrollTop).toBe(225)
    // a tab in view moves nothing, and one above the list's top is brought down to it
    const nearby = screen.getByRole('button', { name: 'Nearby chat' })
    nearby.getBoundingClientRect = () => rect(120, 140)
    rerender(<Chat chat={chatWith({ conversations, channel: 'Nearby' })} />)
    expect(list.scrollTop).toBe(225)
    carol.getBoundingClientRect = () => rect(60, 80)
    rerender(<Chat chat={chatWith({ conversations, channel: CAROL })} />)
    expect(list.scrollTop).toBe(120)
  })

  it("a tab's name shows beside it on hover, outside the list that would cut it", async () => {
    render(<Chat chat={chatWith({ conversations: [convo()] })} />)
    expect(screen.queryByText('Nearby', { selector: '[role=tooltip]' })).toBeNull()
    await userEvent.hover(screen.getByRole('button', { name: 'Nearby chat' }))
    const tip = await screen.findByText('Nearby', { selector: '[role=tooltip]' })
    expect(railList()).not.toContainElement(tip)
  })

  it('a DM channel shows the partner title bar, and its menu deletes history or closes the tab', async () => {
    const chat = chatWith({ channel: BOB, conversations: [convo()], deleteHistory: vi.fn(), closeConversation: vi.fn() })
    render(<Chat chat={chat} />)
    expect(screen.getByText('Online')).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: /nearby$/ })).toBeNull()
    await userEvent.click(screen.getByRole('button', { name: 'Conversation options' }))
    await userEvent.click(screen.getByText('Delete Chat History'))
    expect(vi.mocked(chat.deleteHistory)).toHaveBeenCalledWith(BOB)
    await userEvent.click(screen.getByRole('button', { name: 'Conversation options' }))
    await userEvent.click(screen.getByText('Close conversation'))
    expect(vi.mocked(chat.closeConversation)).toHaveBeenCalledWith(BOB)
  })

  it('an unreachable partner replaces the input with the reason', () => {
    render(<Chat chat={chatWith({ channel: BOB, conversations: [convo({ state: 'privateMessagesBlocked', online: true })] })} />)
    expect(screen.queryByRole('textbox')).toBeNull()
    expect(screen.getByRole('status')).toHaveTextContent('only accepts DMs from friends')
  })

  it("the own-setting reason links to settings", async () => {
    const onOpenSettings = vi.fn()
    render(<Chat chat={chatWith({ channel: BOB, conversations: [convo({ state: 'privateMessagesBlockedByOwnUser' })] })} onOpenSettings={onOpenSettings} />)
    await userEvent.click(screen.getByRole('button', { name: 'DM settings' }))
    expect(onOpenSettings).toHaveBeenCalled()
  })

  it('not being in the chat room shows that, whoever the partner is', () => {
    render(<Chat chat={chatWith({ channel: BOB, conversations: [convo({ state: 'notConnected', online: false })] })} />)
    expect(screen.queryByRole('textbox')).toBeNull()
    expect(screen.getByRole('status')).toHaveTextContent('You are not connected to chat.')
  })

  it('a connected partner keeps the input', () => {
    render(<Chat chat={chatWith({ channel: BOB, conversations: [convo()] })} />)
    expect(screen.getByRole('textbox')).toBeInTheDocument()
  })
})
