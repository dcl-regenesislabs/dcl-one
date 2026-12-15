import { describe, it, expect, vi } from 'vitest'
import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { openCommunityModal } from '../../features/communities/CommunityModal'

vi.mock('../../features/communities/CommunityModal', async (importOriginal) => ({
  ...(await importOriginal<object>()),
  openCommunityModal: vi.fn(() => () => undefined)
}))
import { NotificationsPanel } from '../../features/notifications/NotificationsPanel'
import type { AppNotification } from '@explorer-core/engine/protocol'
import { pending, sessionId } from '@explorer-core/lib/analytics'
import type { NotificationsState } from '../../features/session/useEngineSession'

function panel(list: AppNotification[]): NotificationsState {
  return { list, unread: list.filter((n) => !n.read).length, open: true, toggle: vi.fn(), markAllRead: vi.fn() }
}

describe('NotificationsPanel rendering', () => {
  it('shows the empty inbox inside the shared panel region: the illustration, its title and the community suggestion', () => {
    const { container } = render(<NotificationsPanel notifications={panel([])} />)
    const region = screen.getByRole('region', { name: 'Notifications' })
    const art = region.querySelector('img') as HTMLImageElement
    expect(art).toHaveAttribute('src', expect.stringContaining('notifications-empty'))
    expect(art).toHaveAttribute('width', '120')
    expect(art).toHaveAttribute('height', '120')
    expect(art).toHaveAttribute('alt', '')
    expect(region).toContainElement(screen.getByRole('heading', { name: 'No Notifications Yet' }))
    expect(region).toContainElement(screen.getByRole('button', { name: 'Decentraland Foundation Community' }))
    expect(screen.queryByRole('button', { name: 'Mark all read' })).not.toBeInTheDocument()
    expect(container.querySelectorAll('li')).toHaveLength(0)
  })

  it('opens the Decentraland Foundation Community and closes the panel from the empty inbox', async () => {
    const notifications = panel([])
    render(<NotificationsPanel notifications={notifications} />)
    await userEvent.click(screen.getByRole('button', { name: 'Decentraland Foundation Community' }))
    expect(vi.mocked(notifications.toggle)).toHaveBeenCalledTimes(1)
    expect(openCommunityModal).toHaveBeenCalledWith('e99471aa-31c4-4952-abf6-99905445f43b', expect.any(Function))
  })

  it('shows the friend name + action (not the raw "Social Service …" type)', () => {
    const list: AppNotification[] = [
      {
        id: 'a',
        type: 'social_service_friendship_request',
        timestamp: new Date().toISOString(),
        read: false,
        metadata: { sender: { name: 'Sharknado', address: '0xabc', profileImageUrl: 'https://x/y.png' } }
      },
      {
        id: 'b',
        type: 'social_service_friendship_accepted',
        timestamp: new Date().toISOString(),
        read: false,
        metadata: { sender: { name: 'Mojito', address: '0xdef', profileImageUrl: '' } }
      }
    ]
    render(<NotificationsPanel notifications={panel(list)} />)

    expect(screen.getByText('Sharknado')).toBeInTheDocument()
    expect(screen.getByText('wants to be your friend!')).toBeInTheDocument()
    expect(screen.getByText('Mojito')).toBeInTheDocument()
    expect(screen.getByText('accepted your friend request.')).toBeInTheDocument()
    expect(screen.queryByText(/Social Service/i)).not.toBeInTheDocument()
  })

  it('uses the server-rendered title/description when present', () => {
    const list: AppNotification[] = [
      { id: 'c', type: 'item_sold', timestamp: new Date().toISOString(), read: true, metadata: { title: 'Item sold', description: 'Sold for 120 MANA.' } }
    ]
    render(<NotificationsPanel notifications={panel(list)} />)
    expect(screen.getByText('Item sold')).toBeInTheDocument()
    expect(screen.getByText('Sold for 120 MANA.')).toBeInTheDocument()
  })

  it('words a platform ban, its warning and its lifting', () => {
    const list: AppNotification[] = ['banned', 'ban_warning', 'ban_lifted'].map((type) => ({
      id: type,
      type,
      timestamp: new Date().toISOString(),
      read: false,
      metadata: { reason: 'spam' }
    }))
    render(<NotificationsPanel notifications={panel(list)} />)
    expect(screen.getByText('You Have Been Banned')).toBeInTheDocument()
    expect(screen.getByText('Contact Support for more details.')).toBeInTheDocument()
    expect(screen.getByText('Policy Violation Detected')).toBeInTheDocument()
    expect(screen.getByText('Your account has been flagged. Contact Support for more details.')).toBeInTheDocument()
    expect(screen.getByText('Your Access Has Been Restored')).toBeInTheDocument()
    expect(screen.getByText('Your ban has been lifted, and your account is now active again.')).toBeInTheDocument()
  })

  it('formats title-less types (community_*, credit reminders) instead of the raw humanized type', () => {
    const list: AppNotification[] = [
      { id: 'cp', type: 'community_post_added', timestamp: new Date().toISOString(), read: false, metadata: { communityName: 'Toxic Events', thumbnailUrl: 'https://x/c.png' } },
      { id: 'cr', type: 'credits_reminder_claim_credits', timestamp: new Date().toISOString(), read: false, metadata: {} },
      { id: 'ci', type: 'community_invite_received', timestamp: new Date().toISOString(), read: false, metadata: { communityName: 'SheFi' } }
    ]
    render(<NotificationsPanel notifications={panel(list)} />)
    // No raw humanized type strings.
    expect(screen.queryByText(/Community Post Added/i)).not.toBeInTheDocument()
    expect(screen.queryByText(/Credits Reminder/i)).not.toBeInTheDocument()
    // Real copy instead.
    expect(screen.getByText('New Community Announcement')).toBeInTheDocument()
    expect(screen.getByText('A new announcement was posted in Toxic Events.')).toBeInTheDocument()
    expect(screen.getByText('You have Credits waiting to be claimed.')).toBeInTheDocument()
    expect(screen.getByText("You've been invited to join SheFi.")).toBeInTheDocument()
  })

  it('draws event notifications as the shared EventEntry, unread and read', () => {
    const list: AppNotification[] = [
      { id: 'e1', type: 'events_started', timestamp: new Date().toISOString(), read: false, metadata: { title: 'The Art Bazaar is live!', description: 'The community event has started.', image: 'https://x/e.png' } },
      { id: 'e2', type: 'events_starts_soon', timestamp: new Date().toISOString(), read: true, metadata: { title: 'Starts in one hour', description: 'Get ready.' } },
      { id: 'c', type: 'item_sold', timestamp: new Date().toISOString(), read: false, metadata: { title: 'Item sold', description: 'Sold for 120 MANA.' } }
    ]
    const { container } = render(<NotificationsPanel notifications={panel(list)} />)
    const entries = [...container.querySelectorAll('[data-event-entry]')]
    expect(entries.map((entry) => entry.getAttribute('data-event-entry'))).toEqual(['explorer', 'explorer'])
    expect(entries[0]).toHaveTextContent('The Art Bazaar is live!')
    expect(entries[0]!.querySelector('[role="img"][aria-label="Unread"]')).not.toBeNull()
    expect(entries[1]).toHaveTextContent('Starts in one hour')
    expect(entries[1]!.querySelector('[role="img"][aria-label="Unread"]')).toBeNull()
    expect(screen.getByText('Item sold').closest('[data-event-entry]')).toBeNull()
  })

  it("a community's new event opens that community's card; an event that names no community leads nowhere", async () => {
    const list: AppNotification[] = [
      { id: 'e1', type: 'event_created', timestamp: new Date().toISOString(), read: false, metadata: { title: 'Community Event Added', description: 'The Builders Community has added a new event.', eventId: 'ev1', communityId: 'c8', communityName: 'Builders' } },
      { id: 'e2', type: 'event_created', timestamp: new Date().toISOString(), read: false, metadata: { title: 'Another event', description: 'Without a community.', eventId: 'ev2' } }
    ]
    render(<NotificationsPanel notifications={panel(list)} />)
    expect(screen.getByText('Another event').closest('[role="button"]')).toBeNull()
    const row = screen.getByText('Community Event Added').closest('[role="button"]') as HTMLElement
    expect(row.querySelector('[data-event-entry="explorer"]')).not.toBeNull()
    const first = pending().length
    await userEvent.click(row)
    // the card's opening is counted as a profile click on that community
    expect(pending().slice(first).filter((event) => event.event === 'open_community_profile').map((event) => event.properties)).toEqual([{ community_id: 'c8', session_id: sessionId() }])
  })
})
