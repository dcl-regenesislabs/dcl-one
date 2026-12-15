// Shared test harness for the deterministic domain suite (tier 1).
//
// `FakeDriver` implements the real LoginDriver interface but talks to nothing — it
// records every page→scene API call (`sent`) and lets a test inject scene→page
// messages (`emit`). Driving the real `useEngineSession` hook through it lets each
// domain test assert: (a) every action posts the exact wire message, and (b) every
// inbound message kind updates the session state. No engine, no BroadcastChannel.

import { render, renderHook, act, waitFor, type RenderHookResult } from '@testing-library/react'
import { expect, vi } from 'vitest'
import type { LoginDriver, NewAccountPick } from '@explorer-core/engine/driver'
import type { AuthIdentity } from '@explorer-core/features/auth/sso'
import type { PageToScene, SceneToPage } from '@explorer-core/engine/protocol'
import { GENESIS_SATELLITE_VIEW } from '@explorer-core/features/map/atlas'
import { emptyEventsStore } from '../features/events/eventsStore'
import { useEngineSession, type EngineSession, type ProfileState, type SessionHost } from '../features/session/useEngineSession'

export async function renderSettled(...args: Parameters<typeof render>): Promise<ReturnType<typeof render>> {
  let view!: ReturnType<typeof render>
  await act(async () => { view = render(...args) })
  return view
}

export class FakeDriver implements LoginDriver {
  /** Every page→scene message posted via `send` (the API calls under test). */
  readonly sent: PageToScene[] = []
  /** Login-method invocations, in order (getPreviousLogin/loginGuest/jumpIn/logout/…). */
  readonly calls: string[] = []
  /** What getPreviousLogin resolves to (set before render to drive the login branch). */
  previousLogin: { userId: string | null } = { userId: null }
  /** Every engine console command line run via `command`, in order. */
  readonly commands: string[] = []
  /** What `command` resolves to for a line (defaults to the engine's `/time` reply at 10:00, 12×). */
  commandReply: (line: string) => string = () => 'time 10:0 -> 10:0, speed 12 (elapsed: 36000)'
  /** The engine's answer to `getWelcome` (default: no page); null leaves it to the test to emit. */
  welcome: { terms: boolean; newProfile: boolean } | null = { terms: false, newProfile: false }
  /** What the autopilot reported when its sign-in failed. */
  readonly autopilotFailures: string[] = []
  /** Whether the bridge scene has answered the page (`LoginDriver.bridgeReady`); unset, a driver
   *  with no bridge to wait for. */
  bridgeReady?: () => boolean

  private readonly listeners = new Set<(msg: SceneToPage) => void>()

  async getPreviousLogin(): Promise<{ userId: string | null }> {
    this.calls.push('getPreviousLogin')
    return this.previousLogin
  }
  async loginPrevious(): Promise<unknown> {
    this.calls.push('loginPrevious')
    return undefined
  }
  async loginGuest(): Promise<void> {
    this.calls.push('loginGuest')
  }
  async loginCancel(): Promise<void> {
    this.calls.push('loginCancel')
  }
  async autopilotFailed(reason: string): Promise<void> {
    this.autopilotFailures.push(reason)
  }
  /** Each `logout`: whether it dropped the stored sign-in (a Sign Out) or not (a Cancel). */
  readonly logouts: boolean[] = []
  async logout(forget?: boolean): Promise<void> {
    this.calls.push('logout')
    this.logouts.push(forget === true)
  }
  /** What `loginWithIdentity` was handed, in order (a `/hud_login`'s identity and pick). */
  readonly identityLogins: { identity: AuthIdentity; defaultOnError?: boolean; guest?: boolean; pick?: NewAccountPick }[] = []
  async loginWithIdentity(identity: AuthIdentity, defaultOnError?: boolean, guest?: boolean, pick?: NewAccountPick): Promise<void> {
    this.calls.push('loginWithIdentity')
    this.identityLogins.push({ identity, defaultOnError, guest, pick })
  }
  async jumpIn(): Promise<void> {
    this.calls.push('jumpIn')
  }
  clearEnginePanic(): void {
    this.calls.push('clearEnginePanic')
  }
  rearmCrashWatchdog(): void {
    this.calls.push('rearmCrashWatchdog')
  }
  async command(line: string): Promise<string> {
    this.commands.push(line)
    return this.commandReply(line)
  }
  send(msg: PageToScene): void {
    this.sent.push(msg)
    const welcome = this.welcome
    if (msg.kind === 'getWelcome' && welcome != null) queueMicrotask(() => this.emit({ kind: 'welcome', ...welcome, ask: msg.ask }))
  }
  on(fn: (msg: SceneToPage) => void): () => void {
    this.listeners.add(fn)
    return () => this.listeners.delete(fn)
  }
  dispose(): void {
    this.listeners.clear()
  }

  // ---- test helpers --------------------------------------------------------

  /** Push a scene→page message to the hook (wrapped in act so state settles). */
  emit(msg: SceneToPage): void {
    act(() => {
      this.listeners.forEach((fn) => fn(msg))
    })
  }

  /** All sent messages of a given kind. */
  sentOf<K extends PageToScene['kind']>(kind: K): Extract<PageToScene, { kind: K }>[] {
    return this.sent.filter((m) => m.kind === kind) as Extract<PageToScene, { kind: K }>[]
  }

  /** The most recent sent message of a given kind (or undefined). */
  last<K extends PageToScene['kind']>(kind: K): Extract<PageToScene, { kind: K }> | undefined {
    for (let i = this.sent.length - 1; i >= 0; i--) {
      if (this.sent[i].kind === kind) return this.sent[i] as Extract<PageToScene, { kind: K }>
    }
    return undefined
  }

  /** Forget everything sent so far (e.g. after world-entry's auto getProfile/getNotifications). */
  clearSent(): void {
    this.sent.length = 0
  }
}

export interface Harness {
  driver: FakeDriver
  result: RenderHookResult<EngineSession, unknown>['result']
  /** The current session value (re-read after acts). */
  session: () => EngineSession
  /** Take the session down, as leaving the page does. */
  unmount: () => void
}

/** Render the real session hook wired to a FakeDriver (pass a subclass to simulate boot panics). */
export function renderSession(
  previousLogin?: { userId: string | null },
  driver: FakeDriver = new FakeDriver(),
  host: SessionHost = {}
): Harness {
  if (previousLogin) driver.previousLogin = previousLogin
  const { result, unmount } = renderHook(() => useEngineSession(() => driver, host))
  return { driver, result, session: () => result.current, unmount }
}

/**
 * Drive the session from login → world (the e2e "enter as guest" step):
 * waits for the login screen, clicks guest, then emits playerReady. Leaves the
 * driver's `sent` cleared of the world-entry auto-fetches unless `keepSent`.
 */
export async function enterAsGuest(h: Pick<Harness, 'driver' | 'session'>, opts: { keepSent?: boolean } = {}): Promise<void> {
  await waitFor(() => expect(h.session().login.status).not.toBe('loading'))
  act(() => h.session().login.exploreAsGuest())
  // Jump in signs in and shows the lobby; getPreviousLogin is the first call, the login the second.
  await waitFor(() => expect(h.session().phase).toBe('lobby'))
  await waitFor(() => expect(h.driver.calls.length).toBeGreaterThan(1))
  // the lobby takes picks once sign-in has finished
  await waitFor(() => expect(h.session().login.busy).toBe(false))
  // Jump in from the lobby (null = home): a realm change, which releases the held world.
  act(() => h.session().pickDestination(null))
  await waitFor(() => expect(h.session().phase).toBe('entering'))
  const go = h.driver.last('teleport')!
  h.driver.emit({ kind: 'travelResult', travelId: go.travelId!, realm: go.realm!, ok: true })
  h.driver.emit({ kind: 'event', name: 'playerReady' })
  // No loading state received counts as still-loading, so report "done" like the real
  // bridge-scene's stream does.
  h.driver.emit({
    kind: 'sceneLoading',
    state: { visible: false, realmConnected: true, title: '', pendingAssets: null }
  })
  await waitFor(() => expect(h.session().phase).toBe('world'))
  if (!opts.keepSent) h.driver.clearSent()
}

/**
 * A complete EngineSession with vi.fn() spies for every action — for COMPONENT
 * CLICK tests: render a real feature with this, click a control, and assert the
 * matching session method fired. Tier 1 separately proves each method posts the
 * right wire message, so click → method → API call is covered end to end.
 */
/** A ProfileState fixture — the profile slice grew edit commands, and every panel that takes it
 *  needs the whole shape. */
export const fakeProfileState = (over: Partial<ProfileState> = {}): ProfileState => ({
  data: null,
  open: false,
  toggle: vi.fn(),
  ownedNames: [],
  saving: false,
  saveError: null,
  save: vi.fn(),
  saveNameColor: vi.fn(),
  requestOwnedNames: vi.fn(),
  dismissSaveError: vi.fn(),
  ...over
})

/** The sounds `session` was asked to play since this was last asked. */
export function soundsPlayed(session: Pick<EngineSession, 'playSound'>): string[] {
  const play = vi.mocked(session.playSound)
  const sounds = play.mock.calls.map((c) => c[0] as string)
  play.mockClear()
  return sounds
}

export function fakeSession(): EngineSession {
  return {
    phase: 'world',
    playSound: vi.fn(),
    playerReady: true,
    lobbyStageReady: false,
    signinStageReady: false,
    turnLobbyAvatar: vi.fn(),
    lobbyPage: { open: false, toggle: vi.fn(), travel: vi.fn(() => true) },
    lobbyData: { warm: vi.fn(), communitiesLoaded: true, covered: false },
    queryGifting: vi.fn(async (q) => ({ kind: 'giftingPage' as const, catalog: q.catalog, items: [], total: 0, equipped: [], failed: false, requestId: 0 })),
    homeScene: () => null,
    avatarPreviewRect: null,
    avatarPreviewReady: false,
    passportPreview: { send: vi.fn(), state: null },
    pickDestination: vi.fn(() => true),
    welcome: { terms: false, newProfile: false, pending: false, saving: false, error: null, showLook: vi.fn(), accept: vi.fn(), openLegal: vi.fn(), email: null },
    sceneLoading: null,
    connectivity: { state: null, retry: vi.fn() },
    loadingProgress: 0,
    loadingAdvances: 0,
    travelError: null,
    dismissTravelError: vi.fn(),
    platformBan: { notice: null, travelRefused: false, dismissTravelRefused: vi.fn(), confirmed: false, recheck: vi.fn(async () => undefined) },
    autoGraphics: { notice: null, dismiss: vi.fn() },
    travellingTo: null,
    loadingTips: null,
    fatalError: null,
    reload: vi.fn(),
    dismissFatal: vi.fn(),
    hover: [],
    cursorLocked: false,
    proximity: [],
    chat: { messages: [], send: vi.fn(), playSound: vi.fn(), react: vi.fn(), sendReaction: vi.fn(), onReaction: vi.fn(() => () => undefined), nearby: [], bubbleText: vi.fn(), channel: 'Nearby', select: vi.fn(), conversations: [], openConversation: vi.fn(), closeConversation: vi.fn(), deleteHistory: vi.fn(), communities: [], openCommunity: vi.fn(), closeCommunity: vi.fn(), open: true, toggle: vi.fn(), members: [], speaking: new Set(), mention: vi.fn(), pendingMention: null, consumeMention: vi.fn(), unread: 0, setActive: vi.fn(), nearbyUnread: 0, focusTick: 0, requestFocus: vi.fn() },
    friends: { available: true, list: [], received: [], sent: [], blocked: [], blockedUsers: [], blockedBy: [], loading: false, open: false, toggle: vi.fn(), close: vi.fn(), act: vi.fn(), pending: new Set(), mutuals: {}, loadMutuals: vi.fn(), friendCounts: {}, loadFriendCount: vi.fn() },
    settings: { list: [], open: false, toggle: vi.fn(), openOn: vi.fn(), set: vi.fn(), load: vi.fn(), refresh: vi.fn() },
    bindings: {
      list: [],
      set: vi.fn(),
      reset: vi.fn(),
      capture: vi.fn(() => ({ input: new Promise<string>(() => {}), cancel: vi.fn() }))
    },
    profile: fakeProfileState(),
    notifications: { list: [], unread: 0, open: false, toggle: vi.fn(), markAllRead: vi.fn() },
    runDebugCommand: vi.fn(),
    skybox: { open: false, toggle: vi.fn(), watch: vi.fn(() => () => {}), hours: 10, progressing: true, sceneLocked: false, setHours: vi.fn(), setProgressing: vi.fn() },
    emotes: { list: [], open: false, toggle: vi.fn(), play: vi.fn(), equip: vi.fn() },
    backpack: { list: [], total: 0, loading: false, failed: false, query: vi.fn(), retry: vi.fn(), equipped: [], setColor: vi.fn(), open: false, toggle: vi.fn(), show: vi.fn(), equip: vi.fn(), saveError: null, retrySave: vi.fn(), revertSave: vi.fn(), preview: vi.fn(), focus: vi.fn(), stage: vi.fn(), nametag: vi.fn(), emote: vi.fn(), rotate: vi.fn(), zoom: vi.fn(), scroll: vi.fn(), pan: vi.fn(), outfitsLoaded: true, outfitOperation: null, outfitEquipping: null, forceRender: [], setForceRender: vi.fn(), outfits: [], outfitSlots: 5, warnAboutClearingExtraOutfits: false, saveOutfit: vi.fn(), deleteOutfit: vi.fn(), outfitError: null, dismissOutfitError: vi.fn(), equipOutfit: vi.fn(), previewOutfit: vi.fn(), restoreOutfitPreview: vi.fn(), showOutfits: vi.fn(), outfitHistory: { canUndo: false, canRedo: false, rolling: false }, randomizeOutfit: vi.fn(), undoOutfit: vi.fn(), redoOutfit: vi.fn() },
    communities: { list: [], loaded: true, browse: { search: '', items: [], total: 0, loading: false, loadingMore: false }, loadBrowse: vi.fn(), loadMoreBrowse: vi.fn(), open: false, toggle: vi.fn(), create: vi.fn(), update: vi.fn(), remove: vi.fn(), deleted: null, save: null, clearSave: vi.fn(), placeOptions: null, loadPlaceOptions: vi.fn(), clearPlaceOptions: vi.fn(), removePlace: vi.fn(), memberAction: vi.fn(), join: vi.fn(), requestToJoin: vi.fn(), cancelRequest: vi.fn(), leave: vi.fn(), error: null, notifications: null, loadNotifications: vi.fn(), setNotifications: vi.fn(), members: null, loadMembers: vi.fn(), loadMoreMembers: vi.fn(), detail: null, loadDetail: vi.fn(), cards: {}, fetch: vi.fn(), invites: null, loadInvites: vi.fn(), pendingCount: null, requestsReceived: {}, loadInvitesCount: vi.fn(), manageRequest: vi.fn(), memberSections: {}, cardOpen: vi.fn(), loadMemberSection: vi.fn(), loadMoreMemberSection: vi.fn(), invitable: null, loadInvitable: vi.fn(), invite: vi.fn(), unban: vi.fn(), photos: null, loadMorePhotos: vi.fn(), retryPhotos: vi.fn(), posts: null, loadPosts: vi.fn(), loadMorePosts: vi.fn(), events: null, loadEvents: vi.fn(), loadMoreEvents: vi.fn(), createPost: vi.fn(), deletePost: vi.fn(), likePost: vi.fn() },
    map: { x: 0, y: 0, open: false, toggle: vi.fn(), teleport: vi.fn(() => 'sent' as const), changeRealm: vi.fn(() => 'sent' as const), teleportToPlace: vi.fn(() => 'sent' as const), home: null, canPinHome: true, setHome: vi.fn(), clearHome: vi.fn() },
    minimap: { pose: { current: { x: 0, z: 0, yaw: 0, camYaw: 0 } }, satelliteView: GENESIS_SATELLITE_VIEW, sceneTitle: '', restrictions: [], sceneBan: null, donatePlace: null, linkRealm: null, setConfig: vi.fn(), cameraReady: true, reloadScene: vi.fn() },
    places: { open: false, toggle: vi.fn(), close: vi.fn(), readSigned: vi.fn(async () => null), worldAccess: vi.fn(async () => 'allowed' as const) },
    events: { open: false, toggle: vi.fn(), close: vi.fn(), data: { store: emptyEventsStore(), loadCalendar: vi.fn(), loadDay: vi.fn(), loadLobby: vi.fn(), setAttending: vi.fn(), holdCommunity: vi.fn(), clear: vi.fn(), resetAll: vi.fn() }, memberOf: [] },
    shop: { open: false, toggle: vi.fn() },
    gallery: { open: false, toggle: vi.fn(), fetchPage: vi.fn(async () => ({ ok: true, photos: [], total: 0, max: 0 })), metas: {}, loadPhoto: vi.fn(), loadWearables: vi.fn(async () => []), setPublic: vi.fn(async () => ({ ok: true })), remove: vi.fn(async () => ({ ok: true })) },
    photoMode: { snapshot: null, active: false, capture: null, set: vi.fn(), take: vi.fn() },
    permissions: { pending: [], visit: [], triggered: [], inForce: [], scene: 'bafkscenehash', unseenDenied: 0, markSeen: vi.fn(), rules: null, loadRules: vi.fn(), setRule: vi.fn(), clearRule: vi.fn(), resetDefaults: vi.fn(), resolve: vi.fn() },
    worldPassword: { pending: null, resolve: vi.fn() },
    portables: { list: [], stop: vi.fn(), restart: vi.fn() },
    create: { open: false, toggle: vi.fn(), show: vi.fn() },
    editor: { mode: 'off', setMode: vi.fn() },
    mic: { enabled: false, available: true, sceneBlocked: false, refusals: 0, keyHeld: false, toggle: vi.fn() },
    nearbyMutes: { muted: new Set(), set: vi.fn() },
    voiceChat: {
      // the engine's first snapshot: idle (null would mean a build without voice chat)
      state: { status: 'disconnected', kind: 'none', callId: null, communityId: null, peer: null, connection: 'none', participants: [], micEnabled: false, localSpeaker: false, localRole: 'none', localRequestingToSpeak: false, error: null, errorIsNotice: false, errorSeq: 0 },
      active: [],
      activeLoaded: false,
      scene: null,
      guest: false,
      act: vi.fn()
    },
    nav: vi.fn(),
    openExternalUrl: vi.fn(async () => true),
    fetchSatelliteTile: vi.fn(async () => null),
    setEngineViewport: vi.fn(),
    lobbyStage: { preset: 'halloween-2026', offered: ['game-world', 'halloween-2026', 'holidays-2026'], set: vi.fn() },
    setInteractableArea: vi.fn(),
    logout: vi.fn(),
    menuOpen: false,
    hudHidden: false,
    sceneUiHidden: false,
    closeAllPanels: vi.fn(),
    login: {
      status: 'sign-in-or-guest',
      account: null,
      authenticated: false,
      signedInAs: null,
      busy: false,
      error: null,
      engineReady: true,
      avatarLoaded: true,
      loadProgress: 100,
      loadStep: null,
      startWithAccount: vi.fn(),
      authPending: false,
      authCode: null,
      cancelLogin: vi.fn(),
      cancelSignIn: vi.fn(),
      exploreAsGuest: vi.fn(),
      acceptQueued: false,
      emailAvailable: true,
      sendEmailCode: vi.fn(async () => undefined),
      verifyEmailCode: vi.fn(async () => undefined),
      emailQueued: false,
    }
  }
}
