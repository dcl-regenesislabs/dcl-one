// What the community card shows while it loads.
import { describe, it, expect, vi, afterEach } from 'vitest'
import { render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { CommunityModal, NO_EVENTS } from '../../features/communities/CommunityModal'
import { PopupHost, resetPopups } from '../../design'
import type { Community, CommunityDetailMessage } from '@explorer-core/engine/protocol'
import type { CommunityEvents, CommunityMembers, CommunityPhotos } from '../../features/session/useEngineSession'

afterEach(resetPopups)

const community: Community = { id: 'c1', name: 'Builders', description: '', membersCount: 3, role: 'member', ownerName: 'Owner', privacy: 'public' }
const detail: CommunityDetailMessage = { kind: 'communityDetail', id: 'c1', places: [] }
const members: CommunityMembers = { id: 'c1', members: [], total: 0, loading: false, loadingMore: false }
const events: CommunityEvents = { id: 'c1', events: [], total: 0, loading: false, loadingMore: false }
const photos: CommunityPhotos = { id: 'c1', photos: [], total: 0, loading: false, loadingMore: false, done: true, failed: false, moreFailed: false }

function renderCard(read: boolean) {
  return render(
    <>
      <PopupHost />
      <CommunityModal
        community={community}
        detail={read ? detail : null}
        members={read ? members : null}
        events={read ? events : null}
        photos={read ? photos : null}
        onJoin={vi.fn()}
        onRequestToJoin={vi.fn()}
        onCancelRequest={vi.fn()}
        onLeave={vi.fn()}
        onOpenChat={vi.fn()}
        onClose={vi.fn()}
      />
    </>
  )
}

describe('community card loading', () => {
  it('shows placeholders in the events column and in each tab, and no loading text', async () => {
    renderCard(false)
    const column = screen.getByRole('complementary')
    expect(within(column).getByRole('status', { name: 'Loading' })).toHaveAttribute('aria-busy', 'true')
    for (const tab of ['MEMBERS', 'PLACES', 'PHOTOS']) {
      await userEvent.click(screen.getByRole('tab', { name: tab }))
      expect(screen.getAllByRole('status', { name: 'Loading' })).toHaveLength(2)
    }
    expect(screen.queryByText('Loading…')).toBeNull()
  })

  it('drops them once the card is read', async () => {
    renderCard(true)
    expect(screen.getByText(NO_EVENTS)).toBeInTheDocument()
    for (const tab of ['MEMBERS', 'PLACES', 'PHOTOS']) {
      await userEvent.click(screen.getByRole('tab', { name: tab }))
      expect(screen.queryByRole('status', { name: 'Loading' })).toBeNull()
    }
  })
})
