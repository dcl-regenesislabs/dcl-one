import { describe, it, expect } from 'vitest'
import { act, render, screen } from '@testing-library/react'
import { ToastHost } from '../../design'
import type { Community, CommunityMember } from '@explorer-core/engine/protocol'
import { renderSession, enterAsGuest } from '../harness'
import { knownUserColor, peekProfile } from '../../features/session/profileStore'
import { userNameColor } from '@explorer-core/engine/nameColor'

// DOMAIN: communities — browse list, join/leave, per-community detail.
describe('communities domain', () => {
  const community: Community = {
    id: 'c1',
    name: 'Builders',
    description: 'we build',
    membersCount: 10,
    role: 'none',
    ownerName: 'Owner',
    privacy: 'public'
  }

  it('opening the panel fetches communities once', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().communities.toggle())
    expect(h.driver.sentOf('getCommunities')).toHaveLength(1)
  })

  it('communities stream populates the list', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    h.driver.emit({ kind: 'communities', communities: [community] })
    expect(h.session().communities.list[0].name).toBe('Builders')
  })

  it('join / leave post the community id', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().communities.join('c1'))
    expect(h.driver.last('joinCommunity')).toEqual({ kind: 'joinCommunity', id: 'c1' })
    act(() => h.session().communities.leave('c1'))
    expect(h.driver.last('leaveCommunity')).toEqual({ kind: 'leaveCommunity', id: 'c1' })
  })

  it('loadDetail requests detail and the stream fills the modal', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().communities.loadDetail('c1'))
    expect(h.driver.last('getCommunityDetail')).toEqual({ kind: 'getCommunityDetail', id: 'c1' })
    h.driver.emit({
      kind: 'communityDetail',
      id: 'c1',
      places: [],
    })
    expect(h.session().communities.detail?.id).toBe('c1')
  })

  const row = (n: number, over: Partial<CommunityMember> = {}): CommunityMember => ({ address: `0x${n.toString(16).padStart(40, '0')}`, name: `Member${n}`, role: 'member', hasClaimedName: true, ...over })
  const rows = (from: number, count: number): CommunityMember[] => Array.from({ length: count }, (_, i) => row(from + i))

  it("reads a card's members a page at a time, adding each page to the list", async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().communities.loadMembers('c1'))
    expect(h.session().communities.members).toMatchObject({ id: 'c1', members: [], loading: true })
    expect(h.driver.sentOf('getCommunityMembers')).toEqual([{ kind: 'getCommunityMembers', id: 'c1', page: 1 }])
    // nothing more is asked for while the first page is on its way
    act(() => h.session().communities.loadMoreMembers())
    expect(h.driver.sentOf('getCommunityMembers')).toHaveLength(1)
    act(() => h.driver.emit({ kind: 'communityMembers', id: 'c1', page: 1, members: rows(1, 20), total: 45 }))
    expect(h.session().communities.members).toMatchObject({ total: 45, loading: false, loadingMore: false })
    expect(h.session().communities.members?.members).toHaveLength(20)
    act(() => h.session().communities.loadMoreMembers())
    expect(h.session().communities.members?.loadingMore).toBe(true)
    // one read at a time
    act(() => h.session().communities.loadMoreMembers())
    expect(h.driver.sentOf('getCommunityMembers')).toEqual([{ kind: 'getCommunityMembers', id: 'c1', page: 1 }, { kind: 'getCommunityMembers', id: 'c1', page: 2 }])
    // a member the list already has (the list moved between the reads) is kept once
    act(() => h.driver.emit({ kind: 'communityMembers', id: 'c1', page: 2, members: rows(20, 20), total: 45 }))
    expect(h.session().communities.members?.members).toHaveLength(39)
    expect(h.session().communities.members?.loadingMore).toBe(false)
  })

  it('asks for no further page of members once every one is read', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().communities.loadMembers('c1'))
    act(() => h.driver.emit({ kind: 'communityMembers', id: 'c1', page: 1, members: rows(1, 3), total: 3 }))
    act(() => h.session().communities.loadMoreMembers())
    expect(h.driver.sentOf('getCommunityMembers')).toHaveLength(1)
  })

  it('replaces the members with a list read again after a change, and keeps paging from its page', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().communities.loadMembers('c1'))
    act(() => h.driver.emit({ kind: 'communityMembers', id: 'c1', page: 1, members: rows(1, 20), total: 60 }))
    act(() => h.session().communities.loadMoreMembers())
    act(() => h.driver.emit({ kind: 'communityMembers', id: 'c1', page: 2, members: rows(21, 20), total: 60 }))
    // one member removed: both pages read again
    act(() => h.driver.emit({ kind: 'communityMembers', id: 'c1', page: 2, members: rows(2, 40), total: 59, whole: true }))
    expect(h.session().communities.members?.members.map((m) => m.name)).toEqual(rows(2, 40).map((m) => m.name))
    expect(h.session().communities.members?.total).toBe(59)
    act(() => h.session().communities.loadMoreMembers())
    expect(h.driver.last('getCommunityMembers')).toEqual({ kind: 'getCommunityMembers', id: 'c1', page: 3 })
  })

  it('keeps the members it has when a page cannot be read, and drops the members of another card', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().communities.loadMembers('c1'))
    act(() => h.driver.emit({ kind: 'communityMembers', id: 'c2', page: 1, members: rows(1, 2), total: 2 }))
    expect(h.session().communities.members?.loading).toBe(true)
    act(() => h.driver.emit({ kind: 'communityMembers', id: 'c1', page: 1, members: rows(1, 20), total: 45 }))
    act(() => h.session().communities.loadMoreMembers())
    act(() => h.driver.emit({ kind: 'communityMembers', id: 'c1', page: 2, members: [], total: 0, failed: true }))
    expect(h.session().communities.members).toMatchObject({ total: 45, loadingMore: false })
    expect(h.session().communities.members?.members).toHaveLength(20)
    // the same page is asked for again
    act(() => h.session().communities.loadMoreMembers())
    expect(h.driver.last('getCommunityMembers')).toEqual({ kind: 'getCommunityMembers', id: 'c1', page: 2 })
  })

  it('drops a page asked for before the members were read again, so no rows in between are left out', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().communities.loadMembers('c1'))
    act(() => h.driver.emit({ kind: 'communityMembers', id: 'c1', page: 1, members: rows(1, 20), total: 100 }))
    act(() => h.session().communities.loadMoreMembers())
    act(() => h.driver.emit({ kind: 'communityMembers', id: 'c1', page: 2, members: rows(21, 20), total: 100 }))
    // page 3 is on its way when the first page is read again and answers first
    act(() => h.session().communities.loadMoreMembers())
    act(() => h.driver.emit({ kind: 'communityMembers', id: 'c1', page: 1, members: rows(1, 20), total: 100 }))
    expect(h.session().communities.members).toMatchObject({ loadingMore: false })
    act(() => h.driver.emit({ kind: 'communityMembers', id: 'c1', page: 3, members: rows(41, 20), total: 100 }))
    expect(h.session().communities.members?.members.map((m) => m.name)).toEqual(rows(1, 20).map((m) => m.name))
    act(() => h.session().communities.loadMoreMembers())
    expect(h.driver.last('getCommunityMembers')).toEqual({ kind: 'getCommunityMembers', id: 'c1', page: 2 })
    // a second first page replaces the first
    act(() => h.driver.emit({ kind: 'communityMembers', id: 'c1', page: 1, members: rows(2, 20), total: 99 }))
    expect(h.session().communities.members?.members.map((m) => m.name)).toEqual(rows(2, 20).map((m) => m.name))
    expect(h.session().communities.members?.total).toBe(99)
  })

  it('says a first page of members could not be read, until they are read again', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().communities.loadMembers('c1'))
    // a later page asked for before this read began
    act(() => h.driver.emit({ kind: 'communityMembers', id: 'c1', page: 3, members: [], total: 0, failed: true }))
    expect(h.session().communities.members).toMatchObject({ loading: true })
    expect(h.session().communities.members?.failed).not.toBe(true)
    act(() => h.driver.emit({ kind: 'communityMembers', id: 'c1', page: 1, members: [], total: 0, failed: true }))
    expect(h.session().communities.members).toMatchObject({ loading: false, failed: true })
    act(() => h.session().communities.loadMembers('c1'))
    expect(h.session().communities.members).toMatchObject({ loading: true })
    expect(h.session().communities.members?.failed).not.toBe(true)
    act(() => h.driver.emit({ kind: 'communityMembers', id: 'c1', page: 1, members: rows(1, 20), total: 20 }))
    // read again, a failure keeps the rows
    act(() => h.driver.emit({ kind: 'communityMembers', id: 'c1', page: 1, members: [], total: 0, failed: true }))
    expect(h.session().communities.members?.members).toHaveLength(20)
    expect(h.session().communities.members?.failed).not.toBe(true)
  })

  // A save's answer belongs to the form that asked: one that comes after the form closed is dropped.
  it('drops a save answer that arrives after the form closed', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().communities.create({ name: 'B', description: 'd', privacy: 'public', discoverable: true, placeIds: [] }))
    expect(h.session().communities.save).toEqual({ status: 'saving' })
    act(() => h.session().communities.clearSave())
    act(() => h.driver.emit({ kind: 'communitySaveResult', mode: 'create', id: 'late' }))
    expect(h.session().communities.save).toBeNull()
  })

  it('keeps the answer to the save in flight', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().communities.create({ name: 'B', description: 'd', privacy: 'public', discoverable: true, placeIds: [] }))
    act(() => h.driver.emit({ kind: 'communitySaveResult', mode: 'create', id: 'c-new' }))
    expect(h.session().communities.save).toEqual({ status: 'done', result: { kind: 'communitySaveResult', mode: 'create', id: 'c-new' } })
  })

  // A detail re-read for a card already closed (after a place delete, say) must not replace the open card's.
  it('keeps only the detail of the card asked for last', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    const detail = (id: string) => ({ kind: 'communityDetail' as const, id, members: [], places: [] })
    act(() => h.session().communities.loadDetail('cB'))
    act(() => h.driver.emit(detail('cA')))
    expect(h.session().communities.detail).toBeNull()
    act(() => h.driver.emit(detail('cB')))
    expect(h.session().communities.detail?.id).toBe('cB')
  })

  // The card's place delete: sent as asked, and a refusal is said on the card in unity-explorer's words.
  it('unlinks a place, and says so on the card when it fails', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().communities.removePlace('c1', 'pl1'))
    expect(h.driver.sent).toContainEqual({ kind: 'removeCommunityPlace', id: 'c1', placeId: 'pl1' })
    act(() => h.driver.emit({ kind: 'communityActionFailed', id: 'c1', action: 'removePlace', message: 'HTTP 403' }))
    expect(h.session().communities.error).toEqual({ id: 'c1', action: 'removePlace', message: 'There was an error deleting the community place. Please try again.' })
  })

  // The card's Notifications toggle: read for the card, switched, and a failure toasted while the
  // value stays.
  it("reads and switches a community's notifications", async () => {
    render(<ToastHost />)
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().communities.loadNotifications('c1'))
    expect(h.driver.sent).toContainEqual({ kind: 'getCommunityNotifications', id: 'c1' })
    expect(h.session().communities.notifications).toEqual({ id: 'c1', subscribed: null, busy: false })
    // an answer for another card is dropped
    act(() => h.driver.emit({ kind: 'communityNotifications', id: 'c2', subscribed: false }))
    expect(h.session().communities.notifications?.subscribed).toBeNull()
    act(() => h.driver.emit({ kind: 'communityNotifications', id: 'c1', subscribed: true }))
    expect(h.session().communities.notifications).toEqual({ id: 'c1', subscribed: true, busy: false })
    act(() => h.session().communities.setNotifications('c1', false))
    expect(h.driver.sent).toContainEqual({ kind: 'setCommunityNotifications', id: 'c1', subscribed: false })
    expect(h.session().communities.notifications).toEqual({ id: 'c1', subscribed: false, busy: true })
    act(() => h.driver.emit({ kind: 'communityActionFailed', id: 'c1', action: 'unsubscribeNotifications', message: 'HTTP 500' }))
    act(() => h.driver.emit({ kind: 'communityNotifications', id: 'c1', subscribed: true }))
    expect(await screen.findByText('There was an error unsubscribing notifications for this community. Please try again.')).toBeInTheDocument()
    expect(h.session().communities.notifications).toEqual({ id: 'c1', subscribed: true, busy: false })
    expect(h.session().communities.error).toBeNull()
  })

  // Every failure but the read of one community is toasted.
  it('toasts a failed action, and leaves a failed read of the community to its card', async () => {
    render(<ToastHost />)
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.driver.emit({ kind: 'communityActionFailed', id: 'c1', action: 'leave', message: 'HTTP 500' }))
    expect(await screen.findByText('There was an error leaving the community. Please try again.')).toBeInTheDocument()
    act(() => h.driver.emit({ kind: 'communityActionFailed', id: 'c1', action: 'fetch', message: 'HTTP 404' }))
    expect(screen.queryByText('There was an error loading the community. Please try again.')).toBeNull()
    expect(h.session().communities.error).toEqual({ id: 'c1', action: 'fetch', message: 'There was an error loading the community. Please try again.' })
  })

  // The card's member menu: sent as asked, and each refusal said on the card in unity-explorer's words
  // (MembersListController's error texts).
  it.each([
    ['promote', 'There was an error adding moderator to user. Please try again.'],
    ['demote', 'There was an error removing moderator from user. Please try again.'],
    ['transfer', 'There was an error transfering ownership. Please try again.'],
    ['kick', 'There was an error kicking the user. Please try again.'],
    ['ban', 'There was an error banning the user. Please try again.']
  ] as const)('sends a %s on a member, and says so on the card when it fails', async (action, message) => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().communities.memberAction('c1', '0xm', action))
    expect(h.driver.sent).toContainEqual({ kind: 'communityMemberAction', id: 'c1', address: '0xm', action })
    act(() => h.driver.emit({ kind: 'communityActionFailed', id: 'c1', action, message: 'HTTP 403' }))
    expect(h.session().communities.error).toEqual({ id: 'c1', action, message })
  })

  // The card's members are seeded into the profile store (an unclaimed name with its #tag), so the
  // member menu and the passport show them.
  it("seeds the card's members into the profile store", async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().communities.loadMembers('c1'))
    act(() =>
      h.driver.emit({
        kind: 'communityMembers',
        id: 'c1',
        page: 1,
        total: 2,
        members: [
          { address: '0xclaimed', name: 'Named', role: 'member', hasClaimedName: true, picture: 'n.png' },
          { address: '0xabcd1234', name: 'Plain', role: 'member', hasClaimedName: false }
        ]
      })
    )
    expect(peekProfile('0xclaimed')).toMatchObject({ name: 'Named', picture: 'n.png', hasClaimedName: true })
    expect(peekProfile('0xabcd1234')).toMatchObject({ name: 'Plain#1234', hasClaimedName: false })
  })

  // A claimed name's chosen colour reaches the row: without it the name would take the colour
  // derived from its letters.
  it("colours a member's claimed name with the colour its owner chose", async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().communities.loadMembers('c1'))
    const chosen = { r: 0.25, g: 0.92, b: 1 }
    act(() =>
      h.driver.emit({
        kind: 'communityMembers',
        id: 'c1',
        page: 1,
        total: 2,
        members: [
          { address: '0x00000000000000000000000000000000000000c1', name: 'Chosen', role: 'member', hasClaimedName: true, nameColor: chosen },
          { address: '0x00000000000000000000000000000000000000c2', name: 'Chosen', role: 'member', hasClaimedName: true }
        ]
      })
    )
    expect(peekProfile('0x00000000000000000000000000000000000000c1')?.nameColor).toEqual(chosen)
    expect(knownUserColor('0x00000000000000000000000000000000000000c1', 'Chosen')).toBe('#40ebff')
    // with no chosen colour, the one derived from the name
    expect(knownUserColor('0x00000000000000000000000000000000000000c2', 'Chosen')).toBe(userNameColor('Chosen', '0x00000000000000000000000000000000000000c2', true))
    expect(userNameColor('Chosen', '0x00000000000000000000000000000000000000c2', true)).not.toBe('#40ebff')
  })

  // The form's places are read as it opens; an answer for another form, or after it closed, is dropped.
  it('keeps the place options the open form asked for and drops any other', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    const place = { id: 'p1', isWorld: true, label: 'Mansion (me.dcl.eth)', ownerName: 'Me' }
    act(() => h.session().communities.loadPlaceOptions('c1'))
    expect(h.driver.sent).toContainEqual({ kind: 'getCommunityPlaceOptions', communityId: 'c1' })
    act(() => h.driver.emit({ kind: 'communityPlaceOptions', owned: [place], linked: [], hiddenLinkedIds: [], linkedFailed: false, errors: [] }))
    expect(h.session().communities.placeOptions).toBeNull()
    act(() => h.driver.emit({ kind: 'communityPlaceOptions', communityId: 'c1', owned: [place], linked: [place], hiddenLinkedIds: [], linkedFailed: false, errors: [] }))
    expect(h.session().communities.placeOptions?.linked).toEqual([place])
    act(() => h.session().communities.clearPlaceOptions())
    act(() => h.driver.emit({ kind: 'communityPlaceOptions', communityId: 'c1', owned: [], linked: [], hiddenLinkedIds: [], linkedFailed: false, errors: [] }))
    expect(h.session().communities.placeOptions).toBeNull()
  })

  // The picture's URL does not change on update, so the saved picture is shown from then on.
  it('shows a picture saved by an edit, also after the list is read again', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    const withThumb = { ...community, thumbnail: 'https://cdn/c1.png' }
    act(() => h.driver.emit({ kind: 'communities', communities: [withThumb] }))
    act(() => h.session().communities.update({ id: 'c1', thumbnail: 'data:image/png;base64,AAAA' }))
    act(() => h.driver.emit({ kind: 'communitySaveResult', mode: 'update', id: 'c1' }))
    expect(h.session().communities.list[0].thumbnail).toBe('data:image/png;base64,AAAA')
    act(() => h.driver.emit({ kind: 'communities', communities: [withThumb] }))
    expect(h.session().communities.list[0].thumbnail).toBe('data:image/png;base64,AAAA')
  })

  it('logout forgets the save, the deleted community and saved pictures', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    const withThumb = { ...community, thumbnail: 'https://cdn/c1.png' }
    act(() => h.driver.emit({ kind: 'communities', communities: [withThumb] }))
    act(() => h.session().communities.update({ id: 'c1', thumbnail: 'data:image/png;base64,AAAA' }))
    act(() => h.driver.emit({ kind: 'communitySaveResult', mode: 'update', id: 'c1' }))
    act(() => h.driver.emit({ kind: 'communityDeleted', id: 'c2' }))
    act(() => h.session().logout())
    expect(h.session().communities.save).toBeNull()
    expect(h.session().communities.deleted).toBeNull()
    act(() => h.driver.emit({ kind: 'communities', communities: [withThumb] }))
    expect(h.session().communities.list[0].thumbnail).toBe('https://cdn/c1.png')
  })

  it('logout forgets that the list was loaded', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.driver.emit({ kind: 'communities', communities: [community] }))
    expect(h.session().lobbyData.communitiesLoaded).toBe(true)
    act(() => h.session().logout())
    expect(h.session().lobbyData.communitiesLoaded).toBe(false)
  })

  // DOMAIN: the browse grid — a paged, server-searched list.
  describe('browse grid', () => {
    const page = (n: number, from = 0): Community[] => Array.from({ length: n }, (_, i) => ({ ...community, id: `b${from + i}`, name: `B${from + i}` }))

    it('reads the first page for a search, then the next, appending it', async () => {
      const h = renderSession()
      await enterAsGuest(h)
      act(() => h.session().communities.loadBrowse('pix'))
      expect(h.driver.last('browseCommunities')).toEqual({ kind: 'browseCommunities', search: 'pix', page: 1 })
      expect(h.session().communities.browse.loading).toBe(true)
      act(() => h.driver.emit({ kind: 'communityBrowse', search: 'pix', page: 1, communities: page(20), total: 25 }))
      expect(h.session().communities.browse).toMatchObject({ search: 'pix', total: 25, loading: false })
      expect(h.session().communities.browse.items).toHaveLength(20)
      act(() => h.session().communities.loadMoreBrowse())
      expect(h.driver.last('browseCommunities')).toEqual({ kind: 'browseCommunities', search: 'pix', page: 2 })
      expect(h.session().communities.browse.loadingMore).toBe(true)
      // a second ask while that page is read sends nothing
      act(() => h.session().communities.loadMoreBrowse())
      expect(h.driver.sentOf('browseCommunities')).toHaveLength(2)
      // a community already listed (it moved up the order) is listed once
      act(() => h.driver.emit({ kind: 'communityBrowse', search: 'pix', page: 2, communities: [...page(1, 19), ...page(5, 20)], total: 25 }))
      expect(h.session().communities.browse.items).toHaveLength(25)
      // every one is read: no further page
      act(() => h.session().communities.loadMoreBrowse())
      expect(h.driver.sentOf('browseCommunities')).toHaveLength(2)
    })

    it('drops the answer to an older search', async () => {
      const h = renderSession()
      await enterAsGuest(h)
      act(() => h.session().communities.loadBrowse('zz'))
      act(() => h.session().communities.loadBrowse('zzzz'))
      act(() => h.driver.emit({ kind: 'communityBrowse', search: 'zz', page: 1, communities: page(3), total: 3 }))
      expect(h.session().communities.browse).toMatchObject({ search: 'zzzz', items: [], loading: true })
      act(() => h.driver.emit({ kind: 'communityBrowse', search: 'zzzz', page: 1, communities: page(1), total: 1 }))
      expect(h.session().communities.browse).toMatchObject({ search: 'zzzz', total: 1, loading: false })
    })

    it('a failed read stops loading and shows the error toast', async () => {
      render(<ToastHost />)
      const h = renderSession()
      await enterAsGuest(h)
      act(() => h.session().communities.loadBrowse(''))
      act(() => h.driver.emit({ kind: 'communityBrowse', search: '', page: 1, communities: [], total: 0, failed: true }))
      expect(h.session().communities.browse).toMatchObject({ loading: false, failed: true })
      expect(screen.getByText('There was an error loading Communities. Please try again.')).toBeInTheDocument()
    })

    it('a community read again after a write replaces its card in the grid, keeping its friends', async () => {
      const h = renderSession()
      await enterAsGuest(h)
      const friends = [{ address: '0xf', name: 'Mojito', hasClaimedName: true }]
      act(() => h.session().communities.loadBrowse(''))
      act(() => h.driver.emit({ kind: 'communityBrowse', search: '', page: 1, communities: [{ ...community, privacy: 'private', friends }], total: 1 }))
      act(() => h.driver.emit({ kind: 'community', community: { ...community, privacy: 'private', pendingRequestId: 'r1' } }))
      expect(h.session().communities.browse.items[0]).toMatchObject({ pendingRequestId: 'r1', friends })
    })

    it('a save reads the grid again for its search; a delete takes the community out', async () => {
      const h = renderSession()
      await enterAsGuest(h)
      act(() => h.session().communities.loadBrowse('b'))
      act(() => h.driver.emit({ kind: 'communityBrowse', search: 'b', page: 1, communities: page(2), total: 2 }))
      act(() => h.driver.emit({ kind: 'communities', communities: page(2) }))
      act(() => h.driver.emit({ kind: 'communityDeleted', id: 'b0' }))
      expect(h.session().communities.browse).toMatchObject({ total: 1, items: [{ id: 'b1' }] })
      expect(h.session().communities.list.map((c) => c.id)).toEqual(['b1'])
      act(() => h.session().communities.update({ id: 'b1', name: 'New' }))
      act(() => h.driver.emit({ kind: 'communitySaveResult', mode: 'update', id: 'b1' }))
      expect(h.driver.last('browseCommunities')).toEqual({ kind: 'browseCommunities', search: 'b', page: 1 })
    })
  })
})
