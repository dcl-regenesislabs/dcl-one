// Top-level session orchestration: login → entering (scene loading) → world.
// Owns the driver and exposes the login flow + scene-loading state + phase.

import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react'
import { clearLogins, getLogin, redirectToAuth, returnedFromAuth, rootAddress, type AuthIdentity, type LoginMethod, type StoredLogin } from '@explorer-core/features/auth/sso'
import { hoverKey, proximityKey } from '@explorer-core/engine/pointerKeys'
import type { LoginDriver, NewAccountPick } from '@explorer-core/engine/driver'
import type { LaunchHostOptions } from '@explorer-core/engine/engineRpc'
import { fetchCrowd, recordVisit } from '@explorer-core/features/lobby/lobbyApi'
import { type GotoTarget, randomParcel, worldOfRealm } from '@explorer-core/features/lobby/goto'
import { answerItemPurchase, type PurchaseSceneItem } from '../itemPurchase/answer'
import type { AutoGraphicsNotice, ItemPurchaseItem, PlatformBanNotice, PortableInfo, PortableState, SatelliteView, SceneBanScope, ShopRefusal, WorldAccessVerdict } from '@explorer-core/engine/generated'
import type { AvatarLook } from '@explorer-core/engine/avatarEquip'
import { PLATFORM_BANNED_REFUSAL, type UiSound, type EngineViewportRegion, type GiftingPageMessage, type GiftingQueryRequest, type PassportPreviewMessage, type PhotoModeSnapshot, type PhotoModeSource, type PreviewFocus, type PreviewNametag, type PreviewStageFraming, type PreviewStageTheme, type SituationalReaction } from '@explorer-core/engine/protocol'
import { clickButton, screenViewed, sessionId, track, trackPreAuth } from '@explorer-core/lib/analytics'
import { listenForShellCommerce, trackShop } from '@explorer-core/features/shop/commerceAnalytics'
import { inWorldShopLine } from '@explorer-core/features/shop/shopApi'
import { useStoredProfile } from '../login/useStoredProfile'
import { walletLoginFailure } from './walletLoginError'
import { inShell, onShellMessage, postToShell } from '@explorer-core/lib/shell'
import { storedLoginType, type LoginType } from '@explorer-core/features/session/sessionAnalytics'
import type { InteractableArea } from '../../lib/hudInset'
import type { FatalError } from '@explorer-core/features/error/fatalError'
import { createLoadingProgress } from '@explorer-core/features/session/loadingProgress'
import { MOCK_HOLD_LOADING_PROGRESS, mockHold } from '@explorer-core/engine/mockBridge'
import { useConnectivity } from './useConnectivity'
import { LOADING_TIPS_FLAG, flaggedTips, type LoadingTipAudiences } from './loadingTips'
import { DEFAULT_REALM, serviceUrl } from '@hud-host'
import { provideHudLogin, provideHudLogout, type HudLoginReply, type HudLoginRequest } from '@explorer-core/lib/hudAutomation'
import { checkRealm, realmCheckMessage } from '@explorer-core/lib/realmCheck'
import { REALM_HELD_PARAM } from '@explorer-core/lib/trustedRealm'
import { entryRealm } from '@hud-host'
import { color3ToHex, hexToColor3 } from '@explorer-core/lib/color'
import { closeTopPopup, dismissToast, hasOpenPopup, showToast, subscribePopups, topPopupOrder } from '../../design'
import { SCENE_BAN_NOTICE, SCENE_BAN_NOTICE_MS, SCENE_BAN_TOAST } from '../minimap/sceneBan'
import { closeDebugPanel, isDebugPanelOpen, requestDebugPanel } from '../debug/useDebugPanel'
import { emitFriendEvent } from '@explorer-core/features/friends/friendEvents'
import { toastFriendOnline } from '../friends/FriendOnlineToasts'
import { toastFriendResult } from '../friends/friendToasts'
import { clearNotificationToasts, queueNotificationToasts } from '../notifications/NotificationToast'
import { clearRewardPopups, queueRewardPopups } from '../rewards/RewardPopup'
import { clearGiftPopups } from '../gifting/GiftReceivedPopup'
import { portableKey, toastPortableChanges } from '../portables/portableToasts'
import { showTextureOptimization } from '../preview/textureOptimizationToast'
import { bootMode, IN_WORLD_SHOP, unattendedRun } from '@hud-host'
import { notificationTimeMs } from '@explorer-core/lib/notificationTime'
import { showHideUiToast, type UiHidden } from '../hideUi/hideUiToast'
import { startBrowserKeyGuard } from '../browserKeys/browserKeyGuard'
import { getBindingsSnapshot, isCancelKey, isEditableTarget, isSliderTarget, keyHintFor, setBindingsSnapshot, useBindingsSnapshot } from '../../lib/bindingLabels'
import { dispatchCancelLayer } from '@explorer-core/lib/cancelLayers'
import { isInputLocked, subscribeInputLock } from '@explorer-core/lib/inputLock'
import { applyProfileEdit } from '@explorer-core/engine/profileEdit'
import { COMMUNITY_DELETED_NOTIFICATIONS, COMMUNITY_REQUEST_NOTIFICATIONS, COMMUNITY_REREAD_NOTIFICATIONS } from '@explorer-core/features/communities/notifications'
import { nextRequestId } from '@explorer-core/engine/requestIds'
import { beginProfileSave, finishProfileSave, profileChanged, profileReadFailed, receiveOwnProfile, receiveProfile, seedProfiles, setOwnProfile, setProfileRequester } from './profileStore'
import { useWindowKeyDown } from '../../lib/useWindowKeyDown'
import { getCursor } from '@explorer-core/features/pointer/cursorStore'
import { openProfileCard } from '../profileCard/ProfileCard'
import { formatConsoleReply, parseChatCommand, resolveGoto, type GotoHere } from '@explorer-core/features/chat/chatCommands'
import { applyLanguageSetting, clearAutoTranslate } from '@explorer-core/features/chat/translation'
import { clearPingMode, sendSoundEnabled, shouldPing } from '../chat/ping'
import { useAskBeforeLeaving } from '../settings/askBeforeLeaving'
import { setSettingsTab } from '../settings/settingsTab'
import { risingIds, rowKeys } from '@explorer-core/features/chat/lineIds'
import { communityChannel, communityIdOf } from '@explorer-core/engine/communityChannel'
import { mentionName, mentionsName } from '@explorer-core/engine/mention'
import { PREF, getPref, setPref } from '@explorer-core/lib/prefs'
import { chosenStagePreset, knownStagePresets } from '@explorer-core/engine/lobbyStage'
import { PARCEL_METERS, isGenesisSatelliteView } from '@explorer-core/features/map/atlas'
import { EDITOR_BUILD } from '@explorer-core/features/editorHost/config'
import { editorEntry } from '@explorer-core/features/editorHost/source'
import { hudActsOn, type EditorHudMode } from '@explorer-core/features/editorHost/hudMode'
import { streamHere } from '../voiceChat/streamHere'
import { receiveMapReply, setMapTransport } from '@explorer-core/features/map/mapApi'
import { nearbyPlayers, travelCount } from '@explorer-core/features/map/mapPeople'
import { mapPins } from '@explorer-core/features/map/mapPins'
import { eventAnalytics } from '../events/eventFormat'
import { useEventsData, type EventsData } from '../events/useEventsData'
import { communityEvents as communityEventsOf } from '../events/eventsStore'
import { donatePlaceOf, donateSceneKey } from '@explorer-core/features/donate/place'
import type { DonatePlace } from '@explorer-core/hostContract'
import type {
  AvatarColorTarget,
  AppNotification,
  BackpackSource,
  BindingEntry,
  ChangeRealmRequest,
  ChatMessage,
  ChatReaction,
  MessageReaction,
  Community,
  DmUserState,
  ActiveCommunityVoiceChat,
  CommunityVoiceUpdateMessage,
  VoiceChatActionWire,
  VoiceChatState,
  CommunityAction,
  CommunityMemberAction,
  CommunityDetailMessage,
  CommunityInvitesMessage,
  CommunityMemberSection,
  CommunityMemberSectionMessage,
  CommunityPost,
  EventData,
  InvitableCommunitiesMessage,
  CommunityChannel,
  CommunityMember,
  Emote,
  BlockedUser,
  Friend,
  FriendAction,
  FriendRequest,
  GalleryMessage,
  GalleryPhoto,
  GalleryPhotoMeta,
  GalleryWriteMessage,
  GalleryWearablesMessage,
  ExternalUrlOpenedMessage,
  PlatformBanCheckedMessage,
  SatelliteTileMessage,
  PlaceMessage,
  WorldAccessMessage,
  FeatureFlagsMessage,
  SignedPlace,
  HoverAction,
  MinimapRotation,
  MinimapStyle,
  NavAction,
  NearbyMember,
  OutfitSlot,
  OutfitsMetadata,
  PageToScene,
  PermissionLevelChoice,
  PermissionRequestMessage,
  PermissionRuleLevel,
  PermissionRulesMessage,
  PermissionRuleValue,
  PermissionUsedMessage,
  WorldPasswordRequestMessage,
  ShopRequestMessage,
  ProximityTip,
  Profile,
  ProfileEdit,
  ProfileSavedMessage,
  CommunitySaveResultMessage,
  CommunityPlaceOptionsMessage,
  UpdateCommunityRequest,
  SceneLoadingState,
  Setting,
  TeleportRequest,
  Wearable
} from '@explorer-core/engine/protocol'

// Set by the wasm via boot.js __setEngineTextFocus (web) / the CEF relay (native): true while
// anything claims the keyboard: an engine-rendered text field (e.g. a scene textinput),
// press-a-key capture, or the HUD's own declared `text` focus. Engine fields live on the
// canvas, so document.activeElement can't see them.
type EngineFocusWindow = Window & { __engineTextFocus?: boolean }
// The page leaves fullscreen on a Cancel that finds the cursor free and nothing the engine sees to
// close (deploy/web/engine/boot.js __bevyExitFullscreen): this tells it the HUD closes something there.
type HudCancelWindow = Window & { __hudTakesCancel?: () => boolean }

// Unity's wording (CommunityCardController *_ERROR_MESSAGE); the raw HTTP error only goes to the log.
// The screen the mock holds (`?mock=1&mockhold=…`): a property of the entry link, read once as the
// module loads, not on every render.
const MOCK_HOLD = mockHold()

const COMMUNITY_ERROR: Record<CommunityAction, string> = {
  join: 'There was an error joining the community. Please try again.',
  requestToJoin: 'There was an error requesting to join community. Please try again.',
  cancelJoinRequest: 'There was an error cancelling join request. Please try again.',
  leave: 'There was an error leaving the community. Please try again.',
  delete: 'There was an error deleting the community. Please try again.',
  removePlace: 'There was an error deleting the community place. Please try again.',
  // the member menu's (MembersListController *_ERROR_TEXT)
  promote: 'There was an error adding moderator to user. Please try again.',
  demote: 'There was an error removing moderator from user. Please try again.',
  transfer: 'There was an error transfering ownership. Please try again.',
  kick: 'There was an error kicking the user. Please try again.',
  ban: 'There was an error banning the user. Please try again.',
  unban: 'There was an error unbanning the user. Please try again.',
  fetch: 'There was an error loading the community. Please try again.',
  // answers to invites and requests
  acceptInvite: 'There was an error accepting community invitation. Please try again.',
  rejectInvite: 'There was an error rejecting community invitation. Please try again.',
  manageRequest: 'There was an error managing the user request. Please try again.',
  // the Announcements tab's
  fetchPosts: 'There was an error fetching the community announcements. Please try again.',
  createPost: 'There was an error creating the community announcement. Please try again.',
  deletePost: 'There was an error deleting the community announcement. Please try again.',
  likePost: 'There was an error sending the like status to the community announcement. Please try again.',
  // the card's Notifications toggle
  checkNotifications: 'There was an error checking the notifications opt-out status. Please try again.',
  subscribeNotifications: 'There was an error subscribing notifications for this community. Please try again.',
  unsubscribeNotifications: 'There was an error unsubscribing notifications for this community. Please try again.'
}

// Every failure is toasted. The read of one community is the exception:
// its card says so in place, where the community would have been. These leave `error` alone too:
// no card waits on them.
const UNRECORDED_COMMUNITY_ACTIONS: ReadonlySet<CommunityAction> = new Set([
  'acceptInvite',
  'rejectInvite',
  'manageRequest',
  'unban',
  'fetchPosts',
  'createPost',
  'deletePost',
  'likePost',
  'checkNotifications',
  'subscribeNotifications',
  'unsubscribeNotifications'
])

// The texts for the Invites & Requests section's reads and the Invite to Community submenu.
export const INVITES_LOAD_ERROR: Record<CommunityInvitesMessage['failed'][number], string> = {
  invites: 'There was an error loading invites. Please try again.',
  requestsReceived: 'There was an error loading requests received. Please try again.',
  requestsSent: 'There was an error loading requests. Please try again.'
}
export const INVITE_SENT = 'Invite to Community Sent'
const INVITE_FAILED = 'Error sending invitation. Please try again.'
const INVITABLE_FAILED = "Error loading 'Invite to Community' menu option. Reopen menu to try again."
// A community member as the profile store keeps them: an unclaimed name with its #tag, as every
// explorer shows it (the card reads a bare name as claimed).
function memberProfiles(members: CommunityMember[]): Parameters<typeof seedProfiles>[0] {
  return members.map((m) => ({ address: m.address, name: m.hasClaimedName === true || m.name.includes('#') ? m.name : `${m.name}#${m.address.slice(-4)}`, picture: m.picture, claimed: m.hasClaimedName, nameColor: m.nameColor }))
}

// The engine's clock starts at 10:00 (crates/visuals/src/day_night.rs start_clock).
// A fallback only: the engine reports the time of day while the menu is open.
const SKYBOX_START_HOURS = 10

const NEARBY_VOICE_RESTRICTION = 'Nearby voice disabled'

// How long after this menu sent a `/time` a report of the time of day may still predate it.
const SKYBOX_SETTLE_MS = 300

// Unity's wording (BackpackEquipStatusController's in-world warning) when a profile deploy fails.
export const SAVE_FAILED_MESSAGE = 'There was an error updating your avatar profile. Please try again.'

export const OUTFIT_FAILED_MESSAGE = {
  save: "Couldn't save this outfit. Try again.",
  delete: "Couldn't delete this outfit. Try again.",
  deleteExtraWithoutName: "Couldn't clear the second row. Check your connection and try deleting from that row again.",
  extraSlotWithoutName: 'Outfits in the second row need a NAME you own. Delete them before changing your other outfits.'
} as const

/** A gift picker page request, without the id the session adds. */
export type GiftingQuery = Omit<GiftingQueryRequest, 'kind' | 'requestId'>

/** A server-side catalog page request (backpack grid). Filters/sort are applied by the catalyst. */
export interface CatalogQuery {
  page: number
  pageSize: number
  category?: string
  search?: string
  orderBy?: 'date' | 'rarity' | 'name'
  direction?: 'asc' | 'desc'
  collectiblesOnly?: boolean
  smartOnly?: boolean
}

export interface BackpackState {
  /** The current catalog page (server-side paginated; drives the grid). */
  list: Wearable[]
  /** Total matching items for the active filters (drives the pager). */
  total: number
  /** True while a catalog page is in flight. */
  loading: boolean
  /** The newest page could not be read, so its empty list says nothing about the inventory. */
  failed: boolean
  /** Request a catalog page (page + filters); the newest response wins (stale ones are dropped). */
  query: (q: CatalogQuery) => void
  /** Ask again for the page last requested. */
  retry: () => void
  equipped: Wearable[]
  /** Asks the engine for the look (equipped, body shape, colours, forced categories) once a session, without opening
   *  the Backpack: what a try-on outside it (the shell's purchase dialog) dresses. */
  loadLook?: () => void
  open: boolean
  toggle: () => void
  /** Opens the Backpack, never a toggle (a purchase's Go to backpack). */
  show: () => void
  /** Put a full equipped set on the Backpack's look (the explicit Equip action); deployed on close. */
  equip: (urns: string[]) => void
  /** The avatar's current body shape urn (items without a representation for it can't render). */
  bodyShape?: string
  /** Why deploying the look failed, or null (until Retry or Revert). */
  saveError: string | null
  /** Deploy the look again now. */
  retrySave: () => void
  /** Drop the look and go back to the last one that deployed. */
  revertSave: () => void
  /** The avatar's skin/hair/eye colors as hex; each present once the bridge has reported it. */
  colors?: { skin?: string; hair?: string; eyes?: string }
  /** Change one color: shown at once, deployed with the look when the Backpack closes. */
  setColor: (target: AvatarColorTarget, hex: string) => void
  /** Preview a set on the avatar without equipping it (selecting); null reverts to the look. */
  preview: (urns: string[] | null) => void
  /** Frame part of the preview avatar (follows the selected category). */
  focus: (focus: PreviewFocus) => void
  /** Where the Shop draws its stage image on screen, for the scene to draw behind the preview avatar, and how its
   *  page draws the avatar (the catalogue's framing, unless given); null gives the preview the Backpack's backdrop
   *  back. */
  stage: (rect: { x: number; y: number; width: number; height: number } | null, framing?: PreviewStageFraming, theme?: PreviewStageTheme) => void
  /** The Shop's nametag over the preview avatar, drawn by the engine; null takes it away. */
  nametag: (nametag: PreviewNametag | null) => void
  /** Play an emote on the preview avatar (again for every call); null stops it. */
  emote: (urn: string | null) => void
  /** Turn the preview avatar by `degrees` about its vertical axis (a drag over it). */
  rotate: (degrees: number) => void
  /** Zoom the preview avatar's camera: `zoom` × the framing in use, PREVIEW_MIN_ZOOM to PREVIEW_MAX_ZOOM, keeping the
   *  height `anchor` (0 top, 1 bottom of the camera's view) where it is (the wheel over it); zoomed out, about the feet. */
  zoom: (zoom: number, anchor: number) => void
  /** The wheel over the Backpack's preview avatar (previewScroll). */
  scroll: (delta: number) => void
  /** The right button's drag over the Backpack's preview avatar (previewPan). */
  pan: (dy: number) => void
  /** Categories shown even though an equipped item hides them. */
  forceRender: string[]
  /** Replace the force-render list (shown at once, deployed with the look on close). */
  setForceRender: (categories: string[]) => void
  /** Saved outfits (Outfits tab), by slot index. */
  outfits: OutfitSlot[]
  /** Number of outfit slots available (5 free + 1 per owned DCL name, capped at 10). */
  outfitSlots: number
  warnAboutClearingExtraOutfits: boolean
  /** The saved outfits have arrived: until then no slot says whether it holds one. */
  outfitsLoaded: boolean
  /** The save or delete asked of the scene and not yet ended; null when none. */
  outfitOperation: OutfitOperation | null
  /** The slot whose outfit is being put on, from the request to its end; null when none. */
  outfitEquipping: number | null
  /** Save the current look into a slot. */
  saveOutfit: (slot: number) => void
  /** Delete a saved outfit slot. */
  deleteOutfit: (slot: number) => void
  /** Why the last outfit save or delete was refused, or null (until the outfits next arrive). */
  outfitError: string | null
  dismissOutfitError: () => void
  /** Equip a saved outfit (applies its body shape, colors and wearables). */
  equipOutfit: (slot: number) => void
  /** Show a saved outfit on the avatar until `restoreOutfitPreview`, unless it is equipped. */
  previewOutfit: (slot: number) => void
  /** Put back the look from before the first outfit preview, unless an outfit was equipped since. */
  restoreOutfitPreview: () => void
  /** Tell the scene whether Saved Outfits are on screen; it pictures outfits without one meanwhile. */
  showOutfits: (shown: boolean) => void
  /** The randomize bar's state for this Backpack session. */
  outfitHistory: OutfitHistory
  /** Put a random look from the owned and base wearables on (keeps body shape and colors). */
  randomizeOutfit: () => void
  /** Go back to the look before the last randomize, undo or redo. */
  undoOutfit: () => void
  /** Go forward to the look the last undo left. */
  redoOutfit: () => void
}

export interface OutfitOperation {
  slot: number
  action: 'save' | 'delete'
}

export interface OutfitHistory {
  canUndo: boolean
  canRedo: boolean
  /** A roll is loading; the bar stays locked until it lands. */
  rolling: boolean
}

const NO_OUTFIT_HISTORY: OutfitHistory = { canUndo: false, canRedo: false, rolling: false }

/** What the create form sends. */
export interface CreateCommunityInput {
  name: string
  description: string
  privacy: 'public' | 'private'
  discoverable: boolean
  /** The picture as a data URL, when one was chosen. */
  thumbnail?: string
  /** The linked places, lands first, then worlds. */
  placeIds: string[]
}

/** What the edit form sends: the community and only the fields that changed. */
export type UpdateCommunityInput = Omit<UpdateCommunityRequest, 'kind'>

/** A community create or update in flight (`saving`) or its outcome (`done`). */
export type CommunitySave = { status: 'saving' } | { status: 'done'; result: CommunitySaveResultMessage }

/** The Communities page's browse grid: the pages read so far for one search. */
export interface CommunityBrowse {
  /** The search the grid shows; '' is every community. */
  search: string
  items: Community[]
  /** How many communities the search has in all (the service's total). */
  total: number
  /** The first page is being read. */
  loading: boolean
  /** A further page is being read. */
  loadingMore: boolean
  /** The first page could not be read: the grid shows no count and no empty state. */
  failed?: boolean
}

/** The toast when a browse page can't be read. */
export const BROWSE_ERROR = 'There was an error loading Communities. Please try again.'

const NO_BROWSE: CommunityBrowse = { search: '', items: [], total: 0, loading: false, loadingMore: false }

/** The open card's Members tab: the pages of members read so far. */
export interface CommunityMembers {
  /** The community they belong to. */
  id: string
  members: CommunityMember[]
  /** Every member the community has (the service's total). */
  total: number
  /** The first page is being read. */
  loading: boolean
  /** A further page is being read. */
  loadingMore: boolean
  /** The first page could not be read: there are no rows to show. */
  failed?: boolean
}

/** One of the open card's Members tab sections: the pages read so far. */
export type CommunityMemberSectionRead = CommunityMemberSectionMessage & {
  /** A further page is being read. */
  loadingMore?: boolean
}

/** A list with a further page added: each row once, by address. */
function withMemberPage<T extends CommunityMember>(prev: readonly T[], page: readonly T[]): T[] {
  const held = new Set(prev.map((m) => m.address.toLowerCase()))
  return [...prev, ...page.filter((m) => !held.has(m.address.toLowerCase()))]
}

/** How many photos the card's Photos tab reads at a time. */
export const COMMUNITY_PHOTOS_PAGE = 15

/** The open card's Photos tab: the public photos taken at the community's places, read so far. */
export interface CommunityPhotos {
  /** The community they belong to. */
  id: string
  photos: GalleryPhoto[]
  /** How many photos the community's places have in all (the service's count). */
  total: number
  /** The first page is being read. */
  loading: boolean
  /** A further page is being read. */
  loadingMore: boolean
  /** Every page is held. */
  done: boolean
  /** The first page could not be read. */
  failed: boolean
  /** A further page could not be read. */
  moreFailed: boolean
}

/** The open card's Announcements tab: the pages read so far, newest first. */
export interface CommunityPosts {
  /** The community they belong to. */
  id: string
  posts: CommunityPost[]
  /** Every announcement the community has (the service's total). */
  total: number
  /** The first page is being read. */
  loading: boolean
  /** A further page is being read. */
  loadingMore: boolean
  /** An announcement is being posted. */
  posting: boolean
  /** How many announcements were posted from this card, so the composer clears after each. */
  posted: number
  /** The announcements whose like or unlike is on its way. */
  liking: readonly string[]
  /** The announcements whose delete is on its way. */
  deleting: readonly string[]
  /** The first page could not be read: the tab shows no empty state. */
  failed?: boolean
}

/** The open card's events: the pages read so far, as the service orders them. The events
 *  themselves are the Events store's, so a reminder set on the card shows wherever else the event
 *  is, and the other way round. */
export interface CommunityEvents {
  /** The community they belong to. */
  id: string
  events: EventData[]
  /** Every event the list has (the service's total). */
  total: number
  /** The first page is being read. */
  loading: boolean
  /** A further page is being read. */
  loadingMore: boolean
  /** The first page could not be read. */
  failed?: boolean
}

type CommunityEventsRead = Omit<CommunityEvents, 'events'> & { /** How many rows the pages read so far held. */ read: number }

export interface CommunitiesState {
  /** My Communities: every community the user is a member of. */
  list: Community[]
  /** `list` has been read for this account. */
  loaded: boolean
  /** The browse grid, a page at a time. */
  browse: CommunityBrowse
  /** Read the grid's first page for a search ('' for every community), replacing the grid. */
  loadBrowse: (search: string) => void
  /** Read the grid's next page, when there is one and no read is running. */
  loadMoreBrowse: () => void
  open: boolean
  toggle: () => void
  /** Create a community (name, description, Public/Private, discoverable, picture as a data URL).
   *  Its outcome arrives in `save`. */
  create: (input: CreateCommunityInput) => void
  /** Delete a community the user owns. On success its id arrives in `deleted`. */
  remove: (id: string) => void
  /** The last community deleted, so its card closes. */
  deleted: string | null
  /** Save an edit (only the changed fields). Its outcome arrives in `save`. */
  update: (input: UpdateCommunityInput) => void
  /** The create or update in flight, or how the last one ended, for the form. */
  save: CommunitySave | null
  /** Forget the last outcome (the form closed or is being edited again). */
  clearSave: () => void
  /** The form's places: the user's own (the picker) and, when editing, the community's linked
   *  ones. Null until they arrive. */
  placeOptions: CommunityPlaceOptionsMessage | null
  /** Read the form's places; `communityId` when editing. */
  loadPlaceOptions: (communityId?: string) => void
  /** Forget them (the form closed). */
  clearPlaceOptions: () => void
  /** Unlink a place from a community (the card's delete). A failure arrives in `error`. */
  removePlace: (id: string, placeId: string) => void
  /** An owner's or moderator's action on a member, from the card's member menu. The card's
   *  members are read again after it; a failure arrives in `error`. */
  memberAction: (id: string, address: string, action: CommunityMemberAction) => void
  join: (id: string) => void
  /** Ask to join a private community. */
  requestToJoin: (id: string) => void
  cancelRequest: (id: string, requestId: string) => void
  leave: (id: string) => void
  /** The last community action the social-api rejected, for that community's modal: a failed
   *  read of the community is shown there, any other was toasted and only releases its buttons. */
  error: { id: string; message: string; action: CommunityAction } | null
  /** Whether the user receives the open card's community's notifications: null until asked for,
   *  `subscribed` null until answered, `busy` while a switch runs. */
  notifications: { id: string; subscribed: boolean | null; busy: boolean } | null
  /** Read it (a member's card opening). */
  loadNotifications: (id: string) => void
  /** Receive a community's notifications or stop. The value shows at once; a failure is toasted
   *  and puts the old one back. */
  setNotifications: (id: string, subscribed: boolean) => void
  /** The open card's members, a page at a time. */
  members: CommunityMembers | null
  /** Read the first page of a community's members (its card opening). */
  loadMembers: (id: string) => void
  /** Read the next page of them, if there is one and none is on its way. */
  loadMoreMembers: () => void
  /** Per-community detail (places/events/photos) for the open modal. */
  detail: CommunityDetailMessage | null
  /** Request a community's detail (call when its modal opens). */
  loadDetail: (id: string) => void
  /** Communities fetched one at a time for a card opened from outside the browse list (the
   *  chat's View Community), by id; the browse list is left to the Communities page. */
  cards: Readonly<Record<string, Community>>
  /** Fetch one community into `cards`. */
  fetch: (id: string) => void
  /** The browser's Invites & Requests section: null until read. */
  invites: CommunityInvitesMessage | null
  /** Read the Invites & Requests section (and its counter) again. */
  loadInvites: () => void
  /** How many invites and requests received wait on the user, for the sidebar's counter; null
   *  until read. */
  pendingCount: number | null
  /** The join requests each private community the user owns or moderates received, by community
   *  id, for its My Communities row; read with the counter and the Invites & Requests section. */
  requestsReceived: Readonly<Record<string, number>>
  /** Read the counter alone (the Communities page opening). */
  loadInvitesCount: () => void
  /** Accept, reject or cancel an invite or a join request. `address` names the member when an
   *  owner or moderator answers their request or cancels their invite; without it the request is
   *  the user's own invite. A failure is toasted. */
  manageRequest: (id: string, requestId: string, intention: 'accepted' | 'rejected' | 'cancelled', address?: string) => void
  /** The open card's Members tab sections (Banned, Requests, Invites), as last read. */
  memberSections: Partial<Record<CommunityMemberSection, CommunityMemberSectionRead>>
  /** The card for a community opened or closed (null), so a failure on it shows on the card. */
  cardOpen: (id: string | null) => void
  /** Read the first page of one of the open card's Members tab sections. */
  loadMemberSection: (id: string, section: CommunityMemberSection) => void
  /** Read the next page of one, if there is one and none is on its way. */
  loadMoreMemberSection: (id: string, section: CommunityMemberSection) => void
  /** The communities the user may invite the person last asked about to, or null until read. */
  invitable: InvitableCommunitiesMessage | null
  /** Read the communities the user may invite someone to (the Invite to Community submenu). */
  loadInvitable: (address: string) => void
  /** Invite someone to a community; its outcome is toasted. */
  invite: (id: string, address: string) => void
  /** Lift a member's ban (the card's Banned section); the section is read again after it. */
  unban: (id: string, address: string) => void
  /** The open card's photos, null until the card's places are read (they say where to look). */
  photos: CommunityPhotos | null
  /** Read the next page of photos, when the grid's end comes into view or the viewer nears it. */
  loadMorePhotos: () => void
  /** Read the photos again from the first page (after a failed read). */
  retryPhotos: () => void
  /** The open card's announcements, null until its first page is asked for. */
  posts: CommunityPosts | null
  /** Read a community's first page of announcements (the card opening). */
  loadPosts: (id: string) => void
  /** Read the next page, when the list's end comes into view. */
  loadMorePosts: () => void
  /** Post an announcement (owners and moderators). */
  createPost: (id: string, content: string) => void
  /** Delete an announcement (the owner any, an author their own). */
  deletePost: (id: string, postId: string) => void
  /** The open card's events, null until its first page is asked for. */
  events: CommunityEvents | null
  /** Read a community's first page of events (the card opening). */
  loadEvents: (id: string) => void
  /** Read the next page, when the list's end comes into view. */
  loadMoreEvents: () => void
  /** Like or unlike an announcement; one request at a time for each. */
  likePost: (id: string, postId: string, like: boolean) => void
}

/** What a travel asked from a menu page came to. `sent`: an ordinary travel, and the page that asked
 *  closes itself. `lobby`: the startup lobby's pick, which already closed every page. `refused`: the
 *  lobby is not taking picks yet (sign-in still running); nothing happened, the page stays, and a
 *  toast says why. */
export type TravelOutcome = 'sent' | 'lobby' | 'refused'

export interface MapState {
  /** Local player's current parcel. */
  x: number
  y: number
  open: boolean
  toggle: () => void
  teleport: (x: number, y: number) => TravelOutcome
  /** Teleport to a Genesis City place: from outside Genesis the parcel carries the Genesis realm,
   *  so the engine changes realm first. In Genesis already it is a plain teleport — a realm-carrying
   *  teleport is a full realm reconnect, like changeRealm, even to the realm the player is in. */
  teleportToPlace: (x: number, y: number) => TravelOutcome
  /** Travel to a world/realm by name (e.g. `boedo.dcl.eth`). */
  changeRealm: (realm: string) => TravelOutcome
  /** The account's home: its realm (null for the default one) and parcel, or with `pinned` false where an
   *  account with no home starts; the engine's answer, else the boot copy. */
  home: { realm: string | null; parcel: string; pinned: boolean } | null
  /** False for a guest with no account: the engine keeps no home for it. */
  canPinHome: boolean
  /** Make a parcel of `realm` home; shown at once, then confirmed by the engine. */
  setHome: (realm: string, parcel: { x: number; y: number }) => void
  clearHome: () => void
}

/** Live player pose for the minimap: position in world metres, yaws in degrees. */
export interface PlayerPose {
  x: number
  z: number
  /** Avatar heading — drives the map arrow. */
  yaw: number
  /** Camera heading — drives the "rotate with camera" mode. */
  camYaw: number
}

export interface MinimapState {
  /** The pose stream, arriving ~20/s. Deliberately a ref rather than state: the minimap
   *  animates it from a RAF loop, and routing 20 updates/s through React state would
   *  re-render the whole HUD tree for a transform the DOM can apply directly. */
  pose: { current: PlayerPose }
  /** The satellite map the realm advertises, null when it has none. Only Genesis City
   *  advertises GENESIS_SATELLITE_VIEW; anywhere else (Worlds, local scenes) the minimap forces
   *  the engine-rendered Camera style and hides the style picker. */
  satelliteView: SatelliteView | null
  /** Title of the scene the player is standing in, for the header. Empty on an undeployed
   *  parcel (the header falls back to "Empty parcel"). Updates as the player crosses into
   *  another scene — unlike the entry overlay's title, which never does. */
  sceneTitle: string
  /** What the scene the player is standing in turns off, for the header's restrictions list. */
  restrictions: string[]
  /** The ban that refuses the player the scene they stand in (the engine's scene admission), for the
   *  header's mark; null while admitted, and for a platform ban, which has its own notice. */
  sceneBan: SceneBanScope | null
  /** The place the player stands in, as Donate names it (a Genesis City parcel or a World); null in a preview,
   *  a local realm or between scenes. */
  donatePlace: DonatePlace | null
  /** The realm the player is in, as the place's link names it: a World's name, `DEFAULT_REALM` in Genesis City;
   *  null in a preview or a local realm. Unlike `donatePlace`, a parcel with no scene has one. */
  linkRealm: string | null
  /** Relay the current style/rotation/zoom to the scene. Only the Camera style needs the
   *  engine; on the DOM styles the scene disposes its TextureCamera. */
  setConfig: (config: { style: MinimapStyle; rotation: MinimapRotation; visibleMeters: number }) => void
  /** The engine is drawing the Camera style's view. Until then the map stays covered: its hole would
   *  show the player's own view. */
  cameraReady: boolean
  /** Reload the scene the player stands in, as the `/reload` chat command does. */
  reloadScene: () => void
}

// Places browses the places API over HTTP (no bridge data) — it only needs open/close.
export interface PlacesState {
  open: boolean
  toggle: (source?: EventsOpenSource) => void
  close: () => void
  /** One place read signed, with the player's own votes; null when the read failed. */
  readSigned: (id: string) => Promise<SignedPlace | null>
  /** Whether the player may enter a world, by the engine's entry check; `failed` when it could
   *  not tell in time, and the world decides on arrival. */
  worldAccess: (world: string) => Promise<WorldAccessVerdict>
}

/** What opened the Events page: its key, the menu's top bar, or the sidebar. */
export type EventsOpenSource = 'shortcut' | 'start_menu' | 'sidebar'

export interface EventCommunity {
  id: string
  name: string
  thumbnail: string
}

// Events reads the events service through the bridge, signed, so each event carries the user's
// reminder.
export interface EventsState {
  open: boolean
  toggle: (source?: EventsOpenSource) => void
  close: () => void
  data: EventsData
  memberOf: EventCommunity[]
}

// The Shop browses the public marketplace catalog over HTTP, like Places and Events.
type ShopOpenSource = 'start_menu' | 'lobby'

export interface ShopState {
  open: boolean
  toggle: (source?: ShopOpenSource) => void
  /** The section a scene asked to open the Shop on (`openExplorerUi`), while the Shop it opened
   *  is up; null once it closes. Absent where no scene request reaches the Shop. */
  request?: ShopRequestMessage | null
  /** The item another HUD surface asked to open the Shop on (a passport card), while the Shop it
   *  opened is up; null once it closes. A new object per ask, so the same item asked again is a new ask. */
  item?: { urn: string; kind: ShopItemKind } | null
  /** Opens the Shop on an item (a collections-v2 item urn) of `kind`: its panel beside Wearables or Emotes, the
   *  item tried on. Absent where this host has no in-world Shop. */
  openItem?: (urn: string, kind: ShopItemKind) => void
  /** Opens the host's purchase confirmation for one unit of an item (a collections-v2 item urn) over the HUD, no
   *  Shop opening, and resolves with how the opening went; `unavailable` for any other urn. `input` is how BUY was
   *  pressed; `onBackpack` runs on the purchase's Go to backpack while `signal` (the asking surface's life) lasts.
   *  Absent where this host cannot buy there. */
  buyItem?: (urn: string, input?: 'pointer' | 'keyboard', onBackpack?: () => void, signal?: AbortSignal) => Promise<ItemPurchaseOpening>
}

/** Which of the Shop's catalogues an item is in. */
export type ShopItemKind = 'wearable' | 'emote'
/** How opening a purchase over the HUD went: open (`opened`), another purchase holds the dialog or an earlier one holding
 *  the item is still settling, shown again (`busy`), or the host would not open it (`unavailable`). `onBackpack` runs on
 *  the Go to backpack of the operation opened, or of the earlier one shown again: for a checkout of several parts, the
 *  part holding the item, whose Go to backpack is the checkout's, said on its last part and naming every part. */
export type ItemPurchaseOpening = 'opened' | 'busy' | 'unavailable'
/** Opens the host's purchase confirmation for one collection item over the HUD; `onBackpack` runs on its Go to backpack
 *  until the purchase ends without one or `signal` aborts. */
export type OpenItemPurchase = (item: ItemPurchaseItem, input?: 'pointer' | 'keyboard', onBackpack?: () => void, signal?: AbortSignal) => Promise<ItemPurchaseOpening>

// Unity's minimap Night/Day footer: time of day, driven through the engine's `/time <hours> 0` and
// `/time --day-cycle`.
/** The minimap's Night/Day footer: the time of day, and the Auto switch and slider it opens. */
export interface SkyboxState {
  /** The footer's switch and slider are shown. */
  open: boolean
  /** Show or hide them, leaving every panel as it is: they belong to the minimap. */
  toggle: () => void
  /** Ask the engine for the time of day while the footer shows it; returns the way to stop. */
  watch: () => () => void
  /** Hour of day shown on the slider, 0–24. */
  hours: number
  /** The sky follows the engine's day cycle; the slider is locked while on. Turning it on puts the
   *  sky back at the time the cycle has reached, not at the hour the slider was left on. */
  progressing: boolean
  /** The scene the player stands in holds the time of day: the menu shows it and changes nothing. */
  sceneLocked: boolean
  setHours: (hours: number) => void
  setProgressing: (on: boolean) => void
}

/** Photo mode: the camera reel's in-world camera, owned by the engine (see the photoMode stream). */
export interface PhotoModeState {
  /** The engine's last report; `null` before the stream connects. */
  snapshot: PhotoModeSnapshot | null
  active: boolean
  /** The last photo taken, for the capture effect: the snapshot's `captured` pulse lasts one
   *  engine frame and the next report can overtake it before React renders. */
  capture: { seq: number; preview: string } | null
  /** Open or close photo mode (`/photo_mode`); `source` is for analytics only. */
  set: (enable: boolean, source: PhotoModeSource) => void
  /** Take a photo (`/take_photo`). */
  take: () => void
}

export interface LobbyDataState {
  /** Prefetches the events and communities the lobby's widgets list; the events land in
   *  `events.data`'s lobby query. */
  warm: () => void
  /** True once this account's list answered; false again after sign-out. */
  communitiesLoaded: boolean
  /** A page or panel is open over the lobby. */
  covered: boolean
}

/** One page of a camera reel, newest first. `total` is how many photos the reel holds in all, `max`
 *  the owner's storage limit. `received` counts the images the service sent, url-less ones included
 *  (`photos.length` when absent). */
export interface ReelPage {
  ok: boolean
  photos: GalleryPhoto[]
  total: number
  max: number
  received?: number
}

/** The outcome of a camera-reel write; a delete also reports the storage usage that follows it. */
export interface ReelWrite {
  ok: boolean
  current?: number
  max?: number
}

export interface GalleryState {
  open: boolean
  toggle: () => void
  /** One page of the local player's own reel (signed, so private photos are included). */
  fetchPage: (offset: number, limit: number) => Promise<ReelPage>
  /** Per-photo metadata cache (place + people), filled lazily when a detail view opens. */
  metas: Record<string, GalleryPhotoMeta | null | undefined>
  /** Fetch one photo's full metadata (populates `metas`). */
  loadPhoto: (id: string) => void
  /** Resolve the wearables a person in a photo had on (urns from its metadata); null on failure. */
  loadWearables: (urns: string[]) => Promise<Wearable[] | null>
  setPublic: (id: string, isPublic: boolean) => Promise<ReelWrite>
  remove: (id: string) => Promise<ReelWrite>
}

export interface EmotesState {
  list: Emote[]
  open: boolean
  toggle: () => void
  play: (urn: string) => void
  /** Assign an owned emote to a wheel slot (0–9); urn:'' clears the slot. */
  equip: (slot: number, urn: string) => void
}

export interface NotificationsState {
  list: AppNotification[]
  unread: number
  open: boolean
  toggle: () => void
  markAllRead: () => void
}

export interface SettingsState {
  list: Setting[]
  open: boolean
  toggle: () => void
  /** Open the page on a tab (a category such as 'Performance'); one already open only changes tab. */
  openOn: (tab: string) => void
  set: (name: string, value: number) => void
  /** Fetch the settings without opening the page (once per session). */
  load: () => void
  /** Re-read the settings without opening the page. */
  refresh: () => void
}

export interface BindingsState {
  /** The engine's binding table (empty until the first `bindings` message lands). */
  list: BindingEntry[]
  /** Whole-table replace: pass the full edited table (see SetBindingsRequest). */
  set: (bindings: BindingEntry[]) => void
  /** Reset the whole table to engine defaults. */
  reset: () => void
  /** Press-a-key capture. `input` resolves with the InputIdentifier string; `cancel` abandons
   *  the capture (the engine still resolves it on the next input, but the result is dropped). */
  capture: () => { input: Promise<string>; cancel: () => void }
}

export interface ProfileState {
  data: Profile | null
  open: boolean
  toggle: () => void
  /** Claimed (NFT) names this account owns — the display-name picker's options. */
  ownedNames: string[]
  /** A save is in flight: the engine acks it only once the new profile version has deployed. */
  saving: boolean
  /** Why the last save failed, or null. */
  saveError: string | null
  /** Apply a partial edit to your own profile. Omitted fields are left alone. */
  save: (edit: ProfileEdit) => void
  /** Deploy a claimed name's colour without the edit form: a failure reverts it with no error. */
  saveNameColor: (color: NonNullable<ProfileEdit['nameColor']>) => void
  requestOwnedNames: () => void
  dismissSaveError: () => void
}

export interface FriendsState {
  /** false for guests / before the relationship snapshot is seeded. */
  available: boolean
  list: Friend[]
  received: FriendRequest[]
  sent: FriendRequest[]
  blocked: string[]
  /** The blocked accounts with their profiles (display); `blocked` stays the address set. */
  blockedUsers: BlockedUser[]
  /** Lowercased addresses of users who have blocked the local user. */
  blockedBy: string[]
  /** Signed in, social service still starting. */
  loading: boolean
  open: boolean
  toggle: () => void
  /** Close the panel alone, leaving the chat and the other panels as they are (an outside press). */
  close: () => void
  /* TODO: split domain data (queries) from commands — act/toggle don't belong in "State".
   Expose commands as an imperative service/context (like the popup service), not prop-drilled. (#18) */
  /** accept/reject/cancel/delete/block/unblock a user (guest-disabled in-engine). */
  act: (op: FriendAction, address: string, message?: string) => void
  /** In-flight actions as `op:address` (lowercase). */
  pending: ReadonlySet<string>
  /** Mutual friends by lowercase address, filled by loadMutuals. */
  mutuals: Record<string, MutualFriend[]>
  loadMutuals: (address: string) => void
  /** Friend counts by lowercase address, filled by loadFriendCount; absent while the service has not told. */
  friendCounts: Record<string, number>
  loadFriendCount: (address: string) => void
}

export interface MutualFriend {
  address: string
  name: string
  picture?: string
}

/** The stored rules for the scene the player stands in: its hash, the realm url they were read
 *  under (what a rule row's subject carries), and the rules at each level. */
export type PermissionRules = Omit<PermissionRulesMessage, 'kind'>

/** A "This visit" answer the player gave for `ty` in `scene` (a prompt, or the review). */
export type VisitAnswer = Omit<PermissionUsedMessage, 'kind'>

/** The engine's latest outcome for a permission the scene used this visit. */
export interface TriggeredPermission {
  ty: string
  allowed: boolean
}

/** What the review dialog is about: a visit answer ('visit') or a stored rule at its level; `value`
 *  what the answer or the rule says. */
export interface PermissionSubject {
  ty: string
  sceneName: string
  scene: string
  realm: string
  scope: 'visit' | 'scene' | 'realm' | 'global'
  value: PermissionRuleValue
}

export interface PermissionsState {
  /** Outstanding scene permission prompts, oldest first (the HUD shows one at a time). A request
   *  the player already answered for 'visit' (same scene + type) is answered again without
   *  being queued, until the player leaves the scene or reloads it. */
  pending: PermissionRequestMessage[]
  /** The player's "This visit" answers for the scene they stand in, in order. A scene's answers
   *  are forgotten when the player leaves it or reloads it. */
  visit: VisitAnswer[]
  /** Permissions the scene used this visit, by type, with the engine's latest outcome. The list
   *  highlights the row that decided each: a visit answer, or the stored rule in force. */
  triggered: TriggeredPermission[]
  /** The permission types whose effect acts on the player now in the scene they stand in, such as
   *  a camera the scene holds: the list's "In force now" rows. */
  inForce: string[]
  /** The hash of the scene the player stands in, which the lists above are for. */
  scene: string | undefined
  /** Refusals the player did not click themselves — the HUD answering from a visit deny, or a stored
   *  rule — by type, that the player has not opened the list for yet: the rail badge. */
  unseenDenied: number
  /** The list was opened: the badge clears until the next refused use. */
  markSeen: () => void
  /** The stored rules for the current scene, the realm and global, once `loadRules` answered. */
  rules: PermissionRules | null
  /** Ask the engine for the stored rules (the list is open). */
  loadRules: () => void
  /** Rewrite the rule for one permission and drop its uses from `used` — the next use reports the
   *  new outcome. 'visit' forgets the engine's stored rule and answers here from now on. */
  setRule: (subject: PermissionSubject, allow: boolean, level: PermissionRuleLevel) => void
  /** Clear one stored rule (the subject's level) and this visit's answer for the type. */
  clearRule: (subject: PermissionSubject) => void
  /** Forget every stored answer at every level, and this visit's: scenes ask again. */
  resetDefaults: () => void
  /** Allow/deny the request `id` at the chosen scope, then drop it from the queue. */
  resolve: (id: number, allow: boolean, level: PermissionLevelChoice) => void
}

export interface WorldPasswordState {
  /** The engine's open password prompt for the world being travelled to, if any. */
  pending: WorldPasswordRequestMessage | null
  /** Answer the prompt: the password, or null to give up (the travel is refused). */
  resolve: (password: string | null) => void
}

/** What a host gives the session that its `@hud-host` module cannot (it would load HUD code with it). */
export interface SessionHost {
  /** Opens the host's purchase confirmation for an item a scene asked to sell. Absent where the
   *  host cannot buy: such a request is answered `unavailable`. */
  purchaseSceneItem?: PurchaseSceneItem
  /** Opens the same confirmation for an item a HUD surface sells (the passport's BUY). Absent where the host cannot
   *  buy there. */
  openItemPurchase?: OpenItemPurchase
}

export interface PortablesState {
  /** The portables the engine lists, tagged by kind: never the HUD's own scene or a startup portable. */
  list: PortableInfo[]
  /** Stop a listed portable by its scene hash (`/stop_portable`). */
  stop: (hash: string) => void
  /** Start a stopped smart wearable again (`/smart_wearable restart`). */
  restart: (urn: string) => void
}

export type ChatLine = ChatMessage & {
  id: number
  ts: number
  /** In the order each emoji was first used. */
  reactions?: MessageReaction[]
}

/** `reactions` with one wallet's reaction added or removed. */
export function applyReaction(reactions: MessageReaction[], reaction: Pick<ChatReaction, 'emoji' | 'from' | 'remove'>): MessageReaction[] {
  const from = reaction.from.toLowerCase()
  const i = reactions.findIndex((r) => r.emoji === reaction.emoji)
  if (reaction.remove) {
    if (i < 0 || !reactions[i].from.includes(from)) return reactions
    const rest = reactions[i].from.filter((f) => f !== from)
    return rest.length > 0 ? reactions.map((r, j) => (j === i ? { ...r, from: rest } : r)) : reactions.filter((_, j) => j !== i)
  }
  if (i < 0) return [...reactions, { emoji: reaction.emoji, from: [from] }]
  if (reactions[i].from.includes(from)) return reactions
  return reactions.map((r, j) => (j === i ? { ...r, from: [...r.from, from] } : r))
}

/** An open DM tab. Tabs are HUD state only: nothing opens on boot, a tab appears when a DM
 *  arrives or is sent, or from Message on a profile, and closing it is local. */
export interface Conversation {
  /** Partner wallet, lowercase. */
  address: string
  /** DMs received on this tab while it was not the one shown (or chat was closed). */
  unread: number
  /** From the engine's per-tab state stream; null until the first report. */
  state: DmUserState | null
  online: boolean
}

/** An open community chat: a community the local user is a member of whose chat they have not
 *  closed. Its lines are the engine's stored history, read like a DM's. */
export interface CommunityConversation {
  id: string
  /** The channel: `community:<id>`. */
  key: string
  name: string
  thumbnail: string
  /** 'owner' | 'moderator' | 'member' */
  role: string
  /** Lines received while the tab was not the one shown (or chat was closed). */
  unread: number
  /** One of the unread lines @-mentions the local user; cleared with `unread`. */
  mention: boolean
  /** The members online now, once asked for (when the tab is first shown); null until then. */
  members: CommunityMember[] | null
  /** How many of `members` count: not the local user, not anyone blocked either way. */
  online: number
  /** Community chat's state from the engine while this tab is shown (the private chat room, and
   *  the server's message router in it); null until the first report. */
  state: DmUserState | null
}

/** A chat line's tab: 'Nearby', the partner wallet in lowercase, or `community:<id>`. */
export function channelKey(channel: string): string {
  return channel === 'Nearby' ? channel : channel.toLowerCase()
}

/** A DM rides a wallet-named channel; anything else (Nearby, System) belongs to the Nearby list. */
export function isDmChannel(channel: string): boolean {
  return /^0x[0-9a-f]{40}$/i.test(channel)
}

function communityConversation(c: CommunityChannel): CommunityConversation {
  return { id: c.id, key: communityChannel(c.id), name: c.name, thumbnail: c.thumbnail, role: c.role, unread: 0, mention: false, members: null, online: 0, state: null }
}

/** One row per member, the last word on each address winning. */
function dedupeMembers(members: CommunityMember[]): CommunityMember[] {
  const byAddress = new Map(members.map((m) => [m.address.toLowerCase(), m]))
  return [...byAddress.values()]
}

/** A list of community ids kept per account under one pref key for every account: the chats an
 *  account closed, and the communities it had chats for. */
function readAccountList(key: string, account: string): string[] {
  try {
    const parsed: unknown = JSON.parse(getPref(key) ?? '{}')
    const list = parsed != null && typeof parsed === 'object' ? (parsed as Record<string, unknown>)[account] : undefined
    return Array.isArray(list) ? list.filter((id): id is string => typeof id === 'string') : []
  } catch {
    return []
  }
}
function writeAccountList(key: string, account: string, ids: string[]): void {
  let all: Record<string, unknown> = {}
  try {
    const parsed: unknown = JSON.parse(getPref(key) ?? '{}')
    if (parsed != null && typeof parsed === 'object') all = parsed as Record<string, unknown>
  } catch {}
  setPref(key, JSON.stringify({ ...all, [account]: ids }))
}

export interface ChatState {
  /** The lines of the channel shown (`channel`). */
  messages: ChatLine[]
  /** Sends to the channel shown: Nearby, or the open DM. */
  send: (text: string) => void
  /** Plays one of the chat's interface sounds (typing, emoji, buttons). */
  playSound: (sound: UiSound) => void
  /** Adds or removes the local user's reaction to a message on the channel shown. */
  react: (messageId: string, emoji: string, remove: boolean, participated?: boolean) => void
  /** Reacts with an emoji, shown over the local user's avatar. An emoji the wire does not carry does nothing. */
  sendReaction: (emoji: string) => void
  /** Hears each situational reaction as it plays, the local user's included, until the returned
   *  function is called. None arrive while the "Chat Reactions" setting is off. */
  onReaction: (listener: (reaction: SituationalReaction) => void) => () => void
  /** The Nearby lines, whichever channel is shown. */
  nearby: ChatLine[]
  /** Redraws the bubble over a Nearby sender's head with other words, while it is still that message's. */
  bubbleText: (sender: string, messageId: string, message: string) => void
  /** 'Nearby' or a partner wallet (lowercase). */
  channel: string
  select: (channel: string) => void
  /** Open DM tabs, in the order they appeared. */
  conversations: Conversation[]
  /** Show a DM tab for `address` (adding it if needed), select it, and open chat. */
  openConversation: (address: string) => void
  /** Drop a DM tab; its history stays stored. */
  closeConversation: (address: string) => void
  /** Delete the stored history of a conversation (a partner or `community:<id>`) and clear its lines. */
  deleteHistory: (address: string) => void
  /** The community chats open, most recently active first. */
  communities: CommunityConversation[]
  /** Show a community's chat (reopening it if closed), select it, and open chat. */
  openCommunity: (community: CommunityChannel) => void
  /** Hide a community's chat until it is opened again; its history stays stored. */
  closeCommunity: (id: string) => void
  /** Visibility, toggled by the React sidebar chat icon. */
  open: boolean
  toggle: () => void
  /** Nearby players (drives the "Nearby · N" header + members list). */
  members: NearbyMember[]
  /** Lowercased addresses talking in voice chat right now (engine voice stream). */
  speaking: ReadonlySet<string>
  /** Open chat and queue an @name mention into the draft (from a profile card's "Mention"). */
  mention: (name: string) => void
  /** A queued @name waiting to be dropped into the chat draft (consumed by Chat), or null. */
  pendingMention: string | null
  /** Clear the queued mention once Chat has inserted it. */
  consumeMention: () => void
  /** Lines that landed where they could not be seen: with the chat closed, or open but idle on
   *  another channel (the rail and its counts are hidden while idle). Reset when the chat opens or
   *  becomes active. Drives the sidebar badge. */
  unread: number
  /** The panel reports whether it is active (hovered or focused, chrome shown). */
  setActive: (active: boolean) => void
  /** Nearby lines that landed while Nearby was not on screen (chat closed or a DM tab shown);
   *  reset when it is. Drives the badge on the rail's Nearby tab. */
  nearbyUnread: number
  /** Bumped on every engine "focus chat" request (Enter, even while idle-open) — Chat watches
   *  this to (re)focus the input beyond the open-transition case. */
  focusTick: number
  /** Open + (re)focus chat. Driven by the bridge's focusChat relay of the engine's Chat
   *  action (Enter), which fires regardless of where DOM focus sits. */
  requestFocus: () => void
}

const MAX_CHAT_LINES = 200
/** What a /goto is told when another travel took its place. */
const GOTO_CANCELED = '🔴 Error: The operation was canceled!'
/** The notifications list keeps at most this many, the size of the bridge's full fetch. */
export const NOTIFICATIONS_KEPT = 50
// The least time between two plays of one repeating sound, an incoming line's, the chat input's, a
// search field's, a slider's step or a friend coming online: lines of a conversation, typed
// characters and steps of a drag each sound, and a flood of lines, a held key, a fast drag or
// several friends arriving together does not restart the clip faster than it can be heard.
const SOUND_FLOOR_MS = 100
/** The sounds the page plays that repeat faster than they can be heard. A control's highlight is
 *  not one: the pointer crossing a row of buttons sounds each of them. The sounds the session
 *  plays itself (an incoming line, a friend coming online) are floored where it plays them. */
const REPEATING_SOUNDS: ReadonlySet<UiSound> = new Set(['chatInput', 'searchInput', 'sliderStep'])

/** Whether `sound` is past the floor since its last play in `playedAt`; a play that is due is noted. */
function soundDue(playedAt: Map<UiSound, number>, sound: UiSound): boolean {
  const now = Date.now()
  if (now - (playedAt.get(sound) ?? -Infinity) < SOUND_FLOOR_MS) return false
  playedAt.set(sound, now)
  return true
}

// Render-settle: after a scene first reports loaded, hold the loader at least this long for the
// engine to render the first frame (so the world isn't revealed as black models), and at most this
// long so a stuck/absent render probe never traps the loader. The cap is deliberately short: the
// `renderBusy` probe is best-effort (the engine build may not even expose `#shader-compiling`), so a
// long cap turned a missed probe into a multi-second frozen-looking hold with the engine idle.
const MIN_REVEAL_MS = 300
const MAX_REVEAL_MS = 1500
// While loading, the engine streams scenes and `visible` can briefly drop between one finishing
// and the next starting. Revealing the world in that gap flashes the HUD (chat + sidebar) in and
// out, so we only drop the loader once loading has been stably clear for this long.
const REVEAL_DEBOUNCE_MS = 600
// The longest the Backpack's preview stays shut waiting for the engine's avatarPreviewReady: a bridge
// that never sends it must not hide the preview for good.
const AVATAR_PREVIEW_READY_TIMEOUT_MS = 3000
// Likewise the minimap's Camera style, waiting for minimapReady.
const MINIMAP_CAMERA_READY_TIMEOUT_MS = 3000

/** A timeout started and cleared at will, and cleared on unmount. */
function useFallbackTimer(ms: number): { start: (fire: () => void) => void; clear: () => void } {
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null)
  const control = useMemo(() => {
    const clear = (): void => {
      if (timer.current != null) clearTimeout(timer.current)
      timer.current = null
    }
    const start = (fire: () => void): void => {
      clear()
      timer.current = setTimeout(() => {
        timer.current = null
        fire()
      }, ms)
    }
    return { start, clear }
  }, [ms])
  useEffect(() => control.clear, [control])
  return control
}

// how long, back from the auth site, the stored sign-in waits for the catalyst to have the profile
// How long Verifying waits for a sign-in before giving up.
const VERIFY_TIMEOUT_MS = 15_000
// The longest Verifying waits for the bridge scene to answer before its own clock starts anyway:
// the bridge's ready timeout (30 s) plus VERIFY_TIMEOUT_MS. A bridge that never answers and is never
// reported unreachable (an engine run that ended on its own) still ends the wait.
const VERIFY_BRIDGE_WAIT_MS = 45_000
// how long a checked email code's Success shows before its sign-in starts
const EMAIL_SUCCESS_MS = 600
/** The sign-in error a Verifying that gave up leaves: no reason to show the player. */
export const VERIFY_TIMED_OUT = 'verifying timed out'
const AUTH_PROFILE_WAIT_MS = 30_000
export const BRIDGE_CALL_TIMEOUT_MS = 30_000
/** A slower world access check is `failed`: Jump in shows and the world decides on arrival. */
export const WORLD_ACCESS_TIMEOUT_MS = 8_000
export const SIGNING_IN_PICK = 'Still signing in. Try again in a moment.'
// camera-reel-service deletes the photo and its thumbnail from S3 in turn, up to 15 s each.
export const GALLERY_DELETE_TIMEOUT_MS = 60_000

type BridgeReply = GalleryMessage | GalleryWriteMessage | GalleryWearablesMessage | ExternalUrlOpenedMessage | SatelliteTileMessage | PlaceMessage | WorldAccessMessage | GiftingPageMessage | PlatformBanCheckedMessage | FeatureFlagsMessage

export type LoginStatus =
  | 'loading'
  | 'sign-in-or-guest'
  | 'reuse-login-or-new'

export type SessionPhase = 'login' | 'welcome' | 'lobby' | 'picking' | 'entering' | 'world'

// Where the user chose to spawn after login (the post-jump-in Places picker). `null` = skip → the
// engine's default spawn (Genesis Plaza). A world switches realm; a parcel teleports once spawned.
export type Destination =
  | { kind: 'parcel'; x: number; y: number }
  | { kind: 'world'; realm: string; position?: string }
  | null

/** A new guest's name and curated default look (`default<look>`), chosen before sign-in (a `/hud_login`'s
 *  first login today). */
export type GuestPick = NewAccountPick

export interface LoginFlow {
  status: LoginStatus
  /** Root wallet address of the stored SSO identity (shown on the "welcome back" screen). */
  account: string | null
  /** The current login was accepted by the engine. */
  authenticated: boolean
  /** The kind of the sign-in that landed, for the player to end with Sign Out: null before one,
   *  after a sign-out, for a sign-in the scene owns, and for one the boot made (?guest=1, an
   *  unattended run), which a reload would only make again. */
  signedInAs: LoginType | null
  busy: boolean
  error: string | null
  /** Engine has booted and can accept the login command. The engine-driven CTAs (Jump in / Explore)
   *  stay disabled until this is true so a click never lands in a silent wait. Always true for mock. */
  engineReady: boolean
  /** The lobby stage's avatar has loaded. The boot bar holds short of done until then. Always true
   *  without an engine (mock), or for a link's destination (straight into the world, no stage). */
  avatarLoaded: boolean
  /** Real boot progress (0–100, weighted) from the engine loader, for the login footer bar. */
  loadProgress: number
  /** Active boot step id ('download'|'compile'|'init'|'workers'|'gpu') or null. */
  loadStep: string | null
  /** Fresh sign-in: same-domain auth redirect (web), which starts `method` when given, or the engine's
   *  remote-wallet flow (native), which offers every method. */
  startWithAccount: (method?: LoginMethod, options?: { afterEmailVerification?: true }) => void
  /** Native fresh sign-in in flight (the browser is open): the methods screen waits with Cancel. */
  authPending: boolean
  /** The mock holds the returning-account screen (`mockhold=returning`): no splash, no entering on its own. */
  held?: boolean
  /** That sign-in's code, once the engine has it: the browser shows the same one, so the player can
   *  tell the request they approve there is this one. */
  authCode: string | null
  /** Abort the in-flight native fresh sign-in. */
  cancelLogin: () => void
  /** Stop a sign-in under way (Cancel on Verifying): the first screen again, the stored sign-in kept. */
  cancelSignIn: () => void
  /** PLAY AS GUEST: a new guest account, then its look and name screens. Before the engine is ready the
   *  click is kept (`acceptQueued`) and runs once it is. */
  exploreAsGuest: () => void
  acceptQueued: boolean
  /** This page can sign in with an email code (the driver makes the thirdweb calls). */
  emailAvailable: boolean
  /** Send a sign-in code to `email`. Rejects with an EmailLoginError code for a refused address. */
  sendEmailCode: (email: string) => Promise<void>
  /** Check the code and sign in with the account it opens; nothing signs in if it rejects (an
   *  EmailLoginError code for a wrong code, anything else a failure) or once `signal` aborts. A sign-in
   *  before the engine is ready waits for it (`emailQueued`). */
  verifyEmailCode: (email: string, code: string, signal?: AbortSignal) => Promise<void>
  emailQueued: boolean
}

/** The welcome page, shown after sign-in while the terms aren't accepted on this install or the
 *  account has no profile yet. */
export interface WelcomeFlow {
  /** The terms still need accepting (the world is held until they are). */
  terms: boolean
  /** The account has no profile: the name and look are its new one's, deployed on accept. */
  newProfile: boolean
  /** Signed in to the lobby, and not yet known whether the page is needed: the stage shows alone. */
  pending: boolean
  saving: boolean
  error: string | null
  /** A look on the new account's avatar, numbered for the stage to report it shown: the starting look
   *  it picks, deployed on accept. */
  showLook: (look: number, avatar: AvatarLook) => void
  /** Accept the terms, and for a new profile deploy it under `name` with the look; `newsletter`
   *  subscribes the address an email sign-in used. */
  accept: (name?: string, newsletter?: boolean) => void
  /** The address this sign-in used, for an email account (the newsletter box); null otherwise. */
  email: string | null
  /** Open the terms of use or the privacy policy in the browser. */
  openLegal: (doc: 'terms' | 'privacy') => void
}

/** The scene editor's handle on the session (features/editorHost). */
export interface EditorHostState {
  /** 'edit' takes the HUD chrome and its hotkeys away, 'play' leaves a player's minimum. */
  mode: EditorHudMode
  setMode: (mode: EditorHudMode) => void
}

/** Private calls and community streams: the engine's state, the live streams, and the commands. */
export interface VoiceChatSession {
  /** Null until the engine's first snapshot. */
  state: VoiceChatState | null
  /** Every live community stream the local user may see. */
  active: ActiveCommunityVoiceChat[]
  /** `active` has been read for this account: until then it says nothing about what is live. */
  activeLoaded: boolean
  /** The live stream whose places include where the player stands. */
  scene: ActiveCommunityVoiceChat | null
  /** A guest account: voice chat is refused. */
  guest: boolean
  act: (action: VoiceChatActionWire) => void
}

type VoiceChatEventListener = (event: CommunityVoiceUpdateMessage) => void
const voiceChatListeners = new Set<VoiceChatEventListener>()
/** Subscribe to community stream started / ended broadcasts (toasts); returns the unsubscribe. */
export function onVoiceChatEvent(listener: VoiceChatEventListener): () => void {
  voiceChatListeners.add(listener)
  return () => voiceChatListeners.delete(listener)
}
function emitVoiceChatEvent(event: CommunityVoiceUpdateMessage): void {
  for (const listener of voiceChatListeners) listener(event)
}

export interface EngineSession {
  phase: SessionPhase
  /** Plays a UI sound through the engine, at its volume settings. */
  playSound: (sound: UiSound) => void
  playerReady: boolean
  /** The engine has drawn the lobby stage and avatar, so the page's stand-in can fade out. */
  lobbyStageReady: boolean
  /** The engine has drawn the sign-in stage (a new account's avatar on the sign-in background), so the
   *  page's own background can fade out. */
  signinStageReady: boolean
  /** Turn the lobby stage's avatar by `degrees` about its vertical axis (a drag over it). */
  turnLobbyAvatar: (degrees: number) => void
  /** The lobby reopened in-world from the menu. */
  lobbyPage: { open: boolean; toggle: () => void; travel: (dest: Destination) => boolean }
  /** Read signed through the bridge. */
  lobbyData: LobbyDataState
  /** The Backpack avatar preview's on-screen rect (CSS px), while it is open. */
  avatarPreviewRect: { x: number; y: number; width: number; height: number } | null
  /** The engine has drawn the Backpack's avatar in its preview, so the page can open its hole onto it
   *  (or the wait for it ran out). False while the preview is closed. */
  avatarPreviewReady: boolean
  /** The passport's avatar, which the scene draws (see PassportPreviewRequest): `send` passes its messages
   *  on, and `state` is the scene's latest word on the avatar it was asked for. */
  passportPreview: {
    send: (msg: PassportPreviewMessage) => void
    state: { id: number; state: 'ready' | 'failed' } | null
  }
  /** The persisted home destination the lobby's landing card shows (null before the engine knows). */
  homeScene: () => { realm: string | null; parcel: string; pinned: boolean } | null
  /** Post-jump-in Places picker: choose where to spawn (or null to skip → Genesis Plaza). False
   *  when nothing was done: no driver, or the lobby still signing in. */
  pickDestination: (dest: Destination) => boolean
  login: LoginFlow
  welcome: WelcomeFlow
  /** Entry overlay state (the sceneLoading stream): what is loading while `phase` is
   *  'entering'. NOT the scene the player is in — that is `minimap.sceneTitle`, resolved by
   *  parcel; this title is whatever was last loading and goes stale as the player moves. */
  sceneLoading: SceneLoadingState | null
  connectivity: ReturnType<typeof useConnectivity>
  /** One 0–100 value for the whole loader, across every stage it waits on; it only rises. */
  loadingProgress: number
  /** Counts each step the loading moves forward (`LoadingProgress.advances`). */
  loadingAdvances: number
  /** Why the last in-world travel failed (the engine kept the player where they were), shown as a notice. */
  travelError: string | null
  dismissTravelError: () => void
  /** The signed-in wallet's known platform ban (null when not banned, unknown or failed), and
   *  whether the last travel was refused for it. `recheck` (a click on a ban notification) has the
   *  engine check now; `confirmed` once that check, or the last notice when it gave no answer,
   *  says banned. */
  platformBan: {
    notice: PlatformBanNotice | null
    travelRefused: boolean
    dismissTravelRefused: () => void
    confirmed: boolean
    recheck: () => Promise<void>
  }
  /** What Auto Graphics last lowered. `id` goes up with each notice, so one with the same content
   *  shows again. Null after sign-out or `dismiss`. */
  autoGraphics: { notice: (AutoGraphicsNotice & { id: number }) | null; dismiss: () => void }
  /** The realm a HUD-requested travel is heading to, until the engine reports the outcome. The
   *  loader shows meanwhile. */
  travellingTo: string | null
  /** The loading screen's tips the feature flags list; null until the engine answers, and when
   *  the flags list none (the built-in tips show). */
  loadingTips: LoadingTipAudiences | null
  /** Fatal engine error → full-screen error popup. 'launch' = boot panic (fatal), 'runtime' =
   *  post-launch crash bridged from the engine watchdog (dismissable). null when healthy. */
  fatalError: FatalError | null
  /** Reload the whole page (error-popup action). */
  reload: () => void
  /** Dismiss a non-fatal (runtime) error popup. */
  dismissFatal: () => void
  /** World-entity hover hints (empty = nothing hovered). */
  hover: HoverAction[]
  /** Engine has grabbed the mouse for camera-look (OS cursor hidden) → show the crosshair. */
  cursorLocked: boolean
  /** In-range world-entity tooltips, anchored at projected screen coords. */
  proximity: ProximityTip[]
  chat: ChatState
  friends: FriendsState
  settings: SettingsState
  bindings: BindingsState
  profile: ProfileState
  notifications: NotificationsState
  runDebugCommand: (line: string) => Promise<string>
  skybox: SkyboxState
  emotes: EmotesState
  backpack: BackpackState
  /** One page of the player's owned on-chain wearables or emotes for the gift picker; answers a failed page when
   *  the engine is gone. */
  queryGifting: (q: GiftingQuery) => Promise<GiftingPageMessage>
  communities: CommunitiesState
  map: MapState
  minimap: MinimapState
  places: PlacesState
  events: EventsState
  shop: ShopState
  gallery: GalleryState
  photoMode: PhotoModeState
  /** The Create page (features/editorHost/CreatePage); `show` opens or closes it without toggling. */
  create: { open: boolean; toggle: () => void; show: (open: boolean) => void }
  /** Scene permission prompts (e.g. ChangeRealm) awaiting an Allow/Deny. */
  permissions: PermissionsState
  /** The password prompt for a password-protected world being travelled to. */
  worldPassword: WorldPasswordState
  /** The portable experiences running beside the scene (smart wearables, scene-spawned portables). */
  portables: PortablesState
  editor: EditorHostState
  mic: {
    enabled: boolean
    available: boolean
    sceneBlocked: boolean
    refusals: number
    keyHeld: boolean
    toggle: () => void
  }
  /** Saved mutes for nearby voice: lowercased addresses the user hushed, kept per account by the engine. */
  nearbyMutes: { muted: ReadonlySet<string>; set: (address: string, muted: boolean) => void }
  /** Private calls and community streams. */
  voiceChat: VoiceChatSession
  /** Trigger a sidebar nav action in the scene (open menu/popup, emotes, mic). */
  nav: (action: NavAction, options?: { preAuth?: true }) => void
  /** `offered` lists the LOBBY_STAGE_PRESETS ids this session offers, the default one first, as the
   *  system scene last said (remembered from the session before until it says); empty when it never has.
   *  `preset` is the one on show: the stored choice while it is offered, else the default; null
   *  while nothing is known to be offered. `set` stores a choice; `idleEmotes` applies to the lobby
   *  page alone. */
  lobbyStage: { preset: string | null; offered: readonly string[]; set: (options: { preset?: string; idleEmotes?: boolean }) => void }
  /** Open an `https:` url in the user's browser through the engine; resolves whether it opened. */
  openExternalUrl: (url: string) => Promise<boolean>
  /** One deep-zoom satellite detail tile for the map, as base64 JPEG bytes; null when the engine
   *  cannot decode it or the request fails. `path` is relative to the tile source. */
  fetchSatelliteTile: (path: string) => Promise<string | null>
  /** Report (or clear) the screen rect where the scene should render an engine view. */
  setEngineViewport: (
    region: EngineViewportRegion,
    rect: { x: number; y: number; width: number; height: number } | null,
    dpr?: number,
    focus?: { x: number; y: number; width: number; height: number },
    clip?: { x: number; y: number; width: number; height: number }
  ) => void
  /** Report the screen area the persistent HUD occupies (see lib/hudInset.ts). */
  setInteractableArea: (area: InteractableArea) => void
  /** Sign out → back to the login screen. */
  logout: () => void
  /** A full scene menu page is open → the React HUD (sidebar + chat) hides. */
  menuOpen: boolean
  /** The HideUi key (U) hid the Explorer HUD (its first press; the second hides the scene UI too). */
  hudHidden: boolean
  /** The HideUi key's second press: the scene UI (and the pointer/hover prompt) is hidden too. */
  sceneUiHidden: boolean
  closeAllPanels: () => void
}

/** Parse a camera-reel `dateTime` (unix seconds, unix ms, or ISO) to epoch ms for sort/grouping. */
export function photoTime(dateTime: string): number {
  if (/^\d+$/.test(dateTime)) {
    const n = Number(dateTime)
    return n < 1e12 ? n * 1000 : n // sub-1e12 → seconds, else already ms
  }
  const t = Date.parse(dateTime)
  return Number.isNaN(t) ? 0 : t
}

/** A `/hud_login` destination as the lobby picks one: a world (with its parcel), a parcel on the
 *  main realm, or none, which stays in the lobby. */
function hudDestinationOf(destination: HudLoginRequest['destination']): Destination {
  if (destination == null) return null
  const [x, y] = (destination.position ?? '').split(',').map((n) => parseInt(n.trim(), 10))
  const hasPosition = Number.isFinite(x) && Number.isFinite(y)
  if (destination.realm != null) return { kind: 'world', realm: destination.realm, position: hasPosition ? `${x},${y}` : undefined }
  return hasPosition ? { kind: 'parcel', x, y } : null
}

function initialMessages(): ChatLine[] {
  return [{ sender: '', message: 'Type /help for available commands.', channel: 'Nearby', messageId: '', id: -1, ts: Date.now() }]
}

export function useEngineSession(createDriver: () => LoginDriver, host: SessionHost = {}): EngineSession {
  const driverRef = useRef<LoginDriver | null>(null)
  const hostRef = useRef(host)
  hostRef.current = host
  const lastItemPurchase = useRef<number | null>(null)
  const [status, setStatus] = useState<LoginStatus>('loading')
  // Same-domain SSO identity read from localStorage (null = no stored account).
  const [stored, setStored] = useState<StoredLogin | null>(null)
  // How the pending login is reported once it resolves: 'stored' reads the stored identity's kind
  // then (it loads alongside the status), null is a scene-owned login the page never ran.
  const pendingLoginType = useRef<LoginType | 'stored' | null>(null)
  const pendingFreshLogin = useRef(false)
  const authReturn = useRef(returnedFromAuth)
  const resolvedLogin = useRef<{ cached: boolean; method: string } | null>(null)
  const onboardingReported = useRef(false)
  const browserVerificationReported = useRef<boolean | null>(null)
  const reportLogin = useCallback((login: { cached: boolean; method: string }, newProfile?: boolean) => {
    track(login.cached ? 'logged_in_cached' : 'logged_in', {
      method: login.method,
      ...(newProfile !== undefined && { is_new_account: newProfile })
    })
  }, [])
  const resolveLogin = useCallback((login: { cached: boolean; method: string }, expectWelcome: boolean) => {
    track(login.cached ? 'profile_fetching_cached' : 'profile_fetching')
    track('auth_completed', { is_cached: login.cached })
    if (expectWelcome) resolvedLogin.current = login
    else reportLogin(login)
  }, [reportLogin])
  const lastLoginType = useRef<LoginType | null>(null)
  const [signedInAs, setSignedInAs] = useState<LoginType | null>(null)
  const [acceptedLogin, setAcceptedLogin] = useState<{ address: string | null } | null>(null)
  const authenticated = acceptedLogin != null
  // the terms accepted on this install, as the welcome flow reported it (the engine knows otherwise)
  const termsOk = useRef(false)
  // The Google Ads conversion, once per page load (shell/googleTag.ts dedupes per tab session).
  const inWorldReported = useRef(false)
  const storedRef = useRef<StoredLogin | null>(null)
  storedRef.current = stored
  const welcomeRef = useRef<{ terms: boolean; newProfile: boolean } | null>(null)
  // A /hud_login's pick (name and look) went in with its sign-in and stands for the new account's
  // look, name and terms screens, so the welcome page is answered instead of shown.
  const guestPick = useRef<GuestPick | null>(null)
  // PLAY AS GUEST clicked before the engine was ready: runs once it is
  const [queuedGuest, setQueuedGuest] = useState(false)
  // an email account's identity, checked, waiting for the engine to take its sign-in
  const [queuedEmail, setQueuedEmail] = useState<AuthIdentity | null>(null)
  // the address an email sign-in used, for its newsletter box; kept in memory for this sign-in only
  const [signInEmail, setSignInEmail] = useState<string | null>(null)
  // the look sent to the stage and not yet shown there (null = none)
  // The address of the engine's actual reusable previous login (drives "Welcome back").
  const [prevUserId, setPrevUserId] = useState<string | null>(null)
  const account = prevUserId ?? (stored ? rootAddress(stored.identity) : null)
  // The stored account's profile, for the screens before the engine draws it. The stored sign-in
  // waits for the answer: back from the auth site, the profile it just made can still be syncing
  // to the catalyst, which the engine's own fetch then asks (and waits for too, login_profile).
  const accountAddress = status === 'reuse-login-or-new' && account != null ? account : undefined
  const accountProfile = useStoredProfile(accountAddress, returnedFromAuth ? AUTH_PROFILE_WAIT_MS : 0)
  const accountChecking = accountAddress != null && !accountProfile.settled
  const [busy, setBusy] = useState(false)
  const busyRef = useRef(false)
  busyRef.current = busy
  const [error, setError] = useState<string | null>(null)
  // Engine boots (autostart) while the login screen is up; this flips true once it can take commands.
  const [engineReady, setEngineReady] = useState(false)
  // The bridge scene has answered the page (or was reported unreachable): Verifying's clock waits
  // for it, since the welcome answer comes from that scene and a busy cold boot can start it well
  // after the sign-in is submitted.
  const [bridgeAnswered, setBridgeAnswered] = useState(false)
  const [avatarLoaded, setAvatarLoaded] = useState(false)
  // Real WASM-download/boot progress surfaced from the engine (0–100) + the active step id,
  // for the login footer bar. The engine's own loader is hidden (hideLoader=1).
  const [loadProgress, setLoadProgress] = useState(0)
  const [loadStep, setLoadStep] = useState<string | null>(null)
  // Fatal engine error → full-screen popup. 'launch' = boot panic (fatal, no dismiss); 'runtime' =
  // post-launch crash bridged from the engine watchdog (can be a false positive → dismissable).
  // ?simerror=1 (or =launch, =realm) seeds a sample so each surface can be iterated without a real
  // panic — 'realm' matters in mock, where the driver has no launch and the ?realm= pre-flight
  // (below) is skipped entirely.
  const [fatalError, setFatalError] = useState<FatalError | null>(() => {
    const sim = new URLSearchParams(location.search).get('simerror')
    if (sim == null) return null
    if (sim === 'realm') return { message: 'The world "noexiste.dcl.eth" doesn\'t exist. (simulated)', source: 'realm' }
    return {
      message: "panicked at crates/dcl_wasm/src/inner/mod.rs:41:9:\ncan't init wasm queue\n\n(simulated)",
      source: sim === 'launch' ? 'launch' : 'runtime'
    }
  })

  // Past login → waiting for the world.
  const [submitted, setSubmitted] = useState(false)
  // for a /hud_login, which may come between a render and the effect that hands it over
  const submittedRef = useRef(false)
  submittedRef.current = submitted
  const fatalErrorRef = useRef<FatalError | null>(null)
  fatalErrorRef.current = fatalError
  // The post-jump-in Places picker: stay in 'picking' until the user chooses a destination (or skips).
  const [destinationPicked, setDestinationPicked] = useState(false)
  // Signed in and shown the lobby, with the engine launched holding the world back (web) or already
  // running (native, mock). Ends once a destination lands; a failed one returns here.
  const [lobby, setLobby] = useState(false)
  const lobbyRef = useRef(false)
  const [lobbyStageReady, setLobbyStageReady] = useState(false)
  // What the engine last offered, remembered across sessions for the stand-in drawn before it answers.
  const [lobbyStageOffered, setLobbyStageOffered] = useState<string[]>(() => {
    try {
      return knownStagePresets(JSON.parse(getPref(PREF.lobbyStageOffered) ?? '[]'))
    } catch {
      return []
    }
  })
  const [communitiesLoaded, setCommunitiesLoaded] = useState(false)
  const [signinStageReady, setSigninStageReady] = useState(false)
  const [avatarPreviewReady, setAvatarPreviewReady] = useState(false)
  const previewOpen = useRef(false)
  const previewReadyFallback = useFallbackTimer(AVATAR_PREVIEW_READY_TIMEOUT_MS)
  const [minimapCameraReady, setMinimapCameraReady] = useState(false)
  const minimapCamera = useRef({ rect: false, style: false, expected: false })
  const minimapReadyFallback = useFallbackTimer(MINIMAP_CAMERA_READY_TIMEOUT_MS)
  const expectMinimapCamera = useCallback(
    (change: { rect?: boolean; style?: boolean }) => {
      const camera = minimapCamera.current
      Object.assign(camera, change)
      const expected = camera.rect && camera.style
      if (expected === camera.expected) return
      camera.expected = expected
      setMinimapCameraReady(false)
      if (!expected) return minimapReadyFallback.clear()
      minimapReadyFallback.start(() => {
        if (minimapCamera.current.expected) setMinimapCameraReady(true)
      })
    },
    [minimapReadyFallback]
  )
  lobbyRef.current = lobby
  // The welcome page: asked of the engine after each sign-in, null until it answers (or once accepted).
  const [welcome, setWelcome] = useState<{ terms: boolean; newProfile: boolean } | null>(null)
  // the lobby waits for the answer, so it never shows only to be replaced by the page
  const [welcomePending, setWelcomePending] = useState(false)
  const [welcomeSaving, setWelcomeSaving] = useState(false)
  const [welcomeError, setWelcomeError] = useState<string | null>(null)
  // A ?position/?realm link the sign-in entered, and the destination whose world was launched held
  // for the terms (undefined = none): it goes there once the welcome page is done.
  const welcomeLink = useRef<Destination>(null)
  const heldDest = useRef<Destination | undefined>(undefined)
  // Native only: the engine holds the world on its own realm rather than enter the launch's, which
  // its rule does not trust (`realmHeld`, lib/trustedRealm.ts; src/lib.rs). The launch gate has let
  // the realm through by the time a session exists, so it is travelled to, like a link held for the
  // terms. Captured once per session mount, as the boot flags are.
  const realmHeld = useRef(new URLSearchParams(location.search).get(REALM_HELD_PARAM) === '1')
  // The engine launches once per page (boot.js), so after that a destination is a runtime travel.
  const launchedRef = useRef(false)
  // The last place recorded as visited (realm|title), so walking inside one scene records it once.
  const visitedTitle = useRef('')
  // The login captured on Jump in, run once the engine is launched (for the lobby, or straight at a
  // ?position/?realm destination).
  const pendingLogin = useRef<((driver: LoginDriver) => Promise<string | void>) | null>(null)
  // Counts sign-outs, so a sign-in the engine answers after one (runPendingLogin) is known stale.
  const signOuts = useRef(0)
  // A welcome page ask, tagged with the sign-out count it goes out under, which its answer echoes:
  // an answer to one from before a sign-out is the signed-out account's.
  const askWelcome = useCallback((driver: LoginDriver): void => {
    driver.send({ kind: 'getWelcome', ask: signOuts.current })
  }, [])
  // The sign-in `/hud_login` runs (lib/hudAutomation.ts, a test runner's), answered once it has
  // landed (`landed`: the engine took it) and the welcome page is done, or failed. The destination
  // it then goes to from the lobby, as a link's would.
  const hudLoginPending = useRef<{ resolve: (reply: HudLoginReply) => void; reject: (error: Error) => void; login: StoredLogin; landed: boolean; welcomeAwaited: boolean } | null>(null)
  const hudDestination = useRef<Destination>(null)
  // While the page's stored sign-in is a /hud_login's: the one it replaced, put back
  // (`restoreHudSignIn`) if the engine refuses the sign-in or never runs it, until the engine has
  // taken it (`landed`). It outlives the command's reply, which an error the engine may survive
  // gives at once, and the startup read of the stored sign-in, should it come late, lands in it
  // rather than over the runner's.
  const hudStored = useRef<{ replaced: StoredLogin | null; landed: boolean } | null>(null)
  const restoreHudSignIn = useCallback((): void => {
    const owned = hudStored.current
    if (owned == null || owned.landed) return
    hudStored.current = null
    setStored(owned.replaced)
    storedRef.current = owned.replaced
  }, [])
  // ticks as the pending sign-in moves on (landed, the welcome page in), so the effect that
  // answers it runs again where no state of its own changes (a link's page sets none)
  const [hudLoginTick, setHudLoginTick] = useState(0)
  // Answers the pending /hud_login, if any: with where it landed, or the error that ended it.
  const settleHudLogin = useCallback((outcome: HudLoginReply | Error): void => {
    const pending = hudLoginPending.current
    hudLoginPending.current = null
    hudDestination.current = null
    if (pending == null) return
    if (outcome instanceof Error) pending.reject(outcome)
    else pending.resolve(outcome)
  }, [])
  // Native fresh sign-in (driver.loginNew) in flight: non-null shows the verification-code panel;
  // `code` fills in when the engine's 'loginCode' message lands. The attempt counter invalidates
  // a cancelled attempt's eventual resolution (the promise settles after loginCancel).
  const [auth, setAuth] = useState<{ code: string | null } | null>(null)
  const authAttempt = useRef(0)
  // Stops the post-launch boot-panic poll once the world is reached (so it can't mislabel a benign
  // post-boot panic as a launch failure). The timer id is kept so it's cancelled on unmount.
  const bootPollStop = useRef(false)
  const pollTimer = useRef<ReturnType<typeof setTimeout> | null>(null)
  // Native parcel pick: the engine can only teleport an existing player (there's no boot-at-position
  // when the engine is already running), so the pick is held until playerReady — or sent at once if
  // the player already spawned (see the no-launch pick path).
  const pendingParcel = useRef<{ x: number; y: number } | null>(null)
  // A realm change the HUD asked for, until the bridge reports how it ended ('travelResult'). Only
  // the latest counts: an earlier one is answered as superseded when a newer one replaces it.
  const travelSeq = useRef(0)
  const [travellingTo, setTravellingTo] = useState<string | null>(null)
  // Chat's /goto answers once its request ends: the line for each outcome, by travel id. A teleport
  // inside the realm takes its id from below zero, apart from the realm changes' own. One of each
  // waits at a time: a realm change replaces the one before it, which is told so, and a teleport
  // inside the realm is answered in the frame the engine reads it, so one still waiting when the
  // next is asked for has lost its answer (the bridge scene started again).
  const gotoReplies = useRef(new Map<number, { ok: string; failed: (reason: string) => string }>())
  const gotoTeleportSeq = useRef(0)
  // Counts the /goto commands typed: one that waits to learn its parcel gives way to a later one.
  const gotoSeq = useRef(0)
  const pushSystemMessageRef = useRef<(message: string) => void>(() => undefined)
  const [travelError, setTravelError] = useState<string | null>(null)
  const [platformBan, setPlatformBan] = useState<PlatformBanNotice | null>(null)
  const [sceneBan, setSceneBan] = useState<SceneBanScope | null>(null)
  const [banRefusedTravel, setBanRefusedTravel] = useState(false)
  const [autoGraphicsNotice, setAutoGraphicsNotice] = useState<(AutoGraphicsNotice & { id: number }) | null>(null)
  const autoGraphicsSeq = useRef(0)
  const dismissAutoGraphics = useCallback(() => setAutoGraphicsNotice(null), [])
  const [banConfirmed, setBanConfirmed] = useState(false)
  const platformBanRef = useRef(platformBan)
  platformBanRef.current = platformBan
  // the `signOuts` value of the re-check in flight
  const banRecheckPending = useRef<number | null>(null)
  const [editorMode, setEditorModeState] = useState<EditorHudMode>('off')
  const [playerReady, setPlayerReady] = useState(false)
  // Ref twin of playerReady: the destination pick runs in a callback that would close over a
  // stale value of the state.
  const playerReadyRef = useRef(false)
  const [sceneLoading, setSceneLoading] = useState<SceneLoadingState | null>(null)
  const [hover, setHover] = useState<HoverAction[]>([])
  const [proximity, setProximity] = useState<ProximityTip[]>([])
  const [cursorLocked, setCursorLocked] = useState(false)
  const [messages, setMessages] = useState<ChatLine[]>(initialMessages)
  const [channel, setChannel] = useState('Nearby')
  const channelRef = useRef(channel)
  channelRef.current = channel
  const [conversations, setConversations] = useState<Conversation[]>([])
  // Which tabs are open, for the message handler and for de-duplicating opens within a batch;
  // `conversations` carries what the tabs show.
  const openTabsRef = useRef<Set<string>>(new Set())
  // A DM tab shows the engine's stored history and nothing else: `messages` holds Nearby only.
  // The store is re-read when the tab is shown and whenever a line lands on the shown tab.
  const [dmLines, setDmLines] = useState<Record<string, ChatLine[]>>({})
  // Reactions to Nearby lines, by message id; a DM tab's come with its stored history.
  const [nearbyReactions, setNearbyReactions] = useState<Record<string, MessageReaction[]>>({})
  const nearbyIdsRef = useRef<Set<string>>(new Set())
  const reactionListeners = useRef(new Set<(reaction: SituationalReaction) => void>())
  // Every community the local user is a member of, as chat tabs (closed ones included: `closed`
  // says which are hidden), most recently active first. The handler reads the refs.
  const [communityConvos, setCommunityConvos] = useState<CommunityConversation[]>([])
  const communityConvosRef = useRef<CommunityConversation[]>([])
  communityConvosRef.current = communityConvos
  const [closedCommunities, setClosedCommunities] = useState<ReadonlySet<string>>(() => new Set())
  const closedCommunitiesRef = useRef<ReadonlySet<string>>(closedCommunities)
  closedCommunitiesRef.current = closedCommunities
  const [members, setMembers] = useState<NearbyMember[]>([])
  // The block lists of the last `friends` message sent while social was available.
  const [knownBlocks, setKnownBlocks] = useState<{ blocked: string[]; blockedBy: string[] }>({ blocked: [], blockedBy: [] })
  const [speaking, setSpeaking] = useState<ReadonlySet<string>>(() => new Set())
  const [nearbyMuted, setNearbyMuted] = useState<ReadonlySet<string>>(() => new Set())
  // `nearbyMuted`, readable before the next render
  const nearbyMutedRef = useRef<ReadonlySet<string>>(nearbyMuted)
  const applyNearbyMuted = useCallback((next: ReadonlySet<string>) => {
    nearbyMutedRef.current = next
    setNearbyMuted(next)
  }, [])
  // Mirror cursor-lock into a ref so the run-once message handler reads it without a stale closure —
  // avatarClick uses it to centre the card while the camera has the pointer locked.
  const cursorLockedRef = useRef(false)
  const [chatOpen, setChatOpen] = useState(true)
  const [chatUnread, setChatUnread] = useState(0)
  const [nearbyUnread, setNearbyUnread] = useState(0)
  const [chatFocusTick, setChatFocusTick] = useState(0)
  // Read inside the message-subscription closure (mounted once), not via a stale `chatOpen` capture.
  const chatOpenRef = useRef(chatOpen)
  chatOpenRef.current = chatOpen
  const chatActiveRef = useRef(false)
  // True while something is covering the chat (see the assignment below for what counts). Read by
  // requestFocusChat from a callback that would otherwise close over a stale value. Popups aren't in
  // here — they live in their own module store, so requestFocusChat asks it directly.
  const chatCoveredRef = useRef(false)
  // Brings back the UI the HideUi key hid (assigned below, once setUiHidden exists).
  const showUiRef = useRef<() => void>(() => {})
  const focusChatInput = useCallback(() => {
    // Release the browser pointer lock so the mouse stops driving the camera and you can type. On web
    // camera-look IS the pointer lock; exiting it here (the always-firing focus path) reliably releases
    // it, and the engine self-heals — update_pointer_lock drops camera-look on
    // `!document.pointerLockElement`. No-op on native (no DOM pointer lock; the engine frees its own OS
    // cursor grab from the Chat action).
    document.exitPointerLock?.()
    // the chat is part of the HUD: focusing it brings back a UI the HideUi key hid
    showUiRef.current()
    setChatFocusTick((t) => t + 1)
  }, [])
  // Open + (re)focus chat — the engine's "Chat" system action (Enter, relayed by the bridge as
  // focusChat) funnels here, wherever keyboard focus sat when it fired.
  const requestFocusChat = useCallback(() => {
    // Enter is only a chat key when nothing is covering the chat. While the main menu, a popup or a
    // modal is up it owns the screen, so Enter neither dismisses it nor focuses the chat behind it.
    // hasOpenPopup() is read here, not during render: the popup stack is a module store that changes
    // without re-rendering this hook.
    if (chatCoveredRef.current || hasOpenPopup()) return
    // Friends is the only panel Enter closes: it shares the chat's bottom-left dock, so Chat renders
    // null behind it (App's `hidden`) and focusing without closing it would do nothing on screen.
    // The rest (profile, notifications, emotes) sit clear of the chat, so leave them open.
    setFriendsOpen(false)
    setChatOpen(true)
    focusChatInput()
  }, [focusChatInput])
  const [pendingMention, setPendingMention] = useState<string | null>(null)
  const [menuOpen, setMenuOpen] = useState(false)
  // The HideUi cycle: everything shown → Explorer HUD hidden → scene UI hidden too → shown.
  const [uiHidden, setUiHiddenState] = useState<UiHidden>('none')
  const uiHiddenRef = useRef<UiHidden>('none')
  const [friendsData, setFriendsData] = useState<{
    available: boolean
    friends: Friend[]
    received: FriendRequest[]
    sent: FriendRequest[]
    blocked: string[]
    blockedUsers: BlockedUser[]
    blockedBy: string[]
    loading: boolean
  }>({ available: false, friends: [], received: [], sent: [], blocked: [], blockedUsers: [], blockedBy: [], loading: false })
  const [friendsOpen, setFriendsOpen] = useState(false)
  // In-flight friend actions as `op:address`, so their buttons disable until the service answers.
  const [friendPending, setFriendPending] = useState<ReadonlySet<string>>(new Set())
  const trackedFriendActions = useRef(new Set<string>())
  const [mutualFriends, setMutualFriends] = useState<Record<string, MutualFriend[]>>({})
  const [friendCounts, setFriendCounts] = useState<Record<string, number>>({})
  const [settings, setSettings] = useState<Setting[]>([])
  const settingsRef = useRef(settings)
  const [settingsOpen, setSettingsOpen] = useState(false)
  // The binding table lives in the bindingLabels external store (leaf components — menu bar,
  // hover keycaps — read it without the session); this hook is its single writer and re-reads
  // it here to expose session.bindings.list.
  const { bindings } = useBindingsSnapshot()
  // Engine hotkey edges arrive on the run-once driver subscription; dispatch through a ref
  // assigned every render so the handler sees current toggles/state without stale closures
  // (same idiom as chatOpenRef).
  // `heldByHud`: the HUD held the key from the engine itself and acts on it (a slider's cancel key).
  const systemActionRef = useRef<(action: string, pressed: boolean, heldByHud?: boolean) => void>(() => {})
  // The active press-a-key capture. Only the newest matters: the engine has no capture
  // cancel (a stale request resolves on the NEXT input), so anything but the active id is
  // dropped when an inputCaptured message lands.
  const captureRef = useRef<{ id: string; resolve: (input: string) => void } | null>(null)
  const captureSeq = useRef(0)
  const [profile, setProfile] = useState<Profile | null>(null)
  // The handler's view of the local user, for @-mention detection on lines that land.
  const meRef = useRef<Profile | null>(null)
  meRef.current = profile
  const [profileOpen, setProfileOpen] = useState(false)
  // Own-profile edit: the claimed names the picker offers, and the state of the save in flight.
  const [ownedNames, setOwnedNames] = useState<string[]>([])
  const [ownedNamesKnown, setOwnedNamesKnown] = useState(false)
  const [profileSaving, setProfileSaving] = useState(false)
  const [profileSaveError, setProfileSaveError] = useState<string | null>(null)
  // One submit per Passport form. A second form or color edit can be coalesced while the first
  // waits for its engine reply. Backpack and Welcome send their own updates independently.
  const profileSubmit = useRef<{ address: string; quiet: boolean; requestId: number; nameBefore?: string } | null>(null)
  const confirmedProfile = useRef<Profile | null>(null)
  const queuedProfileEditRef = useRef<{ edit: ProfileEdit; quiet: boolean } | null>(null)
  const startProfileSaveRef = useRef<(edit: ProfileEdit, quiet: boolean, address?: string) => void>(() => undefined)
  // The latest profile and claimed names, for a save started from the message handler.
  const profileRef = useRef(profile)
  profileRef.current = profile
  const ownedNamesRef = useRef(ownedNames)
  ownedNamesRef.current = ownedNames
  const [notifications, setNotifications] = useState<AppNotification[]>([])
  // The list as of the last render, so a poll result can tell new ids from known ones without a
  // side effect inside a state updater.
  const notificationsRef = useRef(notifications)
  notificationsRef.current = notifications
  const [notificationsOpen, setNotificationsOpen] = useState(false)
  const [skyboxOpen, setSkyboxOpen] = useState(false)
  const [skyboxHours, setSkyboxHoursState] = useState(SKYBOX_START_HOURS)
  const [skyboxProgressing, setSkyboxProgressingState] = useState(true)
  const [skyboxSceneLocked, setSkyboxSceneLocked] = useState(false)
  const [emotes, setEmotes] = useState<Emote[]>([])
  const [emotesOpen, setEmotesOpen] = useState(false)
  const [mic, setMic] = useState({ enabled: false, available: false, sceneBlocked: false, refusals: 0, keyHeld: false })
  const [voiceChatState, setVoiceChatState] = useState<VoiceChatState | null>(null)
  const [activeVoiceChats, setActiveVoiceChats] = useState<ActiveCommunityVoiceChat[]>([])
  const [activeVoiceChatsLoaded, setActiveVoiceChatsLoaded] = useState(false)
  const [scenePlace, setScenePlace] = useState<{ parcel: string; realm: string } | null>(null)
  const [catalogItems, setCatalogItems] = useState<Wearable[]>([])
  const [catalogTotal, setCatalogTotal] = useState(0)
  const [catalogLoading, setCatalogLoading] = useState(false)
  const [catalogFailed, setCatalogFailed] = useState(false)
  const catalogReqId = useRef(0)
  const lastCatalogQuery = useRef<CatalogQuery | null>(null)
  const [equippedWearables, setEquippedWearables] = useState<Wearable[]>([])
  const [bodyShape, setBodyShape] = useState<string | undefined>(undefined)
  const [forceRender, setForceRenderState] = useState<string[]>([])
  const [saveError, setSaveError] = useState<string | null>(null)
  const [avatarColors, setAvatarColors] = useState<{ skin?: string; hair?: string; eyes?: string } | undefined>(undefined)
  // Mirror of catalogItems for equipWearables' optimistic equipped-set rebuild (avoids stale closure).
  const catalogItemsRef = useRef<Wearable[]>([])
  useEffect(() => { catalogItemsRef.current = catalogItems }, [catalogItems])
  const [outfits, setOutfits] = useState<OutfitsMetadata>({ outfits: [], namesForExtraSlots: [] })
  const [outfitsLoaded, setOutfitsLoaded] = useState(false)
  const [outfitFailure, setOutfitFailure] = useState<{ action: 'save' | 'delete'; slot: number } | null>(null)
  const [outfitOperation, setOutfitOperation] = useState<OutfitOperation | null>(null)
  const [outfitEquipping, setOutfitEquipping] = useState<number | null>(null)
  const [outfitHistory, setOutfitHistory] = useState<OutfitHistory>(NO_OUTFIT_HISTORY)
  const [backpackOpen, setBackpackOpen] = useState(false)
  const backpackSource = useRef<BackpackSource>('explore')
  const [communities, setCommunities] = useState<Community[]>([])
  const [communityCards, setCommunityCards] = useState<Record<string, Community>>({})
  const [communityBrowse, setCommunityBrowse] = useState<CommunityBrowse>(NO_BROWSE)
  // The grid as last set, and the page read last, for the next page's request.
  const communityBrowseRef = useRef<CommunityBrowse>(NO_BROWSE)
  const communityBrowsePage = useRef(0)
  // The search and page the grid waits for: an answer for any other (an older search) is dropped.
  const communityBrowseWanted = useRef<{ search: string; page: number } | null>(null)
  const updateCommunityBrowse = useCallback((next: (prev: CommunityBrowse) => CommunityBrowse) => {
    communityBrowseRef.current = next(communityBrowseRef.current)
    setCommunityBrowse(communityBrowseRef.current)
  }, [])
  // A deleted community's card closes as it opens, so no list keeps the community.
  const dropCommunity = useCallback((id: string) => {
    if (communityBrowseRef.current.items.some((c) => c.id === id)) {
      updateCommunityBrowse((prev) => ({ ...prev, items: prev.items.filter((c) => c.id !== id), total: Math.max(0, prev.total - 1) }))
    }
    setCommunityCards((prev) => {
      if (prev[id] == null) return prev
      const { [id]: _gone, ...rest } = prev
      return rest
    })
    setCommunities((prev) => (prev.some((c) => c.id === id) ? prev.filter((c) => c.id !== id) : prev))
  }, [updateCommunityBrowse])
  // The open card's announcements, and the page read last (0: none yet).
  const [communityPosts, setCommunityPosts] = useState<CommunityPosts | null>(null)
  const communityPostsRef = useRef<CommunityPosts | null>(null)
  const communityPostsPage = useRef(0)
  const updateCommunityPosts = useCallback((next: (prev: CommunityPosts | null) => CommunityPosts | null) => {
    communityPostsRef.current = next(communityPostsRef.current)
    setCommunityPosts(communityPostsRef.current)
  }, [])
  // The open card's photos; `communityPhotosAsked` is the offset of the page on its way (-1: none),
  // `communityPhotosNext` the offset the next page starts at, and `communityPhotosPlaces` the place
  // ids the photos were read for: they are read again when the card's places change.
  const [communityPhotos, setCommunityPhotos] = useState<CommunityPhotos | null>(null)
  const communityPhotosRef = useRef<CommunityPhotos | null>(null)
  const communityPhotosAsked = useRef(-1)
  const communityPhotosNext = useRef(0)
  const communityPhotosPlaces = useRef<string | null>(null)
  const updateCommunityPhotos = useCallback((next: (prev: CommunityPhotos | null) => CommunityPhotos | null) => {
    communityPhotosRef.current = next(communityPhotosRef.current)
    setCommunityPhotos(communityPhotosRef.current)
  }, [])
  /** The card's photos from the first page; without places there is nothing to ask for. */
  const startCommunityPhotos = useCallback((id: string, hasPlaces: boolean) => {
    communityPhotosNext.current = 0
    communityPhotosAsked.current = hasPlaces ? 0 : -1
    updateCommunityPhotos(() => ({ id, photos: [], total: 0, loading: hasPlaces, loadingMore: false, done: !hasPlaces, failed: false, moreFailed: false }))
    if (hasPlaces) driverRef.current?.send({ kind: 'getCommunityPhotos', id, offset: 0, limit: COMMUNITY_PHOTOS_PAGE })
  }, [updateCommunityPhotos])
  const [communitiesOpen, setCommunitiesOpen] = useState(false)
  // read by the bridge handler, which outlives each render
  const communitiesOpenRef = useRef(false)
  communitiesOpenRef.current = communitiesOpen
  const [communityDetail, setCommunityDetail] = useState<CommunityDetailMessage | null>(null)
  const [communityError, setCommunityError] = useState<CommunitiesState['error']>(null)
  const [communityNotifications, setCommunityNotifications] = useState<CommunitiesState['notifications']>(null)
  const [communitySave, setCommunitySave] = useState<CommunitySave | null>(null)
  const [deletedCommunity, setDeletedCommunity] = useState<string | null>(null)
  const [communityPlaceOptions, setCommunityPlaceOptions] = useState<CommunityPlaceOptionsMessage | null>(null)
  // Whose places the open form asked for ('' on create), or null with no form open: a late answer
  // for another form is dropped.
  const placeOptionsWanted = useRef<string | null>(null)
  // The community whose card asked for its detail last: details for any other are dropped.
  const detailWanted = useRef<string | null>(null)
  const [communityInvites, setCommunityInvites] = useState<CommunityInvitesMessage | null>(null)
  const communityInvitesRef = useRef<CommunityInvitesMessage | null>(null)
  communityInvitesRef.current = communityInvites
  const [pendingCount, setPendingCount] = useState<number | null>(null)
  const [requestsReceived, setRequestsReceived] = useState<Readonly<Record<string, number>>>({})
  // The open card's Members tab sections, kept in a ref too for the paging callbacks.
  const [memberSections, setMemberSectionsState] = useState<Partial<Record<CommunityMemberSection, CommunityMemberSectionRead>>>({})
  const memberSectionsRef = useRef<Partial<Record<CommunityMemberSection, CommunityMemberSectionRead>>>({})
  const setMemberSections = useCallback(
    (next: Partial<Record<CommunityMemberSection, CommunityMemberSectionRead>> | ((prev: Partial<Record<CommunityMemberSection, CommunityMemberSectionRead>>) => Partial<Record<CommunityMemberSection, CommunityMemberSectionRead>>)) => {
      memberSectionsRef.current = typeof next === 'function' ? next(memberSectionsRef.current) : next
      setMemberSectionsState(memberSectionsRef.current)
    },
    []
  )
  // The open card's members, and the page read last (0: none yet).
  const [communityMembers, setCommunityMembers] = useState<CommunityMembers | null>(null)
  const communityMembersRef = useRef<CommunityMembers | null>(null)
  const communityMembersPage = useRef(0)
  const updateCommunityMembers = useCallback((next: (prev: CommunityMembers | null) => CommunityMembers | null) => {
    communityMembersRef.current = next(communityMembersRef.current)
    setCommunityMembers(communityMembersRef.current)
  }, [])
  const [invitable, setInvitable] = useState<InvitableCommunitiesMessage | null>(null)
  const invitableWanted = useRef<string | null>(null)
  // the requests being answered, each released when the bridge says it settled
  const answering = useRef(new Set<string>())
  // the community whose card is open, if any
  const openCard = useRef<string | null>(null)
  // A create or update is waiting for its answer. Cleared when the form closes, so an answer that
  // comes after that is dropped instead of driving the next form.
  const communitySaveInFlight = useRef(false)
  // Pictures the user saved by editing, by community id. The picture's URL does not change on
  // update, so the browser and the CDN keep showing the old one; as unity-explorer replaces its
  // image cache, the HUD shows the saved picture for the rest of the session.
  const savedCommunityPictures = useRef<Record<string, string>>({})
  const pendingCommunityPicture = useRef<{ id: string; picture: string } | null>(null)
  const withSavedPicture = useCallback(<T extends { id: string; thumbnail?: string }>(c: T): T => {
    const picture = savedCommunityPictures.current[c.id]
    return picture != null ? { ...c, thumbnail: picture } : c
  }, [])
  // a saved picture shows at once wherever the community is already on screen
  const showSavedPicture = useCallback((id: string, picture: string) => {
    savedCommunityPictures.current = { ...savedCommunityPictures.current, [id]: picture }
    const swap = <T extends { id: string; thumbnail?: string }>(c: T): T => (c.id === id ? { ...c, thumbnail: picture } : c)
    setCommunities((prev) => prev.map(swap))
    setCommunityCards((prev) => (prev[id] != null ? { ...prev, [id]: swap(prev[id]) } : prev))
    updateCommunityBrowse((prev) => ({ ...prev, items: prev.items.map(swap) }))
    setCommunityConvos((prev) => prev.map(swap))
  }, [updateCommunityBrowse])
  const [mapParcel, setMapParcel] = useState({ x: 0, y: 0 })
  const [mapOpen, setMapOpen] = useState(false)
  // Minimap pose: a ref, not state — see MinimapState.pose for why.
  const poseRef = useRef<PlayerPose>({ x: 0, z: 0, yaw: 0, camYaw: 0 })
  const [satelliteView, setSatelliteView] = useState<SatelliteView | null>(null)
  const [sceneTitle, setSceneTitle] = useState('')
  // Kept as its key, so a scene report for the same place leaves the minimap's state as it was.
  const [donatePlaceKey, setDonatePlaceKey] = useState<string | null>(null)
  const [linkRealm, setLinkRealm] = useState<string | null>(null)
  /** The realm the engine is in, as it names itself (a world's name in a world); null until it says. */
  const [realmName, setRealmName] = useState<string | null>(null)
  /** The realm a travel just ended in, until the engine next reports its realm: the report trails
   *  the travel's answer. */
  const [arrivedRealm, setArrivedRealm] = useState<string | null>(null)
  /** The scene (realm and hash) Donate's place was last taken from. */
  const donateSceneRef = useRef<string | null>(null)
  const [placesOpen, setPlacesOpen] = useState(false)
  // The lobby reopened in-world: over the running world, under the panels it opens.
  const [lobbyOpen, setLobbyOpen] = useState(false)
  const [home, setHome] = useState<{ realm: string | null; parcel: string; pinned: boolean } | null>(null)
  const [canPinHome, setCanPinHome] = useState(false)
  const [eventsOpen, setEventsOpen] = useState(false)
  const eventsOpenSource = useRef<EventsOpenSource | null>(null)
  const eventsData = useEventsData(driverRef, (event) => track('event_set_as_interested', eventAnalytics(event)))
  // The open card's events: which pages were read (0: none yet); the rows are in the Events store.
  const [communityEventsRead, setCommunityEventsRead] = useState<CommunityEventsRead | null>(null)
  const communityEventsRef = useRef<CommunityEventsRead | null>(null)
  const communityEventsPage = useRef(0)
  const updateCommunityEvents = useCallback((next: (prev: CommunityEventsRead | null) => CommunityEventsRead | null) => {
    communityEventsRef.current = next(communityEventsRef.current)
    setCommunityEventsRead(communityEventsRef.current)
  }, [])
  const communityEventsStore = eventsData.store
  const communityEvents = useMemo((): CommunityEvents | null => {
    if (communityEventsRead == null) return null
    const { read: _read, ...state } = communityEventsRead
    return { ...state, events: communityEventsOf(communityEventsStore) }
  }, [communityEventsRead, communityEventsStore])
  const [shopOpen, setShopOpen] = useState(false)
  // a scene's request for the Shop: as received and yet to be decided, then the one the Shop opened for
  const [shopAsk, setShopAsk] = useState<ShopRequestMessage | null>(null)
  const [shopRequest, setShopRequest] = useState<ShopRequestMessage | null>(null)
  // an item another HUD surface asked the Shop to open on, while the Shop it opened is up
  const [shopItem, setShopItem] = useState<{ urn: string; kind: ShopItemKind } | null>(null)
  const lastShopRequest = useRef<number | null>(null)
  const bridgeRequestRef = useRef(0)
  const bridgePendingRef = useRef(new Map<number, (msg: BridgeReply) => void>())
  const [galleryMetas, setGalleryMetas] = useState<Record<string, GalleryPhotoMeta | null>>({})
  const [galleryOpen, setGalleryOpen] = useState(false)
  const [photoMode, setPhotoMode] = useState<PhotoModeSnapshot | null>(null)
  const [photoCapture, setPhotoCapture] = useState<{ seq: number; preview: string } | null>(null)
  const photoModeActiveRef = useRef(false)
  const photoModeSeqRef = useRef(0)
  const [createOpen, setCreateOpen] = useState(false)
  const [permissionQueue, setPermissionQueue] = useState<PermissionRequestMessage[]>([])
  const [visitAnswers, setVisitAnswers] = useState<VisitAnswer[]>([])
  // the engine's latest outcome per permission the scene used this visit (scene hash + type)
  const [triggeredPermissions, setTriggeredPermissions] = useState<(TriggeredPermission & { scene: string })[]>([])
  // Kept for every scene, not the current one only: a start can arrive before the scene message
  // that says the player stands there, and the engine sends it once.
  const [permissionsInForce, setPermissionsInForce] = useState<{ scene: string; ty: string }[]>([])
  // types the scene was refused without the player clicking Deny — by a visit deny or a stored rule
  // — and those the player has seen. The engine reports the refusal of the request the player did
  // click Deny (or Escape) on too: that one report is skipped.
  const [refusedTypes, setRefusedTypes] = useState<string[]>([])
  const [seenDenied, setSeenDenied] = useState<string[]>([])
  const skipRefusal = useRef(new Set<string>())
  const [permissionRules, setPermissionRules] = useState<PermissionRules | null>(null)
  // hash of the scene the player stands in (sceneInfo), for the rules lookup
  const currentScene = useRef<string | undefined>(undefined)
  const [sceneHash, setSceneHash] = useState<string | undefined>(undefined)
  // The HUD's own answers this visit, by scene hash + type, until the player leaves the scene or
  // reloads it: a boolean answers the scene's later requests too ('visit'); null does not (a
  // dismissed prompt asks again; an "Always …" answer is the engine's stored rule from here on).
  const answeredPermissions = useRef(new Map<string, boolean | null>())
  const [worldPassword, setWorldPassword] = useState<WorldPasswordRequestMessage | null>(null)
  const [portables, setPortables] = useState<PortableInfo[]>([])
  // Each portable's last reported state, for the change toasts (null: no list yet). Toasts start
  // once the player is in world from a known baseline: the list the player arrived with, or the
  // first list after arriving, so logging in wearing several smart wearables does not burst toasts.
  const portableStates = useRef<Map<string, PortableState> | null>(null)
  const portableToasts = useRef(false)
  // Stop/Restart lines the HUD ran itself: their console reply is not echoed into the chat (the
  // list's toast says what happened); a typed /stop_portable or /smart_wearable command still is.
  const ownConsoleCommands = useRef<string[]>([])
  const chatId = useRef(0)
  // when each floored sound last played
  const soundAtRef = useRef<Map<UiSound, number>>(new Map())
  // the lines appended to a shown tab since its history was last read, by conversation: a read
  // queued before such a line was stored answers without it
  const appendedRef = useRef<Map<string, Set<string>>>(new Map())
  // the next id for a line of each DM or community tab: ids are the HUD's own, never a row's
  // place in the store (the engine trims a community's store, which moves every row)
  const dmNextIdRef = useRef<Map<string, number>>(new Map())
  const nextDmId = (key: string): number => {
    const id = dmNextIdRef.current.get(key) ?? 0
    dmNextIdRef.current.set(key, id + 1)
    return id
  }
  const chatAccountRef = useRef<string | null>(null)
  // The player dragged the slider of a stopped clock: the menu keeps that hour over the reports.
  const skyboxDragged = useRef(false)
  // When this menu last sent a `/time`.
  const skyboxSentAt = useRef(0)
  // Catalog fetches done once per session (cache; relays re-emit on change).
  const fetchedRef = useRef<Set<string>>(new Set())

  useEffect(() => {
    const driver = createDriver()
    driverRef.current = driver
    // a new engine numbers its item purchase and Shop requests from the start again
    lastItemPurchase.current = null
    lastShopRequest.current = null
    // The profile store asks the engine itself for any address it's shown and doesn't hold.
    setProfileRequester((address, extras, requestId) => driver.send({ kind: 'getUserProfile', address, extras, requestId }))
    setMapTransport((msg) => driver.send(msg))
    nearbyPlayers.setTransport((on) => driver.send({ kind: 'watchMapPlayers', on }))

    const discardSessionEdits = (): void => {
      const formSave = profileSubmit.current?.quiet === false || queuedProfileEditRef.current?.quiet === false
      profileSubmit.current = null
      queuedProfileEditRef.current = null
      setProfileSaving(false)
      setProfileSaveError(formSave ? 'Your session changed before the save was confirmed.' : null)
    }

    // The engine's answer to the profile save in flight, or the bridge failing to handle it (then no
    // answer ever comes, so it counts as a failure rather than leaving every later save queued).
    const settleProfileSave = ({ ok, error, profile: committed, requestId, accountChanged }: Omit<ProfileSavedMessage, 'kind'>): void => {
      const submit = profileSubmit.current
      if (!submit || (requestId !== undefined && requestId !== submit.requestId) || (committed && committed.address.toLowerCase() !== submit.address)) return
      if (accountChanged) {
        discardSessionEdits()
        confirmedProfile.current = null
        profileRef.current = null
        setOwnProfile(null)
        setProfile(null)
        driver.send({ kind: 'getProfile' })
        return
      }
      profileSubmit.current = null
      // Older bridges can omit the snapshot. Keep their confirmed edit on success and use the
      // last engine profile on transport failure until the next read arrives.
      const next = committed !== undefined ? committed : (ok ? profileRef.current : confirmedProfile.current)
      if (ok && submit.nameBefore != null && next != null && submit.nameBefore !== next.name) track('profile_name_changed')
      confirmedProfile.current = next
      profileRef.current = next
      setProfile(next)
      finishProfileSave(submit.address, next)
      if (!ok && !submit.quiet) setProfileSaveError(error ?? 'Could not save your profile.')
      const queued = queuedProfileEditRef.current
      queuedProfileEditRef.current = null
      // A quiet save left waiting runs on its own; the form's SAVE is done once its deploy is.
      if (queued == null || queued.quiet) setProfileSaving(false)
      if (queued != null) startProfileSaveRef.current(queued.edit, queued.quiet, submit.address)
    }

    // A community the user is no longer in (left, removed, or the community deleted): its tab
    // goes, and with it its stored history (the delete option went with the tab), its ping and
    // translate settings and its closed entry.
    const forgetCommunity = (id: string): void => {
      const key = communityChannel(id)
      driver.send({ kind: 'dmDelete', address: key })
      clearPingMode(key)
      clearAutoTranslate(key)
      setCommunityConvos((prev) => prev.filter((c) => c.id !== id))
      const account = chatAccountRef.current
      if (account != null) writeAccountList(PREF.chatKnownCommunities, account, readAccountList(PREF.chatKnownCommunities, account).filter((k) => k !== id))
      setClosedCommunities((prev) => {
        if (!prev.has(id)) return prev
        const next = new Set(prev)
        next.delete(id)
        if (chatAccountRef.current != null) writeAccountList(PREF.chatClosedCommunities, chatAccountRef.current, [...next])
        return next
      })
      setDmLines((prev) => {
        if (!(key in prev)) return prev
        const next = { ...prev }
        delete next[key]
        return next
      })
      if (channelRef.current === key) setChannel('Nearby')
    }
    // One generic subscription; switch on kind (mirrors dcl-editor's onSceneMessage).
    const off = driver.on((msg) => {
      switch (msg.kind) {
        case 'event':
          if (msg.name === 'playerReady') {
            playerReadyRef.current = true
            setPlayerReady(true)
            portableToasts.current = portableStates.current != null
            bootPollStop.current = true // world reached → stop watching for a boot panic
            // The bridge pushes bindings at registration, but that can race the page's channel
            // subscription — re-request now that both ends are up (shortcut hints need them).
            driver.send({ kind: 'getBindings' })
            // The map shows the home, so it is read once the player is in the world.
            driver.send({ kind: 'getHomeScene' })
            if (pendingParcel.current != null) {
              driver.send({ kind: 'teleport', ...pendingParcel.current })
              pendingParcel.current = null
            }
          }
          break
        case 'analytics':
          // the engine's "First Move In World" (its Segment event, a metre walked since logging in):
          // the shell's Google Ads conversion (shell/googleTag.ts), the same moment, so the two
          // counts agree. Only with the terms accepted, like every event the engine sends; a move
          // before that is not the one reported, a later login's first move can be. The session id
          // goes to Google with it, so the GA4 export joins the Segment session.
          if (msg.event === 'First Move In World' && !inWorldReported.current) {
            const terms = termsOk.current || driver.termsAccepted?.() === true
            if (inShell && terms) {
              inWorldReported.current = true
              postToShell({ type: 'bevy-shell:in-world', login_type: lastLoginType.current, session_id: sessionId() })
            }
          }
          break
        case 'loginCode':
          // Only meaningful while a fresh sign-in is in flight; a stray late code must not
          // resurrect the panel.
          if (browserVerificationReported.current === false) {
            browserVerificationReported.current = true
            trackPreAuth('verification_requested')
          }
          setAuth((a) => (a == null ? a : { code: msg.code }))
          break
        case 'sceneLoading':
          setSceneLoading(msg.state)
          break
        case 'textureOptimization':
          // a scene preview's texture import; Reload drops the scene as a preview file save does
          showTextureOptimization(msg, (scene) => driver.send({ kind: 'reloadScene', scene }))
          break
        case 'hover': {
          const next = msg.actions
          setHover((prev) => (hoverKey(prev) === hoverKey(next) ? prev : next))
          break
        }
        case 'cursorLock':
          cursorLockedRef.current = msg.locked
          setCursorLocked(msg.locked)
          break
        case 'proximity': {
          const next = msg.tips
          setProximity((prev) => (proximityKey(prev) === proximityKey(next) ? prev : next))
          break
        }
        case 'photoMode': {
          const state = msg.state
          // photo mode owns the screen: every page and panel closes as it opens
          if (state.active && !photoModeActiveRef.current) panelSetters.forEach((set) => set(false))
          photoModeActiveRef.current = state.active
          if (state.event === 'uploadFailed' && state.eventSeq !== photoModeSeqRef.current) {
            showToast('There was an error uploading your screenshot.', { tone: 'error' })
          }
          if (state.event === 'captured' && state.eventSeq !== photoModeSeqRef.current) {
            setPhotoCapture({ seq: state.eventSeq, preview: state.previewJpegBase64 })
          }
          if (!state.active) setPhotoCapture(null)
          if (state.event !== 'none') photoModeSeqRef.current = state.eventSeq
          setPhotoMode(state)
          break
        }
        case 'avatarClick': {
          // The card's scrim swallows mouse input, so the engine's raycast freezes and never sends
          // the hover-exit — clear the hover here or its tooltip stays painted beside the card.
          setHover([])
          // Open the profile card as a popup, anchored at the live DOM cursor (centre while the camera
          // has the pointer locked). The card resolves the name/avatar by address from the roster.
          const p = cursorLockedRef.current ? { x: window.innerWidth / 2, y: window.innerHeight / 2 } : getCursor()
          openProfileCard(msg.address, p.x, p.y)
          break
        }
        case 'chat': {
          const me = meRef.current
          const own = me != null && msg.chat.sender.toLowerCase() === me.address.toLowerCase()
          const system = msg.chat.sender === '' || msg.chat.sender.toLowerCase() === 'system'
          const mentioned = !own && !system && me != null && mentionsName(msg.chat.message, mentionName(me.name, me.address, me.hasClaimedName))
          const ping = (channel: string): void => {
            if (own || system || !shouldPing(channel, mentioned)) return
            // the conversation selected, whether or not the chat is open, has its own two clips;
            // a line anywhere else sounds the same with or without a mention
            const selected = channelRef.current === channel
            const sound: UiSound = !selected ? 'chatUnfocused' : mentioned ? 'chatMention' : 'chatMessage'
            if (soundDue(soundAtRef.current, sound)) driver.send({ kind: 'playUiSound', sound })
          }
          const communityId = communityIdOf(msg.chat.channel)
          if (communityId != null) {
            // Only a community whose chat is open is listened to; the engine drops the rest, and so
            // does this (a line can land between a close and the engine learning of it).
            const key = communityChannel(communityId)
            if (!communityConvosRef.current.some((c) => c.id === communityId) || closedCommunitiesRef.current.has(communityId)) break
            const shown = chatOpenRef.current && channelRef.current === key
            if (!shown && !(chatOpenRef.current && chatActiveRef.current)) setChatUnread((n) => n + 1)
            // the shown tab appends the line (the store has it too; a later re-read matches it by
            // messageId and keeps its id) rather than reading the whole store back for every line a
            // busy community sends; any other tab counts it; either way the community moves to the
            // top, as every non-Nearby line does
            setCommunityConvos((prev) => {
              const i = prev.findIndex((c) => c.id === communityId)
              if (i < 0) return prev
              const c = shown ? prev[i] : { ...prev[i], unread: prev[i].unread + 1, mention: prev[i].mention || mentioned }
              return [c, ...prev.slice(0, i), ...prev.slice(i + 1)]
            })
            if (shown) {
              if (msg.chat.messageId !== '') {
                const appended = appendedRef.current.get(key) ?? new Set<string>()
                appended.add(msg.chat.messageId)
                appendedRef.current.set(key, appended)
              }
              const line: ChatLine = { sender: msg.chat.sender, message: msg.chat.message, channel: key, messageId: msg.chat.messageId, id: nextDmId(key), ts: Date.now(), reactions: [] }
              setDmLines((prev) => ({ ...prev, [key]: [...(prev[key] ?? []), line].slice(-MAX_CHAT_LINES) }))
            }
            ping(key)
            break
          }
          const key = isDmChannel(msg.chat.channel) ? channelKey(msg.chat.channel) : 'Nearby'
          const shown = chatOpenRef.current && channelRef.current === key
          if (!shown && !(chatOpenRef.current && chatActiveRef.current)) setChatUnread((n) => n + 1)
          if (key !== 'Nearby' || msg.chat.channel === 'Nearby') ping(key)
          if (key === 'Nearby') {
            if (!shown) setNearbyUnread((n) => n + 1)
            // known at once, so a reaction relayed right behind its line isn't dropped
            if (msg.chat.messageId !== '') nearbyIdsRef.current.add(msg.chat.messageId)
            setMessages((prev) =>
              [...prev, { ...msg.chat, id: chatId.current++, ts: Date.now() }].slice(
                -MAX_CHAT_LINES
              )
            )
            break
          }
          // A DM (theirs, or the echo of ours) is already in the store by the time it is relayed:
          // the shown tab re-reads it, any other tab counts it.
          ensureConversation(key)
          if (shown) {
            driverRef.current?.send({ kind: 'dmHistory', address: key })
          } else {
            setConversations((prev) => prev.map((c) => (c.address === key ? { ...c, unread: c.unread + 1 } : c)))
          }
          break
        }
        case 'dmHistory': {
          const key = channelKey(msg.address)
          // a late answer for a tab closed meanwhile
          const communityId = communityIdOf(key)
          const communityOpen = communityId != null && communityConvosRef.current.some((c) => c.id === communityId) && !closedCommunitiesRef.current.has(communityId)
          if (!openTabsRef.current.has(key) && !communityOpen) break
          // A line keeps the id it was shown with, so a re-read after the engine trimmed the store
          // leaves keys, the NEW separator and the open reaction bar on the same lines.
          const entries = msg.entries.slice(Math.max(0, msg.entries.length - MAX_CHAT_LINES))
          // a line appended while this read was pending, and stored after the read was queued, is
          // not in the answer: it stays behind the stored rows until a later read returns it
          const appended = appendedRef.current.get(key)
          setDmLines((prev) => {
            const shown = prev[key] ?? []
            const known = new Map(rowKeys(shown.map((l) => l.messageId)).map((k, i) => [k, shown[i].id]))
            const keys = rowKeys(entries.map((e) => e.messageId))
            const lines: ChatLine[] = entries.map((e, i) => ({
              sender: e.from,
              message: e.message,
              channel: key,
              messageId: e.messageId,
              id: known.get(keys[i]) ?? nextDmId(key),
              ts: e.receivedAt,
              reactions: e.reactions
            }))
            const nextId = (): number => nextDmId(key)
            if (appended == null || appended.size === 0) return { ...prev, [key]: risingIds(lines, nextId) }
            const stored = new Set(lines.map((l) => l.messageId))
            const pending = shown.filter((l) => appended.has(l.messageId) && !stored.has(l.messageId))
            appendedRef.current.set(key, new Set(pending.map((l) => l.messageId)))
            return { ...prev, [key]: risingIds([...lines, ...pending], nextId).slice(-MAX_CHAT_LINES) }
          })
          break
        }
        case 'reaction':
          // straight to whoever shows them: a reaction that plays is no state of the session
          for (const listener of reactionListeners.current) listener(msg.reaction)
          break
        case 'chatReaction': {
          const r = msg.reaction
          if (r.channel === 'Nearby') {
            // reactions to lines we don't have (from before we arrived, or scrolled away) are dropped
            if (!nearbyIdsRef.current.has(r.messageId)) break
            setNearbyReactions((prev) => {
              const next = applyReaction(prev[r.messageId] ?? [], r)
              return next === prev[r.messageId] ? prev : { ...prev, [r.messageId]: next }
            })
            break
          }
          // a DM's or a community's reaction is stored with its line; a tab that has the line
          // applies it there (a later read folds the store the same way), nothing is read back
          const key = channelKey(r.channel)
          setDmLines((prev) => {
            const lines = prev[key]
            const i = lines?.findIndex((l) => l.messageId === r.messageId) ?? -1
            if (lines == null || i < 0) return prev
            const reactions = applyReaction(lines[i].reactions ?? [], r)
            if (reactions === lines[i].reactions) return prev
            return { ...prev, [key]: lines.map((l, j) => (j === i ? { ...l, reactions } : l)) }
          })
          break
        }
        case 'dmUserState': {
          const key = channelKey(msg.address)
          const communityId = communityIdOf(key)
          if (communityId != null) {
            setCommunityConvos((prev) => prev.map((c) => (c.id === communityId ? { ...c, state: msg.state } : c)))
            break
          }
          setConversations((prev) => prev.map((c) => (c.address === key ? { ...c, state: msg.state, online: msg.online } : c)))
          break
        }
        case 'focusChat':
          requestFocusChat()
          break
        case 'chatVisibility':
          setChatOpen(msg.open)
          break
        case 'members':
          setMembers(msg.members)
          seedProfiles(msg.members)
          break
        case 'voiceActivity': {
          const address = msg.address.toLowerCase()
          setSpeaking((prev) => {
            if (prev.has(address) === msg.active) return prev
            const next = new Set(prev)
            if (msg.active) next.add(address)
            else next.delete(address)
            return next
          })
          break
        }
        case 'voiceChatState':
          setVoiceChatState(msg.state)
          break
        case 'communityVoiceUpdate':
          // the live list follows (the scene re-reads it); the broadcast itself feeds the toasts
          emitVoiceChatEvent(msg)
          break
        case 'activeCommunityVoiceChats':
          setActiveVoiceChats(msg.chats)
          setActiveVoiceChatsLoaded(msg.loaded !== false)
          break
        case 'menuVisibility':
          setMenuOpen(msg.open)
          break
        case 'friendActionDone':
        case 'friendActionFailed': {
          const ok = msg.kind === 'friendActionDone'
          const receiver_id = msg.address.toLowerCase()
          const key = `${msg.op}:${receiver_id}`
          const trackedAction = trackedFriendActions.current.delete(key)
          if (trackedAction && ok) {
            const event = {
              request: 'friend_request_sent',
              accept: 'friend_request_accepted',
              reject: 'friend_request_rejected',
              cancel: 'friend_request_canceled',
              delete: 'friendship_deleted',
              block: 'block_user',
              unblock: 'unblock_user'
            }[msg.op]
            track(event, msg.op === 'block' ? { action_confirmed: true } : undefined)
          }
          setFriendPending((prev) => {
            const next = new Set(prev)
            next.delete(key)
            return next
          })
          emitFriendEvent({ op: msg.op, address: msg.address, ok })
          toastFriendResult(msg.op, msg.address, ok)
          break
        }
        case 'mutualFriends':
          setMutualFriends((prev) => ({ ...prev, [msg.address.toLowerCase()]: msg.friends }))
          break
        case 'friendCount': {
          const key = msg.address.toLowerCase()
          setFriendCounts((prev) => (prev[key] === msg.total ? prev : { ...prev, [key]: msg.total }))
          break
        }
        case 'friendOnline':
          toastFriendOnline(msg.address)
          if (soundDue(soundAtRef.current, 'toastFriendOnline')) driver.send({ kind: 'playUiSound', sound: 'toastFriendOnline' })
          break
        case 'friends':
          // While social reconnects the lists arrive empty: community members lists keep the last known.
          if (msg.available) setKnownBlocks({ blocked: msg.blocked, blockedBy: msg.blockedBy ?? [] })
          setFriendsData({
            available: msg.available,
            friends: msg.friends,
            received: msg.received,
            sent: msg.sent,
            blocked: msg.blocked,
            blockedUsers: msg.blockedUsers ?? [],
            blockedBy: msg.blockedBy ?? [],
            loading: msg.loading === true
          })
          seedProfiles([...msg.friends, ...msg.received, ...msg.sent])
          break
        case 'settings': {
          settingsRef.current = msg.settings
          setSettings(msg.settings)
          applyLanguageSetting(msg.settings)
          break
        }
        case 'bindings':
          setBindingsSnapshot(msg.bindings, msg.defaults)
          break
        case 'inputCaptured':
          if (captureRef.current?.id === msg.id) {
            const { resolve } = captureRef.current
            captureRef.current = null
            resolve(msg.input)
          }
          break
        case 'systemAction':
          systemActionRef.current(msg.action, msg.pressed)
          break
        case 'bridgeReady':
          setBridgeAnswered(true)
          // a bridge that starts again reports what is in force from scratch
          setPermissionsInForce([])
          // and never ends what the one before it was running
          setOutfitOperation(null)
          setOutfitEquipping(null)
          break
        case 'bridgeUnavailable':
          // no answer is coming: Verifying's clock runs, so a sign-in waiting on it gives up
          setBridgeAnswered(true)
          // Every panel behind the bridge would stay empty with nothing to explain why. Not a crash:
          // the engine and the world itself are fine, so it opens as an ordinary dialog (issue #1233).
          // With the HUD hidden (?hud=0, or a substituted ui scene) there are no panels to explain.
          if (bootMode().hideHud) break
          setFatalError((prev) => prev ?? {
            message: 'The HUD could not reach the explorer bridge, so panels may stay empty. Restarting usually fixes it.',
            source: 'bridge'
          })
          break
        case 'profile': {
          if (profileSubmit.current && (!msg.profile || msg.profile.address.toLowerCase() === profileSubmit.current.address)) break
          if (profileSubmit.current) discardSessionEdits()
          setOwnProfile(msg.profile?.address ?? null)
          const stale = msg.profile != null && !receiveOwnProfile(msg.profile)
          if (stale && profileRef.current?.address.toLowerCase() === msg.profile?.address.toLowerCase()) break
          confirmedProfile.current = msg.profile
          profileRef.current = msg.profile
          setProfile(msg.profile)
          // The first reply identifies this login even if its version trails a chat announcement.
          if (stale) driver.send({ kind: 'getProfile' })
          break
        }
        case 'userProfile':
          receiveProfile(msg.address, msg.profile, msg.requestId)
          break
        case 'profileChanged':
          profileChanged(msg.address, msg.version)
          break
        case 'ownedNames':
          setOwnedNames(msg.names)
          setOwnedNamesKnown(msg.failed !== true)
          break
        case 'profileSaved':
          settleProfileSave(msg)
          break
        case 'notifications':
          setNotifications(msg.notifications)
          notificationsRef.current = msg.notifications
          break
        case 'notificationsNew': {
          const known = new Set(notificationsRef.current.map((n) => n.id))
          const at = (n: AppNotification): number => notificationTimeMs(n.timestamp) ?? 0
          const fresh = msg.notifications.filter((n) => !known.has(n.id)).sort((a, b) => at(b) - at(a))
          if (fresh.length === 0) break
          // Kept to the size of the full fetch: older ones come back when the panel refetches.
          notificationsRef.current = [...fresh, ...notificationsRef.current].slice(0, NOTIFICATIONS_KEPT)
          setNotifications((prev) => {
            const have = new Set(prev.map((n) => n.id))
            return [...fresh.filter((n) => !have.has(n.id)), ...prev].slice(0, NOTIFICATIONS_KEPT)
          })
          // an invite or a request arriving while the Communities page is open reads its Invites &
          // Requests section again
          // (the whole section once it has been read, else its counter alone)
          if (communitiesOpenRef.current && fresh.some((n) => COMMUNITY_REQUEST_NOTIFICATIONS.has(n.type))) {
            driverRef.current?.send({ kind: communityInvitesRef.current != null ? 'getCommunityInvites' : 'getCommunityInvitesCount' })
          }
          // a request of the user's accepted: they are a member now. My Communities, the grid and
          // that community's open card are read again
          const joined = fresh.filter((n) => n.type === 'community_request_to_join_accepted').map((n) => n.metadata?.communityId).filter((id): id is string => typeof id === 'string')
          if (joined.length > 0) {
            if (communitiesOpenRef.current) {
              driverRef.current?.send({ kind: 'getCommunities' })
              if (communityBrowsePage.current > 0) loadCommunityBrowse(communityBrowseRef.current.search)
            }
          }
          const deleted = new Set(fresh.filter((n) => COMMUNITY_DELETED_NOTIFICATIONS.has(n.type)).map((n) => n.metadata?.communityId).filter((id): id is string => typeof id === 'string'))
          deleted.forEach(dropCommunity)
          // the open card: a request accepted or the ownership handed to the user reads the
          // community again, and its detail when the card had it (a private community's card has
          // none until the user is in, and asks for it once the community says they are); a
          // community deleted closes it
          const open = openCard.current
          if (open != null) {
            const about = (types: ReadonlySet<string>): boolean => fresh.some((n) => types.has(n.type) && n.metadata?.communityId === open)
            if (about(COMMUNITY_REREAD_NOTIFICATIONS)) {
              driverRef.current?.send({ kind: 'getCommunity', id: open })
              if (detailWanted.current === open) {
                driverRef.current?.send({ kind: 'getCommunityDetail', id: open })
                driverRef.current?.send({ kind: 'getCommunityMembers', id: open, page: 1 })
              }
            }
            if (about(COMMUNITY_DELETED_NOTIFICATIONS)) setDeletedCommunity(open)
          }
          // Newest first in the list; toasts and reward popups play in arrival order. A gift shows its toast only,
          // which opens its popup.
          const arrived = [...fresh].reverse()
          queueNotificationToasts(arrived)
          // A popup, unlike the toasts, would still render with the HUD hidden (?hud=0). A backlog (the list never
          // loaded) may hold rewards from before the session, which open no popup, as on a first load.
          if (!bootMode().hideHud && !msg.backlog) queueRewardPopups(arrived)
          break
        }
        case 'emotes':
          setEmotes(msg.emotes)
          break
        case 'skyTime': {
          // read before the engine applied what the footer just sent
          if (Date.now() - skyboxSentAt.current < SKYBOX_SETTLE_MS) break
          const { hours, locked, speed, followsClock } = msg.state
          setSkyboxSceneLocked(locked)
          setSkyboxProgressingState(speed !== 0)
          // The footer shows the time the sky shows, except an hour the player dragged a stopped
          // clock to: the sky is still on its way there.
          const playersClock = followsClock && speed === 0 && !locked
          if (!playersClock) skyboxDragged.current = false
          // to the minute, as the footer shows it: a report within the same minute renders nothing
          if (!skyboxDragged.current) setSkyboxHoursState(Math.round(hours * 60) / 60)
          break
        }
        case 'mic':
          setMic((m) => ({ enabled: msg.enabled, available: msg.available, sceneBlocked: msg.sceneBlocked === true, refusals: msg.refusals ?? m.refusals, keyHeld: msg.keyHeld === true }))
          break
        case 'nearbyMutes':
          applyNearbyMuted(new Set(msg.addresses.map((a) => a.toLowerCase())))
          break
        case 'requestFailed':
          fetchedRef.current.delete(msg.request)
          console.error(`[bridge] ${msg.request} failed:`, msg.error)
          if (msg.request === 'saveProfile' && profileSubmit.current) settleProfileSave({ ok: false, requestId: msg.profileSaveId })
          if (msg.request === 'getUserProfile' && msg.profileRead != null) {
            profileReadFailed(msg.profileRead.address, msg.profileRead.requestId)
          }
          // the map showed the change before the engine took it: read back the home it holds
          if (msg.request === 'setHomeScene' || msg.request === 'clearHomeScene') driver.send({ kind: 'getHomeScene' })
          break
        case 'avatarSaveFailed':
          setSaveError(SAVE_FAILED_MESSAGE)
          console.error('[backpack] deploy failed:', msg.message)
          break
        case 'avatarSaved':
          track('avatar_changed', { source: msg.source })
          break
        case 'wearables':
          setEquippedWearables(msg.equipped)
          if (msg.bodyShape) setBodyShape(msg.bodyShape)
          if (msg.forceRender) setForceRenderState(msg.forceRender)
          if (msg.colors) {
            const c = msg.colors
            setAvatarColors((prev) => ({
              skin: c.skin ? color3ToHex(c.skin) : prev?.skin,
              hair: c.hair ? color3ToHex(c.hair) : prev?.hair,
              eyes: c.eyes ? color3ToHex(c.eyes) : prev?.eyes
            }))
          }
          // The grid page carries its own per-item equipped flags (stamped at fetch, flipped by the
          // single-equip optimistic rebuild) — an authoritative emit (e.g. after equipOutfit) must
          // reconcile them too, or stale page flags shadow the new set in the category slots
          // (equippedByCat prefers page items) and the card markers.
          setCatalogItems((list) =>
            list.map((w) => ({
              ...w,
              equipped: msg.equipped.some((e) => e.urn === w.urn || e.urn.startsWith(`${w.urn}:`))
            }))
          )
          break
        case 'catalogPage':
          // Only the newest request's page wins — drop stale responses (fast page/filter changes).
          if (msg.catalog === 'wearables' && msg.requestId === catalogReqId.current) {
            setCatalogItems(msg.items)
            setCatalogTotal(msg.total)
            setCatalogFailed(msg.failed)
            setCatalogLoading(false)
          }
          break
        case 'outfits':
          if (msg.savedWearables != null) track('save_outfit', { wearables_urn: msg.savedWearables })
          setOutfits(msg.metadata)
          setOutfitsLoaded(true)
          setOutfitFailure(null)
          break
        case 'outfitEquipped':
          track('equip_outfit')
          break
        case 'outfitSaveFailed':
          setOutfitFailure({ action: msg.action, slot: msg.slot })
          console.error(`[outfits] ${msg.action} of slot ${msg.slot} failed:`, msg.message)
          break
        case 'outfitBusy': {
          // An end clears only the work it names.
          const { slot, action, busy } = msg
          if (action === 'equip' || action === 'preview') setOutfitEquipping((prev) => (busy ? slot : prev === slot ? null : prev))
          else setOutfitOperation((prev) => (busy ? { slot, action } : prev?.slot === slot && prev.action === action ? null : prev))
          break
        }
        case 'outfitHistory':
          setOutfitHistory({ canUndo: msg.canUndo, canRedo: msg.canRedo, rolling: msg.rolling })
          break
        case 'communities':
          setCommunities(msg.communities.map(withSavedPicture))
          setCommunitiesLoaded(true)
          break
        case 'community': {
          // one community for a card, kept apart from the browse list (replaced if already there);
          // after a write it is the community that changed, so its browse card shows the change too
          // (keeping the friends only the browse read carries)
          const fresh = withSavedPicture(msg.community)
          setCommunityCards((prev) => ({ ...prev, [fresh.id]: fresh }))
          // My Communities shows it too, when listed there (a card prefers that entry)
          setCommunities((prev) => (prev.some((c) => c.id === fresh.id) ? prev.map((c) => (c.id === fresh.id ? { ...fresh, friends: fresh.friends ?? c.friends } : c)) : prev))
          if (communityBrowseRef.current.items.some((c) => c.id === fresh.id)) {
            updateCommunityBrowse((prev) => ({
              ...prev,
              items: prev.items.map((c) => (c.id === fresh.id ? { ...fresh, friends: fresh.friends ?? c.friends } : c))
            }))
          }
          break
        }
        case 'communityBrowse': {
          const wanted = communityBrowseWanted.current
          if (wanted == null || wanted.search !== msg.search || wanted.page !== msg.page) break
          communityBrowseWanted.current = null
          if (msg.failed === true) {
            showToast(BROWSE_ERROR, { tone: 'error' })
            updateCommunityBrowse((prev) => ({ ...prev, loading: false, loadingMore: false, failed: msg.page === 1 }))
            break
          }
          communityBrowsePage.current = msg.page
          const page = msg.communities.map(withSavedPicture)
          updateCommunityBrowse((prev) => {
            // a community that moved up the order while paging is listed once
            const items = msg.page === 1 ? page : [...prev.items, ...page.filter((c) => !prev.items.some((p) => p.id === c.id))]
            return { search: msg.search, items, total: msg.total, loading: false, loadingMore: false }
          })
          break
        }
        case 'communityPosts': {
          const current = communityPostsRef.current
          if (current == null || current.id !== msg.id) break
          communityPostsPage.current = msg.page
          seedProfiles(msg.posts.map((p) => ({ address: p.authorAddress, name: p.hasClaimedName || p.author.includes('#') ? p.author : `${p.author}#${p.authorAddress.slice(-4)}`, picture: p.authorPicture, claimed: p.hasClaimedName })))
          updateCommunityPosts((prev) => {
            if (prev == null || prev.id !== msg.id) return prev
            // a page that arrives after a post moved the list keeps each announcement once
            const posts = msg.page === 1 ? msg.posts : [...prev.posts, ...msg.posts.filter((p) => !prev.posts.some((q) => q.id === p.id))]
            // a first page answers every delete: the list starts over
            return { ...prev, posts, total: msg.total, loading: false, loadingMore: false, failed: false, deleting: msg.page === 1 ? [] : prev.deleting }
          })
          break
        }
        case 'communityEvents': {
          const current = communityEventsRef.current
          if (current == null || current.id !== msg.id) break
          if (msg.failed === true) {
            // a later page that fails leaves the pages already shown
            updateCommunityEvents((prev) => (prev == null || prev.id !== msg.id ? prev : { ...prev, loading: false, loadingMore: false, failed: communityEventsPage.current === 0 }))
            break
          }
          communityEventsPage.current = msg.page
          eventsData.holdCommunity(msg.events, msg.page > 1)
          updateCommunityEvents((prev) =>
            prev == null || prev.id !== msg.id ? prev : { ...prev, total: msg.total, read: (msg.page > 1 ? prev.read : 0) + msg.events.length, loading: false, loadingMore: false, failed: false }
          )
          break
        }
        case 'communityPostCreated':
          updateCommunityPosts((prev) => (prev == null || prev.id !== msg.id ? prev : { ...prev, posting: false, posted: prev.posted + (msg.ok ? 1 : 0) }))
          if (!msg.ok) showToast(COMMUNITY_ERROR.createPost, { tone: 'error' })
          break
        case 'communityPostLiked':
          updateCommunityPosts((prev) => {
            if (prev == null || prev.id !== msg.id) return prev
            const liking = prev.liking.filter((p) => p !== msg.postId)
            if (!msg.ok) return { ...prev, liking }
            // only a change counts: a first page read since may already carry the service's count
            const posts = prev.posts.map((p) => (p.id === msg.postId && p.likedByMe !== msg.liked ? { ...p, likedByMe: msg.liked, likes: Math.max(0, p.likes + (msg.liked ? 1 : -1)) } : p))
            return { ...prev, liking, posts }
          })
          if (!msg.ok) showToast(COMMUNITY_ERROR.likePost, { tone: 'error' })
          break
        case 'communityActionFailed':
          if (msg.action === 'fetchPosts') updateCommunityPosts((prev) => (prev == null || prev.id !== msg.id ? prev : { ...prev, loading: false, loadingMore: false, failed: prev.posts.length === 0 }))
          // a failed delete releases that announcement only; the others still being deleted stay so
          if (msg.action === 'deletePost')
            updateCommunityPosts((prev) => (prev == null || prev.id !== msg.id ? prev : { ...prev, deleting: msg.postId == null ? [] : prev.deleting.filter((p) => p !== msg.postId) }))
          if (msg.action !== 'fetch') showToast(COMMUNITY_ERROR[msg.action], { tone: 'error' })
          // the card releases the buttons that waited on the action, and shows a failed read
          if (!UNRECORDED_COMMUNITY_ACTIONS.has(msg.action)) setCommunityError({ id: msg.id, message: COMMUNITY_ERROR[msg.action], action: msg.action })
          break
        case 'communityNotifications':
          setCommunityNotifications((prev) => (prev?.id === msg.id ? { id: msg.id, subscribed: msg.subscribed, busy: false } : prev))
          break
        case 'communityRequestSettled':
          answering.current.delete(msg.requestId)
          break
        case 'communityInvites':
          for (const list of msg.failed) showToast(INVITES_LOAD_ERROR[list], { tone: 'error' })
          // the requesters' names and faces, for their menu and the passport they open
          seedProfiles(memberProfiles(msg.requestsReceived.flatMap((g) => g.requests)))
          setCommunityInvites({ ...msg, invites: msg.invites.map(withSavedPicture), requestsSent: msg.requestsSent.map(withSavedPicture) })
          setPendingCount(msg.invites.length + msg.requestsReceived.reduce((n, g) => n + g.total, 0))
          // the section lists the communities with requests whose read succeeded: every other one shows none,
          // including one whose read failed, until the next read
          if (!msg.failed.includes('requestsReceived')) setRequestsReceived(Object.fromEntries(msg.requestsReceived.map((g) => [g.community.id, g.total])))
          break
        case 'communityJoinRequest': {
          // every copy of the community shows the request (or its cancel) at once
          const patch = (c: Community): Community => (c.id === msg.id ? { ...c, pendingRequestId: msg.requestId } : c)
          setCommunityCards((prev) => (prev[msg.id] != null ? { ...prev, [msg.id]: patch(prev[msg.id]) } : prev))
          setCommunities((prev) => (prev.some((c) => c.id === msg.id) ? prev.map(patch) : prev))
          if (communityBrowseRef.current.items.some((c) => c.id === msg.id)) updateCommunityBrowse((prev) => ({ ...prev, items: prev.items.map(patch) }))
          break
        }
        case 'communityInvitesCount':
          setPendingCount(msg.count)
          if (msg.received != null) setRequestsReceived(msg.received)
          break
        case 'communityMemberSection':
          // only the card open now
          if (msg.id !== detailWanted.current) break
          seedProfiles(memberProfiles(msg.members))
          setMemberSections((prev) => {
            const held = prev[msg.section]
            // a first page, or the list read again after a change, replaces it; a further page is
            // added, and one that failed leaves the rows as they are
            if (msg.page === 1 || msg.whole === true) return { ...prev, [msg.section]: msg }
            // a page asked for before the list was read again would leave out the rows in between
            if (held == null || held.failed === true || msg.page !== held.page + 1) return prev
            if (msg.failed === true) return { ...prev, [msg.section]: { ...held, loadingMore: false } }
            return { ...prev, [msg.section]: { ...msg, members: withMemberPage(held.members, msg.members) } }
          })
          break
        case 'communityMembers': {
          const current = communityMembersRef.current
          if (current == null || current.id !== msg.id) break
          // a page asked for before the list was read again would leave out the rows in between
          if (msg.whole !== true && msg.page !== 1 && msg.page !== communityMembersPage.current + 1) break
          // a read that failed leaves the list as it is
          if (msg.failed === true) {
            const none = communityMembersPage.current === 0
            updateCommunityMembers((prev) => (prev == null || prev.id !== msg.id ? prev : { ...prev, loading: false, loadingMore: false, ...(none ? { failed: true } : {}) }))
            break
          }
          communityMembersPage.current = msg.page
          // the members' names, faces and name colours, for the rows, the member menu and the passport
          seedProfiles(memberProfiles(msg.members))
          updateCommunityMembers((prev) => {
            if (prev == null || prev.id !== msg.id) return prev
            const members = msg.page === 1 || msg.whole === true ? msg.members : withMemberPage(prev.members, msg.members)
            return { id: prev.id, members, total: msg.total, loading: false, loadingMore: false }
          })
          break
        }
        case 'invitableCommunities':
          if (msg.address !== invitableWanted.current) break
          if (msg.failed === true) showToast(INVITABLE_FAILED, { tone: 'error' })
          setInvitable(msg)
          break
        case 'communityInviteSent':
          showToast(msg.ok ? INVITE_SENT : INVITE_FAILED, msg.ok ? {} : { tone: 'error' })
          break
        case 'communityPlaceOptions':
          if (placeOptionsWanted.current !== (msg.communityId ?? '')) break
          setCommunityPlaceOptions(msg)
          break
        case 'communitySaveResult': {
          if (!communitySaveInFlight.current) break
          communitySaveInFlight.current = false
          setCommunitySave({ status: 'done', result: msg })
          const pending = pendingCommunityPicture.current
          pendingCommunityPicture.current = null
          if (msg.mode === 'update' && msg.id != null && pending?.id === msg.id) showSavedPicture(pending.id, pending.picture)
          // a save reloads the grid: a new or changed community may
          // join, leave or move in the grid
          if (msg.id != null && communityBrowsePage.current > 0) loadCommunityBrowse(communityBrowseRef.current.search)
          break
        }
        case 'communityDeleted':
          setDeletedCommunity(msg.id)
          dropCommunity(msg.id)
          break
        case 'communityDetail':
          // only the card open now: a re-read for a card already closed must not replace its detail
          if (msg.id !== detailWanted.current) break
          setCommunityDetail(msg)
          // the photos are those taken at the card's places: read with the first detail, and again
          // when a later one lists other places (one linked or removed)
          {
            const placeIds = msg.places.map((p) => p.id).join(',')
            if (communityPhotosPlaces.current !== placeIds) {
              communityPhotosPlaces.current = placeIds
              startCommunityPhotos(msg.id, placeIds !== '')
            }
          }
          break
        case 'communityPhotos': {
          const current = communityPhotosRef.current
          // only the page asked for last, for the card open now
          if (current == null || current.id !== msg.id || msg.offset !== communityPhotosAsked.current) break
          communityPhotosAsked.current = -1
          if (msg.failed === true) {
            // a further page that failed leaves the ones held; the grid's end offers to read it again
            updateCommunityPhotos((prev) => (prev == null ? prev : { ...prev, loading: false, loadingMore: false, failed: prev.photos.length === 0, moreFailed: prev.photos.length > 0 }))
            break
          }
          communityPhotosNext.current = msg.offset + COMMUNITY_PHOTOS_PAGE
          updateCommunityPhotos((prev) => {
            if (prev == null) return prev
            // a photo taken since the last page shifts the list: each is kept once
            const photos = msg.offset === 0 ? msg.photos : [...prev.photos, ...msg.photos.filter((p) => !prev.photos.some((q) => q.id === p.id))]
            // an empty page ends the list whatever the count says, so the end never asks forever
            const done = msg.photos.length === 0 || communityPhotosNext.current >= msg.total
            return { ...prev, photos, total: msg.total, loading: false, loadingMore: false, done, failed: false }
          })
          break
        }
        case 'events':
        case 'eventAttending':
        case 'eventPlaces':
          // the Events page and the map both ask; each takes the answers to its own requests
          eventsData.onMessage(msg)
          receiveMapReply(msg)
          break
        case 'communityChannels': {
          // the user's communities, in the order they already have (new ones last)
          setCommunityConvos((prev) => {
            const next = msg.communities.map(withSavedPicture).map((c) => {
              const old = prev.find((p) => p.id === c.id)
              return old != null ? { ...old, name: c.name, thumbnail: c.thumbnail, role: c.role } : communityConversation(c)
            })
            const order = new Map(prev.map((c, i) => [c.id, i]))
            return next.sort((a, b) => (order.get(a.id) ?? Infinity) - (order.get(b.id) ?? Infinity))
          })
          // the communities the account had chats for are remembered: one gone from this list was
          // left (or the user removed) while no client of theirs was looking, and the store cannot
          // be listed, so this is where its history and settings go
          if (chatAccountRef.current != null) {
            const account = chatAccountRef.current
            const ids = msg.communities.map((c) => c.id)
            for (const id of readAccountList(PREF.chatKnownCommunities, account)) if (!ids.includes(id)) forgetCommunity(id)
            writeAccountList(PREF.chatKnownCommunities, account, ids)
          }
          // the shown community gone from the list (left from elsewhere): back to Nearby, as when
          // its removal arrives alone, or the Nearby header would front sends to the community
          const shownId = communityIdOf(channelRef.current)
          if (shownId != null && !msg.communities.some((c) => c.id === shownId)) {
            const key = communityChannel(shownId)
            setDmLines((prev) => {
              if (!(key in prev)) return prev
              const next = { ...prev }
              delete next[key]
              return next
            })
            setChannel('Nearby')
          }
          break
        }
        case 'communityChannelAdded': {
          const added = withSavedPicture(msg.community)
          setCommunityConvos((prev) => (prev.some((c) => c.id === added.id) ? prev.map((c) => (c.id === added.id ? { ...c, name: added.name, thumbnail: added.thumbnail, role: added.role } : c)) : [...prev, communityConversation(added)]))
          const account = chatAccountRef.current
          if (account != null) {
            const known = readAccountList(PREF.chatKnownCommunities, account)
            if (!known.includes(msg.community.id)) writeAccountList(PREF.chatKnownCommunities, account, [...known, msg.community.id])
          }
          break
        }
        case 'communityChannelRemoved':
          forgetCommunity(msg.id)
          break
        case 'communityOnlineMembers':
          setCommunityConvos((prev) => prev.map((c) => (c.id === msg.id ? { ...c, members: dedupeMembers(msg.members) } : c)))
          break
        case 'communityPresence':
          // only a list already asked for is kept up to date; any other update changes nothing
          setCommunityConvos((prev) => {
            const i = prev.findIndex((c) => c.id === msg.communityId)
            const c = i < 0 ? undefined : prev[i]
            if (c?.members == null) return prev
            const same = (m: CommunityMember): boolean => m.address.toLowerCase() === msg.member.address.toLowerCase()
            // the update names the member only: the role stays the listed one, if they were listed
            const listed = c.members.find(same)
            const rest = c.members.filter((m) => !same(m))
            const members = msg.online ? [...rest, listed != null ? { ...msg.member, role: listed.role } : msg.member] : rest
            return prev.map((p, j) => (j === i ? { ...c, members } : p))
          })
          break
        case 'mapState':
          setMapParcel({ x: msg.x, y: msg.y })
          break
        case 'playerPose': {
          // Mutate the ref instead of setState: this arrives ~20/s and the minimap reads
          // it from a RAF loop, so it must not drive React renders.
          poseRef.current = { x: msg.x, z: msg.z, yaw: msg.yaw, camYaw: msg.camYaw }
          // The parcel is state, but only changes on a boundary crossing: returning `prev`
          // unchanged makes React skip the render.
          const px = Math.floor(msg.x / PARCEL_METERS)
          const py = Math.floor(msg.z / PARCEL_METERS)
          setMapParcel((prev) => (prev.x === px && prev.y === py ? prev : { x: px, y: py }))
          break
        }
        case 'consoleReply': {
          const own = ownConsoleCommands.current.indexOf([msg.command, ...msg.args].join(' '))
          if (own >= 0) {
            ownConsoleCommands.current.splice(own, 1)
            if (!msg.ok) showToast(formatConsoleReply(msg.command, msg.args, msg.output), { tone: 'error' })
            break
          }
          // Command feedback: a local "DCL System" line, never broadcast (same shape as pushSystemMessage).
          setMessages((prev) =>
            [
              ...prev,
              { sender: '', message: formatConsoleReply(msg.command, msg.args, msg.output), channel: 'Nearby', messageId: '', id: chatId.current++, ts: Date.now() }
            ].slice(-MAX_CHAT_LINES)
          )
          break
        }
        case 'realmInfo':
          setSatelliteView(msg.satelliteView)
          setRealmName(msg.realm)
          // from the report the minimap reads Genesis City from, so the two cannot disagree
          setLinkRealm(msg.preview === true ? null : isGenesisSatelliteView(msg.satelliteView) ? DEFAULT_REALM : worldOfRealm(msg.realm))
          setArrivedRealm(null)
          break
        case 'homeScene':
          setHome({ realm: msg.realm === DEFAULT_REALM ? null : msg.realm, parcel: `${msg.parcel.x},${msg.parcel.y}`, pinned: msg.pinned })
          setCanPinHome(msg.pinnable)
          break
        case 'travelResult': {
          // A travel chat's /goto asked for answers in chat, in place of the travel notice; a ban's
          // refusal keeps its own dialog and has no line.
          const reply = gotoReplies.current.get(msg.travelId)
          const banned = !msg.ok && msg.message === PLATFORM_BANNED_REFUSAL
          if (reply != null) {
            gotoReplies.current.delete(msg.travelId)
            if (!banned) pushSystemMessageRef.current(msg.ok ? reply.ok : reply.failed(msg.message ?? 'unknown error'))
          }
          // a teleport inside the realm: no realm was left, and no loader shown
          if (msg.travelId < 0) break
          if (msg.ok) {
            travelCount.traveled()
            setArrivedRealm(msg.realm)
          }
          if (msg.travelId !== travelSeq.current) break
          setTravellingTo(null)
          if (!msg.ok) {
            if (banned) setBanRefusedTravel(true)
            else if (reply == null) setTravelError(`Couldn't travel to "${msg.realm}": ${msg.message ?? 'unknown error'}`)
          }
          if (lobbyRef.current) {
            if (msg.ok) setLobby(false)
            else setDestinationPicked(false)
          }
          break
        }
        case 'lobbyStageReady':
          setLobbyStageReady(true)
          setAvatarLoaded(true)
          break
        case 'lobbyStagePresets': {
          const ids = knownStagePresets(msg.ids)
          if (ids.length === 0) break
          if (getPref(PREF.lobbyStageOffered) !== JSON.stringify(ids)) setPref(PREF.lobbyStageOffered, JSON.stringify(ids))
          setLobbyStageOffered((current) => (current.length === ids.length && current.every((id, i) => id === ids[i]) ? current : ids))
          break
        }
        case 'signinStageReady':
          setSigninStageReady(true)
          break
        case 'passportPreviewState':
          setPassportPreviewState({ id: msg.id, state: msg.state })
          break
        case 'avatarPreviewReady':
          previewReadyFallback.clear()
          if (previewOpen.current) setAvatarPreviewReady(true)
          break
        case 'minimapReady':
          minimapReadyFallback.clear()
          if (minimapCamera.current.expected) setMinimapCameraReady(true)
          break
        case 'welcome': {
          // an answer to an ask from before a sign-out is the signed-out account's: no page of a
          // sign-in since, even one already submitted, and none of its pick. One from a bridge
          // that echoes no tag counts while a sign-in is submitted.
          if (msg.ask !== undefined ? msg.ask !== signOuts.current : !submittedRef.current) break
          const login = resolvedLogin.current
          if (login != null) {
            resolvedLogin.current = null
            reportLogin(login, msg.newProfile)
          }
          // ACCEPT AND PLAY's pick accepted the terms already, and a /hud_login's sign-in stands
          // for them too (lib/hudAutomation.ts): the page is answered, with the pick's name. A
          // first login deploys its profile under the pick's name, so without one a /hud_login
          // fails here and the page shows, as it would to a person.
          const hudLogin = hudLoginPending.current
          if (hudLogin != null) {
            hudLogin.welcomeAwaited = false
            setHudLoginTick((n) => n + 1)
            if (msg.newProfile && guestPick.current == null) settleHudLogin(new Error('the account has no profile yet: a first login needs --name and --look (/hud_logout, then sign in again with them)'))
          }
          // An existing account has no terms step: it accepted them where it was made, so they are
          // answered for it here; only a new account is asked.
          const chosen: { name?: string } | null =
            MOCK_HOLD === 'welcome' ? null : (guestPick.current ?? (hudLoginPending.current != null || !msg.newProfile ? {} : null))
          guestPick.current = null
          if (chosen == null || (!msg.terms && !msg.newProfile)) setWelcomePending(false)
          // native, which launches itself, holds a link's world for the terms, and for a realm its
          // rule does not trust (src/lib.rs): either way the link is released by travelling there
          if ((msg.terms || realmHeld.current) && driver.launch == null && welcomeLink.current != null) heldDest.current = welcomeLink.current
          if (!msg.terms) termsOk.current = true
          if (!msg.terms && !msg.newProfile) {
            releaseLinkRef.current()
            break
          }
          // a new profile's name shows on the page; the profile is otherwise first pulled on world entry
          if (msg.newProfile && !fetchedRef.current.has('getProfile')) {
            fetchedRef.current.add('getProfile')
            driver.send({ kind: 'getProfile' })
          }
          welcomeRef.current = { terms: msg.terms, newProfile: msg.newProfile }
          if (!msg.terms) termsOk.current = true
          // with the name, so the engine deploys the new profile it holds for the welcome page
          if (chosen != null) {
            setWelcomeSaving(true)
            setWelcomeError(null)
            // the name is a new profile's (the page's own accept passes one only then): an
            // existing account's profile keeps its name and is not deployed again
            driver.send({ kind: 'acceptWelcome', name: msg.newProfile ? chosen.name : undefined })
            break
          }
          screenViewed(msg.newProfile ? 'AVATAR_NAMING' : 'WELCOME')
          if (msg.newProfile && !onboardingReported.current) {
            onboardingReported.current = true
            track('new_account_onboarding_started')
            track('avatar_selection_screen')
          }
          setWelcome({ terms: msg.terms, newProfile: msg.newProfile })
          break
        }
        case 'welcomeAccepted': {
          setWelcomeSaving(false)
          setWelcomePending(false)
          if (!msg.ok) {
            setWelcomeError(msg.error ?? 'Saving failed')
            // a /hud_login ends here, on the page that shows the error
            settleHudLogin(new Error(`accepting the welcome page failed: ${msg.error ?? 'Saving failed'}`))
            // an accept answered for the player (a /hud_login's pick) failed: the page shows, with the error
            if (welcomeRef.current != null) setWelcome((w) => w ?? welcomeRef.current)
            break
          }
          releaseLinkRef.current()
          termsOk.current = true
          setWelcome(null)
          // the profile read for the page (a new account's) still holds the name it offered: the accept
          // deployed the one the player chose, so read it again, or the Me panel keeps the offered one.
          // The bridge answers profile reads one at a time, in order (bridge-scene domains/profile.ts),
          // so a first read still in flight can't land after this one.
          if (fetchedRef.current.has('getProfile')) driverRef.current?.send({ kind: 'getProfile' })
          if (welcomeRef.current?.newProfile) {
            screenViewed('AUTH_DEPLOY_SUCCESS')
            track('profile_finalized')
            // A new account made here goes straight in, to its home (Genesis Plaza), not to the lobby. A
            // link's destination was released above; a /hud_login picks its own from the lobby.
            if (heldDest.current === undefined && welcomeLink.current == null && hudLoginPending.current == null) pickDestinationRef.current(null)
          }
          welcomeRef.current = null
          break
        }
        case 'sceneInfo':
          setSceneTitle(msg.title)
          setScenePlace(msg.parcel == null ? null : { parcel: `${msg.parcel.x},${msg.parcel.y}`, realm: msg.realm ?? '' })
          {
            // Donate's place changes with the scene, not with each parcel crossed inside it (the bridge reports
            // every parcel), so the host is asked once per scene; a parcel with no scene names none.
            const sceneKey = donateSceneKey(msg)
            if (sceneKey !== donateSceneRef.current) {
              donateSceneRef.current = sceneKey
              const place = sceneKey ? donatePlaceOf(msg) : null
              setDonatePlaceKey(place ? JSON.stringify(place) : null)
            }
          }
          // Leaving a scene forgets its visit answers (a neighbour's are kept until the player leaves
          // that one); the used permissions and the badge are the current scene's only.
          if (msg.scene !== currentScene.current) {
            const left = currentScene.current
            if (left != null) {
              setVisitAnswers((u) => u.filter((e) => e.scene !== left))
              for (const key of answeredPermissions.current.keys()) {
                if (key.startsWith(`${left}|`)) answeredPermissions.current.delete(key)
              }
            }
            currentScene.current = msg.scene
            setSceneHash(msg.scene)
            setTriggeredPermissions([])
            setRefusedTypes([])
            setSeenDenied([])
            setPermissionRules(null)
            skipRefusal.current.clear()
          }
          if (msg.title !== '' && msg.parcel != null && msg.realm && !msg.preview && (msg.genesis || msg.realm.includes('.'))) {
            const key = `${msg.realm}|${msg.title}`
            if (key !== visitedTitle.current) {
              visitedTitle.current = key
              recordVisit({ realm: msg.realm, genesis: msg.genesis === true, parcel: msg.parcel }).catch(() => undefined)
            }
          }
          break
        case 'placesAt':
        case 'placeSearch':
        case 'placeLike':
        case 'placeFavorite':
        case 'placePhotos':
          receiveMapReply(msg)
          break
        case 'mapPlayers':
          nearbyPlayers.receive(msg.players)
          break
        case 'mapPins':
          mapPins.receive(msg.pins)
          break
        case 'gallery':
        case 'galleryWrite':
        case 'galleryWearables':
        case 'externalUrlOpened':
        case 'platformBanChecked':
        case 'satelliteTile':
        case 'place':
        case 'worldAccess':
        case 'giftingPage':
        case 'featureFlags': {
          const resolve = bridgePendingRef.current.get(msg.requestId)
          bridgePendingRef.current.delete(msg.requestId)
          resolve?.(msg)
          break
        }
        case 'galleryPhoto':
          setGalleryMetas((prev) => ({ ...prev, [msg.id]: msg.meta }))
          break
        case 'permissionRequest': {
          const remembered = answeredPermissions.current.get(`${msg.scene}|${msg.ty}`)
          if (typeof remembered === 'boolean') {
            driverRef.current?.send({ kind: 'permissionResolve', id: msg.id, ty: msg.ty, allow: remembered, level: 'visit', scene: msg.scene, realm: msg.realm })
            break
          }
          setPermissionQueue((q) => (q.some((r) => r.id === msg.id) ? q : [...q, msg]))
          break
        }
        case 'permissionWithdrawn':
          setPermissionQueue((q) => q.filter((r) => r.id !== msg.id))
          break
        case 'permissionUsed':
          if (msg.inForce != null) {
            setPermissionsInForce((f) => {
              const rest = f.filter((e) => !(e.scene === msg.scene && e.ty === msg.ty))
              if (!msg.inForce) return rest.length === f.length ? f : rest
              return rest.length === f.length ? [...f, { scene: msg.scene, ty: msg.ty }] : f
            })
            break
          }
          // a neighbouring scene's or a portable's use is not this scene's
          if (msg.scene !== currentScene.current) break
          setTriggeredPermissions((t) => {
            const same = t.find((e) => e.scene === msg.scene && e.ty === msg.ty)
            if (same?.allowed === msg.allowed) return t
            return [...t.filter((e) => e !== same), { scene: msg.scene, ty: msg.ty, allowed: msg.allowed }]
          })
          if (!msg.allowed && !skipRefusal.current.delete(`${msg.scene}|${msg.ty}`)) {
            setRefusedTypes((r) => (r.includes(msg.ty) ? r : [...r, msg.ty]))
          }
          break
        case 'permissionRules': {
          const { kind: _kind, ...rules } = msg
          if (msg.scene === currentScene.current) setPermissionRules(rules)
          break
        }
        case 'worldPasswordRequest':
          setWorldPassword(msg)
          break
        case 'worldPasswordWithdrawn':
          setWorldPassword(null)
          break
        case 'itemPurchaseRequest':
          // answered here, on receipt: the engine holds the scene's call until it is. The bridge
          // sends an unanswered request again to a page that says hello; each is answered once.
          if (lastItemPurchase.current === msg.id) break
          lastItemPurchase.current = msg.id
          answerItemPurchase(msg, (id, state) => driverRef.current?.send({ kind: 'itemPurchaseState', id, state }), hostRef.current.purchaseSceneItem)
          break
        case 'shopRequest':
          // each request is decided once, whoever relays it again
          if (lastShopRequest.current === msg.id) break
          lastShopRequest.current = msg.id
          setShopAsk(msg)
          break
        case 'platformBan':
          setPlatformBan(msg.ban.banned ? msg.ban : null)
          if (!msg.ban.banned) setBanConfirmed(false)
          break
        case 'autoGraphics':
          setAutoGraphicsNotice({ ...msg.notice, id: ++autoGraphicsSeq.current })
          break
        case 'sceneBan':
          setSceneBan(msg.ban.scope)
          break
        case 'portables': {
          const before = portableStates.current
          portableStates.current = new Map(msg.portables.map((p) => [portableKey(p), p.state]))
          if (playerReadyRef.current) {
            if (portableToasts.current && before != null) toastPortableChanges(before, msg.portables)
            portableToasts.current = true
          }
          setPortables(msg.portables)
          break
        }
      }
    })
    // a bridge that answered before this subscription (or a driver with no bridge to wait for)
    if (typeof driver.bridgeReady !== 'function' || driver.bridgeReady()) setBridgeAnswered(true)

    // Same-domain SSO: an identity in this origin's localStorage (written by the auth site)
    // means the user is already signed in — no engine query, no polling. Returning from the
    // auth-site redirect lands here too, with the identity already present.
    // An unattended run (the host's `unattendedRun`) never looks at what is stored: it signs in with
    // its own identity (the auto-login effect below), so no stored account is read, shown or used.
    if (boot.current.autoLogin !== 'unattended') {
      // Show "Jump in" only when the ENGINE has a usable previous login. Gating on the stored SSO
      // identity alone showed a Jump-in button that couldn't actually log in (the engine reuses its
      // own saved login via loginPrevious; there is no log-in-with-raw-identity surface), so a stale
      // localStorage entry would strand the user on a button that throws. The driver folds both
      // signals together (engine saved login + SSO) into getPreviousLogin().
      const login = getLogin().catch(() => null)
      const signOut = signOuts.current
      void login.then((read) => {
        // a sign-out since cleared what the read would bring back
        if (signOuts.current !== signOut) return
        // a /hud_login that came first holds the stored sign-in: the read is what goes back if
        // the engine refuses that sign-in, never a replacement for it
        const owned = hudStored.current
        if (owned == null) setStored(read)
        else owned.replaced = read
      })
      // an auto-login boot (?guest=1) goes straight in: nothing to pick, the splash stays up
      const screen = (stored: boolean): void => {
        if (boot.current.autoLogin == null) setStatus(stored ? 'reuse-login-or-new' : 'sign-in-or-guest')
      }
      // nor does the engine's answer bring a signed-out account back to the start page
      driver
        .getPreviousLogin()
        .then((r) => {
          if (signOuts.current !== signOut) return
          setPrevUserId(r.userId)
          screen(Boolean(r.userId))
        })
        .catch(() => login.then((l) => signOuts.current === signOut && screen(l != null)))
    }

    return () => {
      off()
      setMapTransport(null)
      nearbyPlayers.setTransport(null)
      mapPins.clear()
      driver.dispose()
      driverRef.current = null
    }
    // createDriver is stable; run-once.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  // Watch engine boot: the engine autostarts on mount, so poll until it can take commands, then stop.
  // Drivers without an engine (mock/tests) report ready immediately.
  useEffect(() => {
    const driver = driverRef.current
    if (driver == null || typeof driver.engineReady !== 'function') {
      setEngineReady(true)
      setAvatarLoaded(true)
      setLoadProgress(100)
      return
    }
    if (driver.engineReady()) {
      setEngineReady(true)
      setLoadProgress(100)
      return
    }
    const id = setInterval(() => {
      const d = driverRef.current
      setLoadProgress(d?.loadProgress?.() ?? 0)
      setLoadStep(d?.loadStep?.() ?? null)
      if (d?.engineReady?.() === true) {
        setEngineReady(true)
        setLoadProgress(100)
        setLoadStep(null)
        clearInterval(id)
      }
    }, 200)
    return () => clearInterval(id)
  }, [])

  // Runtime engine crashes (heartbeat stall) are detected by the bundle's watchdog and surfaced to us
  // directly (the engine's own crash overlay is hidden behind react-web's HUD).
  useEffect(() => {
    // Same-document engine (no iframe): the crash watchdog in engine/boot.js calls this directly
    // instead of rendering any overlay — React owns the error UI.
    const w = window as Window & {
      __onEngineCrash?: (message: string, source: string) => void
      __onScenePolicyMissing?: (message: string) => void
    }
    w.__onEngineCrash = (message) => {
      setFatalError((prev) => prev ?? { message: message || 'The engine stopped responding.', source: 'runtime' })
    }
    w.__onScenePolicyMissing = (message) => showToast(message, { tone: 'error' })
    return () => {
      delete w.__onEngineCrash
      delete w.__onScenePolicyMissing
    }
  }, [])

  // Cancel the boot-panic poll on unmount — the one self-scheduling timer in this hook.
  useEffect(() => () => { if (pollTimer.current) clearTimeout(pollTimer.current) }, [])

  // On world-entry, pull the profile (top-bar chip) and notifications (so the unread badge
  // shows immediately, not only after the panel is first opened). Marked fetched once.
  useEffect(() => {
    if (!playerReady) return
    if (!fetchedRef.current.has('getProfile')) {
      fetchedRef.current.add('getProfile')
      driverRef.current?.send({ kind: 'getProfile' })
    }
    if (!fetchedRef.current.has('getNotifications')) {
      fetchedRef.current.add('getNotifications')
      driverRef.current?.send({ kind: 'getNotifications' })
    }
  }, [playerReady])

  // The host can open commerce in the startup lobby before the usual world-entry profile read.
  // Use the accepted address when the login supplied it, with the engine's own profile as a fallback.
  const commerceAccount = acceptedLogin == null ? null : acceptedLogin.address ?? profile?.address ?? null
  useEffect(() => listenForShellCommerce(commerceAccount), [commerceAccount])
  useEffect(() => {
    if (!inShell || acceptedLogin == null || acceptedLogin.address != null || fetchedRef.current.has('getProfile')) return
    fetchedRef.current.add('getProfile')
    driverRef.current?.send({ kind: 'getProfile' })
  }, [acceptedLogin])

  // The closed community chats are the account's: read when it is known, written on each change.
  const chatAccount = profile?.address.toLowerCase() ?? null
  chatAccountRef.current = chatAccount
  useEffect(() => {
    setClosedCommunities(new Set(chatAccount == null ? [] : readAccountList(PREF.chatClosedCommunities, chatAccount)))
  }, [chatAccount])
  // The community chats open from the start (the Communities page lists more). Asked
  // for once the account is known, so its closed chats are closed from the first list (the engine
  // never listens to them) and a close made before the profile is not lost.
  useEffect(() => {
    if (!playerReady || chatAccount == null) return
    if (!fetchedRef.current.has('getCommunityChannels')) {
      fetchedRef.current.add('getCommunityChannels')
      driverRef.current?.send({ kind: 'getCommunityChannels' })
    }
  }, [playerReady, chatAccount])
  const setCommunityClosed = useCallback((id: string, closed: boolean) => {
    setClosedCommunities((prev) => {
      if (prev.has(id) === closed) return prev
      const next = new Set(prev)
      if (closed) next.add(id)
      else next.delete(id)
      if (chatAccount != null) writeAccountList(PREF.chatClosedCommunities, chatAccount, [...next])
      return next
    })
  }, [chatAccount])
  // What the engine listens to: the open community chats. Sent whenever that set changes.
  const openCommunityIds = useMemo(() => communityConvos.filter((c) => !closedCommunities.has(c.id)).map((c) => c.id).sort().join(','), [communityConvos, closedCommunities])
  useEffect(() => {
    if (!playerReady) return
    driverRef.current?.send({ kind: 'setCommunityChannels', ids: openCommunityIds === '' ? [] : openCommunityIds.split(',') })
  }, [openCommunityIds, playerReady])
  // The shown community tab follows community chat's state (the private chat room, the server's
  // message router in it), as a DM tab follows its partner's: one watch, while it is shown.
  useEffect(() => {
    const key = channel
    if (!chatOpen || communityIdOf(key) == null) return
    driverRef.current?.send({ kind: 'dmWatch', address: key, on: true })
    return () => driverRef.current?.send({ kind: 'dmWatch', address: key, on: false })
  }, [chatOpen, channel])

  // Inject a local "DCL System" line (empty sender → rendered as the system member) for command
  // feedback (/help, /goto usage, /commands output) that must NOT be broadcast to other players.
  const pushSystemMessage = useCallback((message: string) => {
    setMessages((prev) =>
      [...prev, { sender: '', message, channel: 'Nearby', messageId: '', id: chatId.current++, ts: Date.now() }].slice(-MAX_CHAT_LINES)
    )
  }, [])
  pushSystemMessageRef.current = pushSystemMessage

  // A realm change from the HUD: the loader shows from the request until the engine reports the
  // outcome (it validates the destination before leaving the current realm).
  const travel = useCallback((msg: ChangeRealmRequest | (TeleportRequest & { realm: string })) => {
    setLobbyOpen(false)
    const travelId = ++travelSeq.current
    for (const id of gotoReplies.current.keys()) {
      if (id < 0) continue
      gotoReplies.current.delete(id)
      pushSystemMessageRef.current(GOTO_CANCELED)
    }
    setTravellingTo(msg.realm)
    driverRef.current?.send({ ...msg, travelId })
    return travelId
  }, [])
  const changeRealm = useCallback((realm: string) => void travel({ kind: 'changeRealm', realm }), [travel])
  const dismissTravelError = useCallback(() => setTravelError(null), [])
  const dismissBanRefusedTravel = useCallback(() => setBanRefusedTravel(false), [])

  // Reload the scene under the player: the `/reload` chat command and the minimap menu's Reload Scene.
  const reloadScene = useCallback(() => {
    driverRef.current?.send({ kind: 'reloadScene' })
    // the reloaded scene starts afresh, so this visit's answers and uses go too
    answeredPermissions.current.clear()
    setVisitAnswers([])
    setTriggeredPermissions([])
    setRefusedTypes([])
    setSeenDenied([])
    skipRefusal.current.clear()
  }, [])

  // Chat's /goto and /goto-local: the destination becomes one request to the
  // engine, and the command's answer is posted when that request ends.
  // Genesis City advertises its map and a world goes by its name; any other realm (a scene
  // preview, a realm of its own, one not reported yet) is neither.
  const hereRef = useRef<GotoHere>({ kind: 'other', realm: null, parcel: mapParcel, heading: null })
  // During a travel and right after it the realm is the one travelled to, whatever the last report
  // says, when its address tells its kind: Genesis City's own, or a world's. Any other address
  // says nothing (Genesis City is reached by more than one): the reports decide once the travel has
  // ended, and until then the realm is of no known kind.
  const headedTo = travellingTo ?? arrivedRealm
  const headedWorld = worldOfRealm(headedTo ?? '')
  const headed = headedTo === DEFAULT_REALM ? 'genesis' : headedWorld != null ? 'world' : null
  const reported = headed == null && travellingTo == null
  const world = headed === 'world' ? headedWorld : reported ? worldOfRealm(realmName ?? '') : null
  const genesis = headed != null ? headed === 'genesis' : reported && isGenesisSatelliteView(satelliteView)
  hereRef.current = { kind: genesis ? 'genesis' : world != null ? 'world' : 'other', realm: world, parcel: mapParcel, heading: travellingTo }
  const goto = useCallback(
    async (target: GotoTarget, local: boolean) => {
      // no engine to ask: nothing would answer
      if (driverRef.current == null) {
        pushSystemMessage('🔴 Error running command.')
        return
      }
      const asked = ++gotoSeq.current
      let destination = target
      if (target.random || target.crowd) {
        const signOut = signOuts.current
        // signed out while the busiest scene was read: the command is that session's. Another
        // /goto typed meanwhile: the later one is where the player means to go
        const stale = (): boolean => signOuts.current !== signOut || gotoSeq.current !== asked
        try {
          destination = { ...target, parcel: target.random ? randomParcel() : await fetchCrowd() }
        } catch (e) {
          console.warn('[chat] /goto crowd', e)
          if (!stale()) pushSystemMessage('🔴 Error running command.')
          return
        }
        if (stale()) return
      }
      const plan = resolveGoto(destination, local, hereRef.current, DEFAULT_REALM)
      if (plan.kind === 'reply') {
        pushSystemMessage(plan.message)
        return
      }
      const { spawnPoint } = plan
      if (plan.kind === 'teleport') {
        const travelId = --gotoTeleportSeq.current
        for (const id of gotoReplies.current.keys()) if (id < 0) gotoReplies.current.delete(id)
        gotoReplies.current.set(travelId, { ok: plan.reply, failed: (reason) => `🔴 Error: ${reason}` })
        driverRef.current?.send({ kind: 'teleport', x: plan.x, y: plan.y, spawnPoint, travelId })
        return
      }
      const travelId = travel(plan.parcel == null ? { kind: 'changeRealm', realm: plan.realm, spawnPoint } : { kind: 'teleport', realm: plan.realm, ...plan.parcel, spawnPoint })
      const { world } = plan
      gotoReplies.current.set(travelId, {
        ok: plan.reply,
        failed: (reason) => {
          // a travel the session did not ask for took this one's place (the bridge's own words)
          if (reason.startsWith('superseded')) return GOTO_CANCELED
          // the worlds server has no such world; any other refusal is told in the engine's words
          if (world != null && /\b404\b/.test(reason)) return `🔴 Error: The world ${world} doesn't exist or not reachable!`
          return `🔴 Error: ${reason}`
        }
      })
    },
    [pushSystemMessage, travel]
  )

  const playUiSound = useCallback((sound: UiSound) => {
    const driver = driverRef.current
    // Messages sent before the bridge scene answers are held and then sent together: a sound from
    // the sign-in screens would be heard late, all of them at once.
    if (driver == null || (typeof driver.bridgeReady === 'function' && !driver.bridgeReady())) return
    if (REPEATING_SOUNDS.has(sound) && !soundDue(soundAtRef.current, sound)) return
    driver.send({ kind: 'playUiSound', sound })
  }, [])

  // Chat send doubles as the slash-command interceptor (parity with bevy-ui-scene's `sendChatMessage`):
  // a recognized `/command` never reaches other players — it teleports, reloads, runs an engine console
  // command, or echoes a system message. Anything else is sent as a normal Nearby message.
  const sendChat = useCallback(
    (text: string) => {
      const cmd = parseChatCommand(text)
      // The engine reports normal sends. A slash command handled in the HUD never reaches its chat producer.
      if (cmd.kind !== 'send' && driverRef.current != null) {
        const channel = channelRef.current
        const community_id = communityIdOf(channel)
        const is_private = channel !== 'Nearby' && community_id == null
        track('Chat Message Sent', {
          length: Array.from(text.trim()).length,
          channel: is_private ? 'private' : 'nearby',
          is_command: true,
          is_private,
          is_mention: text.includes('@'),
          origin: 'chat',
          ...(community_id != null && { community_id })
        })
      }
      switch (cmd.kind) {
        case 'send':
          if (cmd.text) {
            driverRef.current?.send({ kind: 'sendChat', message: cmd.text, channel: channelRef.current })
            if (sendSoundEnabled()) playUiSound('chatSend')
          }
          break
        case 'goto':
          void goto(cmd.target, cmd.local)
          break
        case 'reload':
          reloadScene()
          break
        case 'debug':
          requestDebugPanel(cmd.target, pushSystemMessage)
          break
        case 'commands':
          driverRef.current?.send({ kind: 'consoleCommand', command: 'help' })
          break
        case 'console': {
          // The typed line goes to the engine whole, so the engine splits it by its one rule
          // (quotes, escapes, a rest-of-line argument). Both HUD hosts install the function.
          const run = (window as Window & { engine_console_command?: (line: string) => Promise<string> }).engine_console_command
          if (run == null) {
            pushSystemMessage('The engine console is not available.')
            break
          }
          const reply = (output: unknown) =>
            pushSystemMessage(formatConsoleReply(cmd.command, cmd.hasArgs ? [cmd.line] : [], output instanceof Error ? output.message : String(output)))
          run(cmd.line).then(reply, reply)
          break
        }
        case 'system':
          pushSystemMessage(cmd.message)
          break
      }
    },
    [pushSystemMessage, goto, reloadScene, playUiSound]
  )

  // Toggle one exclusive panel (closing chat + all others); optionally run onOpen.
  // All exclusive (one-at-a-time) panel setters. Toggling one closes chat + the rest.
  const panelSetters = [setFriendsOpen, setSettingsOpen, setProfileOpen, setNotificationsOpen, setEmotesOpen, setBackpackOpen, setCommunitiesOpen, setMapOpen, setPlacesOpen, setEventsOpen, setShopOpen, setGalleryOpen, setCreateOpen]
  const exclusive = useCallback(
    (setSelf: React.Dispatch<React.SetStateAction<boolean>>, onOpen?: () => void) => {
      setChatOpen(false)
      panelSetters.forEach((set) => {
        if (set !== setSelf) set(false)
      })
      setSelf((o) => {
        if (!o && onOpen) onOpen()
        return !o
      })
    },
    // panelSetters are stable useState setters.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    []
  )
  // Shows one exclusive panel, closing chat + the rest; with none, closes them all. Never a toggle.
  const showOnly = useCallback(
    (setSelf: React.Dispatch<React.SetStateAction<boolean>> | null, onOpen?: () => void) => {
      setChatOpen(false)
      panelSetters.forEach((set) => {
        if (set !== setSelf) set(false)
      })
      setSelf?.((o) => {
        if (!o && onOpen) onOpen()
        return true
      })
    },
    // panelSetters are stable useState setters.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    []
  )
  const send = useCallback(
    (kind: 'getSettings' | 'getProfile' | 'getNotifications' | 'getEmotes' | 'getWearables' | 'getCommunities' | 'getMap') => {
      driverRef.current?.send({ kind })
    },
    []
  )
  // Cache catalog-style fetches: only request once per session. Equip/join/setSetting
  // re-emit fresh data through the relay, so we never need to re-pull on reopen. Avoids
  // hammering the catalyst every time a menu is reopened.
  const ensure = useCallback(
    (kind: 'getSettings' | 'getProfile' | 'getEmotes' | 'getWearables' | 'getOutfits' | 'getCommunities') => {
      if (fetchedRef.current.has(kind)) return
      fetchedRef.current.add(kind)
      driverRef.current?.send({ kind })
    },
    []
  )
  const loadLobbyEvents = eventsData.loadLobby
  const warmLobby = useCallback(() => {
    ensure('getCommunities')
    loadLobbyEvents()
  }, [ensure, loadLobbyEvents])
  const closeAllPanels = useCallback(() => {
    setChatOpen(false)
    setLobbyOpen(false)
    panelSetters.forEach((set) => set(false))
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  const toggleChat = useCallback(() => {
    panelSetters.forEach((set) => set(false))
    setChatOpen((o) => !o)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])
  // Opening chat (any path — sidebar, Enter, a queued mention) clears the unread badge, and the
  // shown DM tab's: its lines are on screen again, re-read in case any landed while it was closed.
  useEffect(() => {
    if (!chatOpen) return
    setChatUnread(0)
    const key = channelRef.current
    if (key === 'Nearby') {
      setNearbyUnread(0)
    } else {
      setConversations((prev) => prev.map((c) => (c.address === key ? { ...c, unread: 0 } : c)))
      showCommunity(key)
      driverRef.current?.send({ kind: 'dmHistory', address: key })
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [chatOpen])
  // A community tab shown: its counts are cleared, and who is online is asked for again (presence
  // while it was not shown is not relayed, and a social reconnect can miss some).
  const showCommunity = useCallback((key: string) => {
    const id = communityIdOf(key)
    if (id == null) return
    setCommunityConvos((prev) => prev.map((c) => (c.id === id ? { ...c, unread: 0, mention: false } : c)))
    driverRef.current?.send({ kind: 'getCommunityOnlineMembers', id })
  }, [])
  // Active, the panel shows its rail and the per-channel counts, so the sidebar's can go.
  const setChatActive = useCallback((active: boolean) => {
    chatActiveRef.current = active
    if (active) setChatUnread(0)
  }, [])
  // "Mention" from a profile card opens chat and queues the @name; Chat consumes it into its draft.
  const mentionInChat = useCallback((name: string) => {
    panelSetters.forEach((set) => set(false))
    setChatOpen(true)
    setPendingMention(name)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])
  const consumeMention = useCallback(() => setPendingMention(null), [])
  // A DM tab for `key` (lowercase wallet), added on first sight: the engine follows the partner's
  // state while the tab is open. Its lines load when it is shown.
  const ensureConversation = useCallback((key: string) => {
    if (openTabsRef.current.has(key)) return
    openTabsRef.current.add(key)
    setConversations((prev) => [...prev, { address: key, unread: 0, state: null, online: false }])
    driverRef.current?.send({ kind: 'dmWatch', address: key, on: true })
  }, [])
  // Selecting from the rail always opens an existing tab. Other entry points may create one.
  const selectChannel = useCallback((next: string, wasAlreadyOpen = true) => {
    const key = channelKey(next)
    if (driverRef.current != null) track('chat_conversation_opened', { was_already_open: wasAlreadyOpen })
    setChannel(key)
    if (key === 'Nearby') {
      setNearbyUnread(0)
    } else {
      setConversations((prev) => prev.map((c) => (c.address === key ? { ...c, unread: 0 } : c)))
      if (chatOpenRef.current) showCommunity(key)
      // with chat closed, opening it reads the tab
      if (chatOpenRef.current) driverRef.current?.send({ kind: 'dmHistory', address: key })
    }
  }, [showCommunity])
  const openCommunity = useCallback((community: CommunityChannel) => {
    const key = communityChannel(community.id)
    const wasOpen = communityConvosRef.current.some((c) => c.id === community.id) && !closedCommunitiesRef.current.has(community.id)
    setCommunityClosed(community.id, false)
    // right after joining, before the list has been re-read
    setCommunityConvos((prev) => (prev.some((c) => c.id === community.id) ? prev : [communityConversation(community), ...prev]))
    panelSetters.forEach((set) => set(false))
    setChatOpen(true)
    selectChannel(key, wasOpen)
    focusChatInput()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [setCommunityClosed, selectChannel])
  const closeCommunity = useCallback((id: string) => {
    const key = communityChannel(id)
    if (driverRef.current != null && !closedCommunities.has(id)) track('chat_conversation_closed')
    setCommunityClosed(id, true)
    setCommunityConvos((prev) => prev.map((c) => (c.id === id ? { ...c, unread: 0, mention: false, members: null, state: null } : c)))
    setDmLines((prev) => {
      if (!(key in prev)) return prev
      const next = { ...prev }
      delete next[key]
      return next
    })
    if (channelRef.current === key) setChannel('Nearby')
  }, [closedCommunities, setCommunityClosed])
  // Who a community members list leaves out: anyone blocked either way. (Nearby's list comes from
  // the engine without them, and without anyone banned from the scene.)
  const blockedEitherWay = useMemo(() => new Set([...knownBlocks.blocked, ...knownBlocks.blockedBy].map((a) => a.toLowerCase())), [knownBlocks])
  // The tabs shown, with the online count: not the local user, not anyone blocked either way.
  const communityConversations = useMemo(() => {
    return communityConvos
      .filter((c) => !closedCommunities.has(c.id))
      .map((c) => {
        const members = c.members?.filter((m) => m.address.toLowerCase() !== chatAccount && !blockedEitherWay.has(m.address.toLowerCase())) ?? null
        return { ...c, members, online: members?.length ?? 0 }
      })
  }, [communityConvos, closedCommunities, chatAccount, blockedEitherWay])
  const openConversation = useCallback((address: string) => {
    const key = channelKey(address)
    panelSetters.forEach((set) => set(false))
    setChatOpen(true)
    const wasOpen = openTabsRef.current.has(key)
    ensureConversation(key)
    selectChannel(key, wasOpen)
    focusChatInput()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])
  const closeConversation = useCallback((address: string) => {
    const key = channelKey(address)
    if (openTabsRef.current.delete(key) && driverRef.current != null) track('chat_conversation_closed')
    setConversations((prev) => prev.filter((c) => c.address !== key))
    setDmLines((prev) => {
      const next = { ...prev }
      delete next[key]
      return next
    })
    driverRef.current?.send({ kind: 'dmWatch', address: key, on: false })
    if (channelRef.current === key) setChannel('Nearby')
  }, [])
  const deleteHistory = useCallback((address: string) => {
    const key = channelKey(address)
    // Nearby is the HUD's own log: nothing is stored for it, so the clear is local
    if (key === 'Nearby') {
      setMessages([])
      setNearbyUnread(0)
      return
    }
    driverRef.current?.send({ kind: 'dmDelete', address: key })
    setDmLines((prev) => ({ ...prev, [key]: [] }))
    // a read queued before the delete would answer with the old rows: this one answers after it
    driverRef.current?.send({ kind: 'dmHistory', address: key })
  }, [])
  // Nearby reactions follow the lines kept: those for lines trimmed off the log go with them.
  useEffect(() => {
    const ids = new Set(messages.map((l) => l.messageId).filter((id) => id !== ''))
    nearbyIdsRef.current = ids
    setNearbyReactions((prev) => {
      const kept = Object.entries(prev).filter(([id]) => ids.has(id))
      return kept.length === Object.keys(prev).length ? prev : Object.fromEntries(kept)
    })
  }, [messages])
  const channelMessages = useMemo(
    () =>
      channel === 'Nearby'
        ? messages.map((l) => (nearbyReactions[l.messageId] != null ? { ...l, reactions: nearbyReactions[l.messageId] } : l))
        : (dmLines[channel] ?? []),
    [messages, nearbyReactions, dmLines, channel]
  )
  const reactInChat = useCallback((messageId: string, emoji: string, remove: boolean, participated?: boolean) => {
    driverRef.current?.send({ kind: 'sendChatReaction', channel: channelRef.current, messageId, emoji, remove, ...(participated !== undefined && { participated }) })
  }, [])
  const sendReaction = useCallback((emoji: string) => {
    driverRef.current?.send({ kind: 'sendReaction', emoji })
  }, [])
  const onReaction = useCallback((listener: (reaction: SituationalReaction) => void) => {
    reactionListeners.current.add(listener)
    return () => {
      reactionListeners.current.delete(listener)
    }
  }, [])
  const bubbleText = useCallback((sender: string, messageId: string, message: string) => {
    driverRef.current?.send({ kind: 'chatBubbleText', sender, messageId, message })
  }, [])

  // The full-screen main menu — mirrors App's `pageOpen`.
  const menuPageOpen =
    settingsOpen || backpackOpen || communitiesOpen || mapOpen || placesOpen || eventsOpen || shopOpen || galleryOpen || lobbyOpen || createOpen
  // What takes the screen from the chat, for requestFocusChat: the main menu, the emote wheel, and
  // the two modals App renders above everything (permission prompt, fatal error).
  chatCoveredRef.current =
    menuPageOpen || emotesOpen || permissionQueue.length > 0 || fatalError != null || (EDITOR_BUILD && editorMode !== 'off')

  // In-world, cancel is an ENGINE action: the cancel key flows to the engine like any other
  // input, resolves to 'Cancel', and comes back on the action stream — the dispatcher below
  // performs the one layered close (topmost popup, else open panels) for keyboard and
  // gamepad alike. No DOM cancel handling here; see the pre-world fallback further down.
  const anyPanelOpen =
    menuPageOpen || friendsOpen || profileOpen || notificationsOpen || emotesOpen
  // Everything that can sit over the in-world lobby: Cancel closes these before the lobby.
  const anyPanelOpenExceptLobby =
    settingsOpen || backpackOpen || communitiesOpen || mapOpen || placesOpen || eventsOpen || shopOpen || galleryOpen ||
    friendsOpen || profileOpen || notificationsOpen || emotesOpen
  const toggleFriends = useCallback(() => exclusive(setFriendsOpen), [exclusive])
  const closeFriends = useCallback(() => setFriendsOpen(false), [])
  const friendsVisitReported = useRef(false)
  useEffect(() => {
    if (friendsOpen && !friendsVisitReported.current) track('friends_panel_opened')
    friendsVisitReported.current = friendsOpen
  }, [friendsOpen])
  const loadSettings = useCallback(() => ensure('getSettings'), [ensure])
  const refreshSettings = useCallback(() => send('getSettings'), [send])
  // Re-read on every open: the engine changes settings itself (the DM privacy slot follows the
  // social service), and settings are local, so there is nothing to spare by caching.
  const toggleSettings = useCallback(() => exclusive(setSettingsOpen, () => send('getSettings')), [exclusive, send])
  const openSettingsOn = useCallback(
    (tab: string) => {
      // Read at call time: a modal popup (permission dialog, password, Connection Lost) must not get Settings opened beneath it.
      if (hasOpenPopup()) return
      setSettingsTab(tab)
      showOnly(setSettingsOpen, () => send('getSettings'))
    },
    [showOnly, send]
  )
  const toggleProfile = useCallback(() => exclusive(setProfileOpen, () => ensure('getProfile')), [exclusive, ensure])
  const toggleNotifications = useCallback(() => exclusive(setNotificationsOpen, () => send('getNotifications')), [exclusive, send])
  const toggleEmotes = useCallback(() => exclusive(setEmotesOpen, () => ensure('getEmotes')), [exclusive, ensure])
  const loadLook = useCallback(() => ensure('getWearables'), [ensure])
  const loadBackpack = useCallback(() => {
    ensure('getWearables')
    ensure('getEmotes') // Backpack's Emotes tab reuses the emotes list.
    ensure('getOutfits') // Backpack's Outfits tab.
    driverRef.current?.send({ kind: 'getOwnedNames' })
  }, [ensure])
  const toggleBackpack = useCallback(() => {
    if (playerReadyRef.current) exclusive(setBackpackOpen, loadBackpack)
  }, [exclusive, loadBackpack])
  const showBackpack = useCallback(() => {
    if (playerReadyRef.current) showOnly(setBackpackOpen, loadBackpack)
  }, [showOnly, loadBackpack])
  const toggleCommunities = useCallback(() => exclusive(setCommunitiesOpen, () => ensure('getCommunities')), [exclusive, ensure])
  const communitiesVisitReported = useRef(false)
  useEffect(() => {
    if (communitiesOpen && !communitiesVisitReported.current) track('open_community_browsers')
    communitiesVisitReported.current = communitiesOpen
  }, [communitiesOpen])
  const loadCommunityBrowse = useCallback((search: string) => {
    communityBrowseWanted.current = { search, page: 1 }
    communityBrowsePage.current = 0
    updateCommunityBrowse(() => ({ search, items: [], total: 0, loading: true, loadingMore: false }))
    driverRef.current?.send({ kind: 'browseCommunities', search, page: 1 })
  }, [updateCommunityBrowse])
  const loadMoreCommunityBrowse = useCallback(() => {
    const current = communityBrowseRef.current
    if (communityBrowseWanted.current != null || current.loading || current.loadingMore) return
    if (communityBrowsePage.current === 0 || current.items.length >= current.total) return
    const page = communityBrowsePage.current + 1
    communityBrowseWanted.current = { search: current.search, page }
    updateCommunityBrowse((prev) => ({ ...prev, loadingMore: true }))
    driverRef.current?.send({ kind: 'browseCommunities', search: current.search, page })
  }, [updateCommunityBrowse])
  const fetchCommunity = useCallback((id: string) => {
    // a failed fetch's message would otherwise outlive a later success
    setCommunityError((prev) => (prev?.id === id ? null : prev))
    driverRef.current?.send({ kind: 'getCommunity', id })
  }, [])
  const toggleMap = useCallback(() => exclusive(setMapOpen, () => send('getMap')), [exclusive, send])
  // Places fetches its own HTTP data (no bridge), so opening needs no engine request.
  const placesOpenSource = useRef<EventsOpenSource | null>(null)
  const togglePlaces = useCallback((source?: EventsOpenSource) => {
    placesOpenSource.current = typeof source === 'string' ? source : null
    exclusive(setPlacesOpen)
  }, [exclusive])
  useEffect(() => {
    const source = placesOpenSource.current
    placesOpenSource.current = null
    if (placesOpen && source != null) track('places_section_opened', { source })
  }, [placesOpen])
  const closePlaces = useCallback(() => setPlacesOpen(false), [])
  const toggleEvents = useCallback(
    (source?: EventsOpenSource) => {
      // a click handler may pass its event here
      eventsOpenSource.current = typeof source === 'string' ? source : null
      exclusive(setEventsOpen)
    },
    [exclusive]
  )
  const closeEvents = useCallback(() => setEventsOpen(false), [])
  const clearEvents = eventsData.clear
  const resetEvents = eventsData.resetAll
  useEffect(() => {
    if (!eventsOpen) {
      // nothing is kept between visits: the page reads again each time it opens
      clearEvents()
      return
    }
    if (eventsOpenSource.current != null) track('events_section_opened', { source: eventsOpenSource.current })
    eventsOpenSource.current = null
  }, [eventsOpen, clearEvents])
  const eventCommunities = useMemo(() => communityConvos.map((c) => ({ id: c.id, name: c.name, thumbnail: c.thumbnail })), [communityConvos])
  // The in-world Shop's try-on dresses the current look, so opening it asks for the look the way the
  // Backpack does (where this host runs that Shop).
  const shopOpenSource = useRef<ShopOpenSource | null>(null)
  const toggleShop = useCallback(
    (source?: ShopOpenSource) => {
      shopOpenSource.current = source === 'start_menu' || source === 'lobby' ? source : null
      exclusive(setShopOpen, () => {
        if (IN_WORLD_SHOP && playerReadyRef.current) ensure('getWearables')
      })
    },
    [exclusive, ensure]
  )
  // Opens the Shop for a scene's request. Never a toggle: a press of the Shop's own button handled
  // between the decision and this update must not turn the opening into a close.
  const showShop = useCallback(
    () =>
      showOnly(setShopOpen, () => {
        if (IN_WORLD_SHOP && playerReadyRef.current) ensure('getWearables')
      }),
    [showOnly, ensure]
  )
  // Opens the Shop on an item another HUD surface picked (a passport card). Never a toggle, as a
  // scene's request.
  const openShopItem = useCallback(
    (urn: string, kind: ShopItemKind) => {
      setShopItem({ urn, kind })
      showShop()
    },
    [showShop]
  )
  // Buys an item another HUD surface sells where the player is (the passport's BUY): the host's purchase
  // confirmation over the HUD, no Shop opening. The host is fixed for the page.
  const buyShopItem = useCallback((urn: string, input?: 'pointer' | 'keyboard', onBackpack?: () => void, signal?: AbortSignal): Promise<ItemPurchaseOpening> => {
    const line = inWorldShopLine(urn)
    const open = hostRef.current.openItemPurchase
    if (line == null || open == null) return Promise.resolve('unavailable')
    return new Promise<ItemPurchaseOpening>((resolve) => resolve(open(line, input, onBackpack, signal))).catch((e: unknown) => {
      console.warn('[shop] the purchase could not open', e)
      return 'unavailable'
    })
  }, [])
  // the section a scene asked for, and the item a surface asked for, last as long as the Shop they opened
  useEffect(() => {
    const source = shopOpenSource.current
    shopOpenSource.current = null
    if (!shopOpen) {
      setShopRequest(null)
      setShopItem(null)
    } else if (source != null) trackShop('shop_section_opened', { source })
  }, [shopOpen])
  const toggleCreate = useCallback(() => exclusive(setCreateOpen), [exclusive])
  const showCreate = useCallback((open: boolean) => showOnly(open ? setCreateOpen : null), [showOnly])
  const runDebugCommand = useCallback((line: string) =>
    driverRef.current?.command?.(line) ?? Promise.reject(new Error('Engine console unavailable')), [])

  // Stop the clock at an hour, or with none hand the sky back to the day cycle, which ran on meanwhile.
  const setClock = useCallback((stopAt: number | null) => {
    skyboxSentAt.current = Date.now()
    driverRef.current
      ?.command?.(stopAt == null ? '/time --day-cycle' : `/time ${stopAt.toFixed(2)} 0`)
      .catch((e: unknown) => console.warn('[hud] /time failed:', e))
  }, [])
  const toggleSkybox = useCallback(() => setSkyboxOpen((o) => !o), [])
  // How many footers show the time of day: the engine reports it while one does.
  const [skyWatchers, setSkyWatchers] = useState(0)
  const watchSky = useCallback(() => {
    setSkyWatchers((n) => n + 1)
    return () => setSkyWatchers((n) => n - 1)
  }, [])
  const watchingSky = skyWatchers > 0
  const setSkyboxHours = useCallback(
    (hours: number) => {
      setSkyboxHoursState(hours)
      if (skyboxProgressing) return
      skyboxDragged.current = true
      setClock(hours)
    },
    [skyboxProgressing, setClock]
  )
  const setSkyboxProgressing = useCallback(
    (on: boolean) => {
      setSkyboxProgressingState(on)
      // Off freezes the clock at the hour shown, which follows the engine while the footer shows it.
      // On drops that hour: the engine skips the sky to the day cycle's time, and its reports move
      // the footer there.
      if (on) skyboxDragged.current = false
      setClock(on ? null : skyboxHours)
    },
    [skyboxHours, setClock]
  )
  // While a footer shows the time of day the engine reports it: at once, then once a second.
  useEffect(() => {
    if (!watchingSky) return
    driverRef.current?.send({ kind: 'watchSkyTime', on: true })
    return () => driverRef.current?.send({ kind: 'watchSkyTime', on: false })
  }, [watchingSky])
  // the slider follows the engine again each time it is shown
  useEffect(() => {
    if (skyboxOpen) skyboxDragged.current = false
  }, [skyboxOpen])
  const toggleGallery = useCallback(() => exclusive(setGalleryOpen), [exclusive])
  const setPhotoModeEnabled = useCallback((enable: boolean, source: PhotoModeSource) => {
    driverRef.current?.send({ kind: 'setPhotoMode', enable, source })
  }, [])
  const takePhoto = useCallback(() => {
    driverRef.current?.send({ kind: 'takePhoto' })
  }, [])
  const loadGalleryPhoto = useCallback((id: string) => {
    driverRef.current?.send({ kind: 'getGalleryPhoto', id })
  }, [])
  // A reply that never comes (the bridge scene reloaded mid-request) resolves null after
  // `timeoutMs`, so a page never waits for good.
  const bridgeCall = useCallback(
    <K extends BridgeReply['kind']>(
      kind: K,
      build: (requestId: number) => PageToScene,
      timeoutMs = BRIDGE_CALL_TIMEOUT_MS
    ): Promise<Extract<BridgeReply, { kind: K }> | null> => {
      const driver = driverRef.current
      if (driver == null) return Promise.resolve(null)
      const requestId = ++bridgeRequestRef.current
      return new Promise((resolve) => {
        const timer = setTimeout(() => {
          bridgePendingRef.current.delete(requestId)
          resolve(null)
        }, timeoutMs)
        bridgePendingRef.current.set(requestId, (msg) => {
          clearTimeout(timer)
          resolve(msg.kind === kind ? (msg as Extract<BridgeReply, { kind: K }>) : null)
        })
        try {
          driver.send(build(requestId))
        } catch (e) {
          console.error(`[bridge] ${kind} request could not be sent`, e)
          clearTimeout(timer)
          bridgePendingRef.current.delete(requestId)
          resolve(null)
        }
      })
    },
    []
  )
  const fetchGalleryPage = useCallback(
    async (offset: number, limit: number): Promise<ReelPage> => {
      const msg = await bridgeCall('gallery', (requestId) => ({ kind: 'getGallery', requestId, offset, limit }))
      return msg == null
        ? { ok: false, photos: [], total: 0, max: 0 }
        : { ok: msg.ok, photos: msg.photos, total: msg.current, max: msg.max, received: msg.received }
    },
    [bridgeCall]
  )
  const readSignedPlace = useCallback(
    async (id: string): Promise<SignedPlace | null> => (await bridgeCall('place', (requestId) => ({ kind: 'getPlace', requestId, id })))?.place ?? null,
    [bridgeCall]
  )
  const worldAccess = useCallback(
    async (world: string): Promise<WorldAccessVerdict> =>
      (await bridgeCall('worldAccess', (requestId) => ({ kind: 'getWorldAccess', requestId, world }), WORLD_ACCESS_TIMEOUT_MS))?.access ?? 'failed',
    [bridgeCall]
  )
  const openExternalUrl = useCallback(
    async (url: string): Promise<boolean> => (await bridgeCall('externalUrlOpened', (requestId) => ({ kind: 'openExternalUrl', requestId, url })))?.ok === true,
    [bridgeCall]
  )
  const recheckPlatformBan = useCallback(async (): Promise<void> => {
    const signOut = signOuts.current
    if (banRecheckPending.current === signOut) return
    banRecheckPending.current = signOut
    try {
      const ban = (await bridgeCall('platformBanChecked', (requestId) => ({ kind: 'checkPlatformBan', requestId })))?.ban
      // an answer for the account that signed out says nothing about this one
      if (signOuts.current !== signOut) return
      if (ban == null) {
        // no answer: what the engine last said stands
        setBanConfirmed(platformBanRef.current != null)
        return
      }
      setPlatformBan(ban.banned ? ban : null)
      setBanConfirmed(ban.banned)
    } finally {
      if (banRecheckPending.current === signOut) banRecheckPending.current = null
    }
  }, [bridgeCall])
  const fetchSatelliteTile = useCallback(
    async (path: string): Promise<string | null> => {
      const msg = await bridgeCall('satelliteTile', (requestId) => ({ kind: 'getSatelliteTile', requestId, path }))
      return msg?.ok === true && typeof msg.data === 'string' ? msg.data : null
    },
    [bridgeCall]
  )
  // The tips the feature flags list, asked once the bridge scene can answer. The engine answers once
  // its flags are read, so the first loading screen may show the built-in tips.
  const [loadingTips, setLoadingTips] = useState<LoadingTipAudiences | null>(null)
  useEffect(() => {
    if (!bridgeAnswered) return
    let live = true
    const names = [LOADING_TIPS_FLAG]
    void bridgeCall('featureFlags', (requestId) => ({ kind: 'getFeatureFlags', requestId, names })).then((msg) => {
      const tips = flaggedTips(msg?.flags?.find((flag) => flag.name === LOADING_TIPS_FLAG))
      if (live && tips != null) setLoadingTips(tips)
    })
    return () => {
      live = false
    }
  }, [bridgeAnswered, bridgeCall])
  const loadGalleryWearables = useCallback(
    async (urns: string[]): Promise<Wearable[] | null> => {
      const msg = await bridgeCall('galleryWearables', (requestId) => ({ kind: 'getGalleryWearables', requestId, urns }))
      return msg?.ok === true ? msg.wearables : null
    },
    [bridgeCall]
  )
  const setGalleryPhotoPublic = useCallback(
    async (id: string, isPublic: boolean): Promise<ReelWrite> =>
      (await bridgeCall('galleryWrite', (requestId) => ({ kind: 'setGalleryPhotoPublic', requestId, id, isPublic }))) ?? { ok: false },
    [bridgeCall]
  )
  const removeGalleryPhoto = useCallback(
    async (id: string): Promise<ReelWrite> =>
      (await bridgeCall('galleryWrite', (requestId) => ({ kind: 'deleteGalleryPhoto', requestId, id }), GALLERY_DELETE_TIMEOUT_MS)) ?? { ok: false },
    [bridgeCall]
  )
  const teleport = useCallback((x: number, y: number) => {
    setLobbyOpen(false)
    driverRef.current?.send({ kind: 'teleport', x, y })
  }, [])
  const teleportToPlace = useCallback(
    (x: number, y: number) => {
      if (!isGenesisSatelliteView(satelliteView)) travel({ kind: 'teleport', realm: DEFAULT_REALM, x, y })
      else teleport(x, y)
    },
    [satelliteView, teleport, travel]
  )
  // The in-world lobby: open it over the world (closing other pages), and travel from it the
  // way any in-world pick does — a runtime realm change or teleport, then close.
  const toggleLobby = useCallback(() => {
    // a page over the lobby (or anything else) gives way to it; only the lobby alone closes
    const closing = lobbyOpen && !anyPanelOpenExceptLobby
    setChatOpen(false)
    panelSetters.forEach((set) => set(false))
    setLobbyOpen(!closing)
    if (!closing) {
      setLobbyStageReady(false)
      screenViewed('LOBBY')
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [lobbyOpen, anyPanelOpenExceptLobby])
  // The engine's answer wins over the boot snapshot, so a home set in this session is the one used.
  // The boot snapshot keeps the saved realm URL, and is readable only once the engine is ready.
  const homeScene = useCallback(() => {
    if (home != null) return home
    const boot = driverRef.current?.homeScene?.() ?? null
    return boot != null && boot.realm === DEFAULT_REALM ? { ...boot, realm: null } : boot
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [home, engineReady])
  const setHomeScene = useCallback((realm: string, parcel: { x: number; y: number }) => {
    setHome({ realm: realm === DEFAULT_REALM ? null : realm, parcel: `${parcel.x},${parcel.y}`, pinned: true })
    driverRef.current?.send({ kind: 'setHomeScene', realm, parcel })
  }, [])
  const clearHomeScene = useCallback(() => {
    setHome({ realm: null, parcel: '0,0', pinned: false })
    driverRef.current?.send({ kind: 'clearHomeScene' })
  }, [])
  // The home is the signed-in account's, which the boot snapshot, read before the sign-in, may not
  // be: the lobby asks again, and shows the snapshot only until the answer.
  useEffect(() => {
    if (!lobby && !lobbyOpen) return
    if (driverRef.current?.homeScene == null) setHome(null)
    driverRef.current?.send({ kind: 'getHomeScene' })
  }, [lobby, lobbyOpen])
  const travelFromLobbyInWorld = useCallback(
    (dest: Destination): boolean => {
      if (dest == null) {
        const home = homeScene()
        if (home == null) return false
        const [x, y] = home.parcel.split(',').map(Number)
        travel({ kind: 'teleport', realm: home.realm ?? DEFAULT_REALM, x, y })
      } else if (dest.kind === 'parcel') teleportToPlace(dest.x, dest.y)
      else {
        const [x, y] = (dest.position ?? '').split(',').map(Number)
        if (Number.isFinite(x) && Number.isFinite(y)) travel({ kind: 'teleport', realm: dest.realm, x, y })
        else travel({ kind: 'changeRealm', realm: dest.realm })
      }
      setLobbyOpen(false)
      return true
    },
    [homeScene, teleportToPlace, travel]
  )
  const setMinimapConfig = useCallback(
    (config: { style: MinimapStyle; rotation: MinimapRotation; visibleMeters: number }) => {
      expectMinimapCamera({ style: config.style === 'imposters' })
      driverRef.current?.send({ kind: 'minimapConfig', ...config })
    },
    [expectMinimapCamera]
  )
  const loadPermissionRules = useCallback(() => {
    const scene = currentScene.current
    if (scene != null) driverRef.current?.send({ kind: 'getPermissionRules', scene })
  }, [])

  // The HUD answered for `scene` + `ty` (a prompt or the review): remember it; a 'visit' answer is
  // listed, an "Always …" answer shows as the stored rule once refetched. What the scene did under
  // the previous state no longer points at a row.
  const answerPermission = (subject: Omit<VisitAnswer, 'allowed'>, allow: boolean, level: PermissionRuleLevel): void => {
    const key = `${subject.scene}|${subject.ty}`
    answeredPermissions.current.set(key, level === 'visit' ? allow : null)
    const others = (u: VisitAnswer[]): VisitAnswer[] => u.filter((e) => !(e.scene === subject.scene && e.ty === subject.ty))
    const answer: VisitAnswer = { ty: subject.ty, sceneName: subject.sceneName, scene: subject.scene, realm: subject.realm, allowed: allow }
    setVisitAnswers((u) => (level === 'visit' ? [...others(u), answer] : others(u)))
    setTriggeredPermissions((t) => t.filter((e) => !(e.scene === subject.scene && e.ty === subject.ty)))
    setRefusedTypes((r) => r.filter((ty) => ty !== subject.ty))
    setSeenDenied((s) => s.filter((ty) => ty !== subject.ty))
  }

  const setPermissionRule = useCallback(
    (subject: PermissionSubject, allow: boolean, level: PermissionRuleLevel) => {
      driverRef.current?.send({ kind: 'permissionRule', ty: subject.ty, level, allow, scene: subject.scene, realm: subject.realm })
      answerPermission(subject, allow, level)
      loadPermissionRules()
    },
    [loadPermissionRules]
  )

  // the rule (or visit answer) is gone: the scene asks next time
  const clearPermissionRule = useCallback(
    (subject: PermissionSubject) => {
      if (subject.scope !== 'visit') {
        driverRef.current?.send({ kind: 'permissionRule', ty: subject.ty, level: subject.scope, allow: null, scene: subject.scene, realm: subject.realm })
      }
      answeredPermissions.current.delete(`${subject.scene}|${subject.ty}`)
      setVisitAnswers((u) => u.filter((e) => !(e.scene === subject.scene && e.ty === subject.ty)))
      setTriggeredPermissions((t) => t.filter((e) => !(e.scene === subject.scene && e.ty === subject.ty)))
      setRefusedTypes((r) => r.filter((ty) => ty !== subject.ty))
      setSeenDenied((s) => s.filter((ty) => ty !== subject.ty))
      loadPermissionRules()
    },
    [loadPermissionRules]
  )

  const resetPermissions = useCallback(() => {
    driverRef.current?.send({ kind: 'resetPermissions' })
    answeredPermissions.current.clear()
    setVisitAnswers([])
    setTriggeredPermissions([])
    setRefusedTypes([])
    setSeenDenied([])
    skipRefusal.current.clear()
    loadPermissionRules()
  }, [loadPermissionRules])

  const markPermissionsSeen = useCallback(() => setSeenDenied(refusedTypes), [refusedTypes])
  const unseenDenied = refusedTypes.filter((ty) => !seenDenied.includes(ty)).length

  const resolvePermission = useCallback(
    (id: number, allow: boolean, level: PermissionLevelChoice) => {
      setPermissionQueue((q) => {
        const req = q.find((r) => r.id === id)
        if (req) {
          // a dismissed prompt ('once') is no answer: the scene asks again, its refusal has no row
          if (level === 'once') answeredPermissions.current.set(`${req.scene}|${req.ty}`, null)
          else answerPermission({ ty: req.ty, sceneName: req.sceneName, scene: req.scene, realm: req.realm }, allow, level)
          // the player refused this one themselves: its report is not a silent refusal
          if (!allow) skipRefusal.current.add(`${req.scene}|${req.ty}`)
          driverRef.current?.send({ kind: 'permissionResolve', id, ty: req.ty, allow, level, scene: req.scene, realm: req.realm })
          // a visit answer settles the scene's other queued requests for the type as well
          if (level === 'visit') {
            const same = q.filter((r) => r.id !== id && r.scene === req.scene && r.ty === req.ty)
            for (const r of same) driverRef.current?.send({ kind: 'permissionResolve', id: r.id, ty: r.ty, allow, level, scene: r.scene, realm: r.realm })
            return q.filter((r) => r.id !== id && !same.includes(r))
          }
        }
        return q.filter((r) => r.id !== id)
      })
    },
    []
  )
  const ownConsoleCommand = useCallback((command: string, args: string[]) => {
    ownConsoleCommands.current.push([command, ...args].join(' '))
    driverRef.current?.send({ kind: 'consoleCommand', command, args })
  }, [])
  // The scene UI is the engine's: its hiding goes through the engine's `show_ui all` command.
  const setUiHidden = useCallback(
    (next: UiHidden) => {
      const prev = uiHiddenRef.current
      if (prev === next) return
      uiHiddenRef.current = next
      setUiHiddenState(next)
      if ((prev === 'all') !== (next === 'all')) ownConsoleCommand('show_ui', ['all', next === 'all' ? 'false' : 'true'])
      showHideUiToast(next, keyHintFor(getBindingsSnapshot(), 'HideUi') ?? 'U')
    },
    [ownConsoleCommand]
  )
  showUiRef.current = () => setUiHidden('none')
  const stopPortable = useCallback((hash: string) => ownConsoleCommand('stop_portable', [hash]), [ownConsoleCommand])
  const restartSmartWearable = useCallback((urn: string) => ownConsoleCommand('smart_wearable', ['restart', urn]), [ownConsoleCommand])
  const resolveWorldPassword = useCallback((password: string | null) => {
    setWorldPassword((p) => {
      if (p == null) return p
      driverRef.current?.send({ kind: 'worldPasswordResolve', password })
      return null
    })
  }, [])
  // Runs the login captured at Jump In, once the engine is up.
  const runPendingLogin = useCallback((driver: NonNullable<typeof driverRef.current>): void => {
    const login = pendingLogin.current
    pendingLogin.current = null
    const type = pendingLoginType.current
    pendingLoginType.current = null
    const fresh = pendingFreshLogin.current
    pendingFreshLogin.current = false
    const signOut = signOuts.current
    // A sign-out came while the engine held the sign-in: the HUD is back on its start page, so the
    // answer only ends the wait (`busy`), and a sign-in that landed is signed out again.
    const stale = (): boolean => {
      if (signOuts.current === signOut) return false
      setBusy(false)
      return true
    }
    Promise.resolve(login?.(driver))
      .then((address) => {
        if (stale()) {
          if (login != null) driver.logout().catch((e: Error) => console.error('[session] logout failed', e))
          return
        }
        if (type != null) {
          setAcceptedLogin({ address: address || null })
          lastLoginType.current = type === 'stored' ? storedLoginType(storedRef.current) : type
          if (boot.current.autoLogin == null) setSignedInAs(lastLoginType.current)
          screenViewed('AUTH_SUCCESS', { login_type: lastLoginType.current })
          if (boot.current.autoLogin !== 'unattended' && hudLoginPending.current == null) {
            if (fresh) authReturn.current = false
            const method = lastLoginType.current === 'guest'
              ? (boot.current.autoLogin === 'guest' ? 'EPHEMERAL_GUEST' : 'GUEST')
              : type === 'fully_registered' ? 'EMAIL_OTP' : 'ANY'
            resolveLogin({ cached: type === 'stored' && !fresh, method }, welcomeShown())
          }
        }
        // the lobby asked for the home before the engine knew the account: ask again for its own
        if (login != null) driver.send({ kind: 'getHomeScene' })
        welcomeLink.current = urlDestination.current
        urlDestination.current = null
        // only a sign-in that ran lands it: a run with nothing pending answers no /hud_login, and
        // one whose command was already answered keeps the stored sign-in it set
        if (login != null && hudStored.current != null) hudStored.current.landed = true
        if (login != null && hudLoginPending.current != null) {
          hudLoginPending.current.landed = true
          hudLoginPending.current.welcomeAwaited = welcomeShown()
          setHudLoginTick((n) => n + 1)
        }
        setBusy(false)
        if (welcomeShown()) askWelcome(driver)
      })
      .catch((e: unknown) => {
        console.error('[login] post-launch login failed:', e)
        // an unattended run's host still hears of the failure, which ends the run
        if (boot.current.autoLogin !== 'unattended' && stale()) return
        restoreHudSignIn()
        // The engine driver rejects with a RAW STRING (wasm-bindgen JsValue), not an Error —
        // e.message would be undefined and the login screen would show no error at all.
        const msg = e instanceof Error ? e.message : String(e)
        screenViewed('AUTH_ERROR', { error: msg })
        settleHudLogin(new Error(msg !== '' ? msg : 'Login failed'))
        // No person to retry or pick another way: the unattended run ends (its host reports the
        // failure), and nothing here returns to a sign-in screen or tries again.
        if (boot.current.autoLogin === 'unattended') {
          const run = unattendedRun()
          if (run != null && driverRef.current != null) run.loginFailed(driverRef.current, `sign-in failed: ${msg}`)
          return
        }
        setError(msg !== '' ? msg : 'Login failed')
        setBusy(false)
        // Back to the LOGIN screen, not the picker or lobby: neither renders an error, and the
        // login screen is where the retry / profile-reset actions live. The engine stays
        // launched (start()'s __bevyStarted guard makes the next launch a no-op).
        setSubmitted(false)
        setDestinationPicked(false)
        setLobby(false)
        setWelcomePending(false)
        guestPick.current = null
        // the first screen, with Connection Error: nothing there retries the stored sign-in
        setStatus('sign-in-or-guest')
      })
  }, [])

  // Boots the engine (once per page) and watches the boot for a panic. False when launch threw.
  const launchEngine = useCallback(
    (driver: NonNullable<typeof driverRef.current>, realm: string, position?: string, host?: LaunchHostOptions): boolean => {
      bootPollStop.current = false
      driver.clearEnginePanic?.() // start clean so the boot poll only sees THIS launch's panic
      try {
        driver.launch?.(realm, position, host)
      } catch (e) {
        // A boot-time engine panic throws synchronously out of launch() (a generic "unreachable"
        // wasm trap). The readable message is captured on the engine via enginePanic().
        const panic = driverRef.current?.enginePanic?.()?.message
        setFatalError({ message: panic ?? (e as Error)?.message ?? 'The engine failed to start.', source: 'launch' })
        driverRef.current?.clearEnginePanic?.()
        setBusy(false)
        return false
      }
      launchedRef.current = true
      // A boot panic can also surface a frame or two AFTER launch() returns (async wasm init / OnceCell)
      // — launch() returns normally, so poll the panic hook during boot and raise it as a FATAL 'launch'
      // error, not the dismissable 'runtime' crash the heartbeat watchdog would otherwise mislabel it as.
      // Stops on world-entry (bootPollStop) or after the window elapses.
      let polls = 0
      const pollPanic = (): void => {
        if (bootPollStop.current) return
        const panic = driverRef.current?.enginePanic?.()?.message
        if (panic != null) {
          setFatalError((prev) => prev ?? { message: panic, source: 'launch' })
          driverRef.current?.clearEnginePanic?.()
          return
        }
        if (++polls < 24) pollTimer.current = setTimeout(pollPanic, 250) // ~6s boot window
      }
      pollTimer.current = setTimeout(pollPanic, 250)
      return true
    },
    []
  )

  // A link's destination goes straight into the world, with no stage before it: the boot bar has
  // no avatar to wait for (the lobby's stage reports its own).
  useEffect(() => {
    if (engineReady && urlDestination.current != null) setAvatarLoaded(true)
  }, [engineReady])

  // A visitor with no session gets the engine the moment it is ready, holding the world, with no
  // sign-in, so PLAY AS GUEST or a sign-in from the first screen only has the sign-in left to run
  // (submitLogin sees launchedRef). A link's
  // destination and the auto-login boots launch for themselves.
  useEffect(() => {
    const driver = driverRef.current
    if (!engineReady || submitted || status !== 'sign-in-or-guest' || driver?.launch == null || launchedRef.current) return
    if (urlDestination.current != null || boot.current.autoLogin != null) return
    const home = driver.homeScene?.()
    launchEngine(driver, home?.realm ?? DEFAULT_REALM, home?.parcel ?? '0,0', { holdWorld: true })
  }, [engineReady, submitted, status, launchEngine])

  // A destination for an engine already running at its own start realm (native, mock): runtime
  // directives instead of boot parameters. A world switches realm now (works pre-login); a parcel
  // teleport needs a spawned player, so it's held until playerReady. A parcel pick sends no realm
  // change: if the picker was reachable at all the engine omitted ?realm=, which it only does when
  // it booted on the HUD's own DEFAULT_REALM — a changeRealm to the same realm is NOT a no-op (full
  // scene purge + reconnect). Skip likewise keeps the engine's own start realm.
  const travelInPlace = useCallback(
    (driver: NonNullable<typeof driverRef.current>, dest: Destination): void => {
      // Deferred to the playerReady flush only if the player hasn't spawned yet. Fresh sign-in
      // completes login BEFORE the picker, so playerReady has usually fired by pick time and the
      // flush would never run again — send immediately then. An immediate teleport still lands
      // after a just-sent changeRealm: the engine applies teleports after realm changes and
      // overrides the spawn position.
      const sendParcel = (x: number, y: number): void => {
        if (playerReadyRef.current) driver.send({ kind: 'teleport', x, y })
        else pendingParcel.current = { x, y }
      }
      if (dest?.kind === 'world') {
        travel({ kind: 'changeRealm', realm: dest.realm })
        const [x, y] = (dest.position ?? '').split(',').map(Number)
        if (Number.isFinite(x) && Number.isFinite(y)) sendParcel(x, y)
      } else if (dest?.kind === 'parcel') {
        sendParcel(dest.x, dest.y)
      }
    },
    [travel]
  )

  // Leaving the lobby. The engine is holding the world on its boot realm (native holds whenever
  // the lobby shows, see src/lib.rs), and only a realm change releases it, so every destination
  // names its realm (Skip goes home).
  const travelFromLobby = useCallback(
    (dest: Destination): void => {
      if (dest == null) {
        const home = homeScene()
        const [x, y] = (home?.parcel ?? '0,0').split(',').map(Number)
        travel({ kind: 'teleport', realm: home?.realm ?? DEFAULT_REALM, x, y })
      } else if (dest.kind === 'parcel') {
        travel({ kind: 'teleport', realm: DEFAULT_REALM, x: dest.x, y: dest.y })
      } else {
        const [x, y] = (dest.position ?? '').split(',').map(Number)
        if (Number.isFinite(x) && Number.isFinite(y)) travel({ kind: 'teleport', realm: dest.realm, x, y })
        else travel({ kind: 'changeRealm', realm: dest.realm })
      }
    },
    [homeScene, travel]
  )
  // A link held for the terms is released by travelling there; the lobby keeps its hold until a
  // destination is picked.
  const releaseLink = useCallback(() => {
    const dest = heldDest.current
    heldDest.current = undefined
    welcomeLink.current = null
    if (dest !== undefined && !lobbyRef.current) travelFromLobby(dest)
  }, [travelFromLobby])
  const releaseLinkRef = useRef(releaseLink)
  releaseLinkRef.current = releaseLink

  // Post-jump-in Places picker (or the lobby): choose a destination (or null to skip → home),
  // then leave the picker. A world switches realm now; a parcel is teleported once the avatar spawns.
  const pickDestination = useCallback((dest: Destination): boolean => {
    const driver = driverRef.current
    if (driver == null) return false
    // from the lobby, a pick waits for sign-in: it releases the hold, so a failed sign-in
    // afterwards would leave the world loaded under the sign-in screen
    if (lobbyRef.current && busyRef.current) return false
    setDestinationPicked(true) // flip to the loading overlay first
    // and the boot bar stops waiting on the lobby's stage: a pick before the stage reported (a
    // stored session's stage is only built after its sign-in) leaves it unreported. It stays set if
    // the travel fails back to the lobby: the bar has gone by then.
    setAvatarLoaded(true)
    if (lobbyRef.current) {
      travelFromLobby(dest)
      return true
    }
    setBusy(true)

    // Boot the engine straight at the chosen destination, then run the deferred login. `engine_run`
    // is heavy and runs on the shared main thread, so defer it a paint (rAF, setTimeout fallback) so
    // the loading overlay is on screen before the freeze — same trick as the login loader. Run once.
    const signOut = signOuts.current
    let ran = false
    const run = (): void => {
      // Bail if the session unmounted during the deferred kick — cleanup nulls driverRef, so this
      // guards against launching on a disposed driver (the rAF/timeout aren't otherwise cancellable).
      if (ran || driverRef.current == null) return
      ran = true
      // signed out before the deferred run: neither the launch nor the sign-in runs
      if (signOuts.current !== signOut) return setBusy(false)
      if (driver.launch == null) {
        travelInPlace(driver, dest)
        runPendingLogin(driver)
        return
      }
      // World by realm, parcel by spawn position, skip at 0,0 (Genesis). Nothing loaded before this,
      // so only the chosen scene streams in. (No-op on the mock, which has no engine to launch.)
      // Parcels pass the MAIN realm explicitly — the engine's initialRealm may carry a ?realm
      // override (possibly an invalid world after a failed validation), and inheriting it would
      // strand a Genesis pick "Reconnecting to the realm" forever.
      let launched: boolean
      if (dest == null) {
        // Skip goes HOME — the engine's persisted home scene (0,0 on the default realm unless
        // the user pinned one; the engine gives no realm before launch, so the default is ours).
        const home = driver.homeScene?.()
        launched = launchEngine(driver, home?.realm ?? DEFAULT_REALM, home?.parcel ?? '0,0', holdForTerms(driver, dest))
      } else if (dest.kind === 'world') launched = launchEngine(driver, dest.realm, dest.position, holdForTerms(driver, dest))
      else launched = launchEngine(driver, DEFAULT_REALM, `${dest.x},${dest.y}`, holdForTerms(driver, dest))
      if (launched) runPendingLogin(driver)
      else {
        // a /hud_login's sign-in never ran: answered with that, its stored sign-in put back
        restoreHudSignIn()
        settleHudLogin(new Error('the engine failed to launch'))
      }
    }
    requestAnimationFrame(() => requestAnimationFrame(run))
    setTimeout(run, 60)
    return true
  }, [launchEngine, runPendingLogin, travelFromLobby, travelInPlace, settleHudLogin, restoreHudSignIn])
  const pickDestinationRef = useRef<(dest: Destination) => boolean>(() => false)
  pickDestinationRef.current = pickDestination
  // Boot-mode flags (?hud=0 / ?guest=1 / ?systemScene= — see lib/bootMode.ts), captured once
  // per session mount so tests can vary location.search between mounts.
  const boot = useRef(bootMode())
  // The welcome page needs a HUD to show it, the sites embed's auto guest skips it, and an
  // unattended run has no one to accept it.
  const welcomeShown = (): boolean =>
    !boot.current.hideHud && boot.current.autoLogin !== 'guest' && boot.current.autoLogin !== 'unattended'
  // A destination launched straight in (a link) holds the world while the terms wait for the page.
  // Not in preview, which refuses the realm change that would release it.
  const holdForTerms = (driver: LoginDriver, dest: Destination): LaunchHostOptions | undefined => {
    if (!welcomeShown() || new URLSearchParams(location.search).has('preview') || driver.termsAccepted?.() !== false) return undefined
    heldDest.current = dest
    return { holdWorld: true }
  }
  // ?position=x,y / ?realm= (parity with the plain engine page): skip the Places picker and launch
  // straight there. realm wins when both are given, carrying the position along — letting
  // ?position shadow ?realm made a reload in a custom realm respawn in Genesis at the same
  // coordinates (a parcel launch passes DEFAULT_REALM explicitly). The engine's URL sync only
  // writes ?position when the realm honours one; realms with fixed scene urns (worlds) spawn at
  // their base scene and ignore it anyway. Consumed by the first successful login — a failed one
  // retries to the same destination, the engine having already launched there unheld, where the
  // lobby can't work; after a sign-out the picker shows normally.
  const urlDestination = useRef<Destination>(
    (() => {
      const q = new URLSearchParams(location.search)
      const raw = q.get('position')
      const [x, y] = raw?.split(',').map((n) => parseInt(n.trim(), 10)) ?? []
      const hasPosition = Number.isFinite(x) && Number.isFinite(y)
      const realm = entryRealm(q)
      if (realm != null) return { kind: 'world', realm, position: hasPosition ? `${x},${y}` : undefined }
      if (hasPosition) return { kind: 'parcel', x, y }
      // A hidden HUD renders no picker — land at Genesis 0,0 so the boot doesn't strand on an
      // invisible screen (parity with the picker's "skip").
      if (boot.current.hideHud) return { kind: 'parcel', x: 0, y: 0 }
      // Likewise for an unattended run: nobody picks a destination, so it goes where the run goes
      const run = boot.current.autoLogin === 'unattended' ? unattendedRun() : null
      if (run != null) return run.destination
      // An editor link (?editor[=<projectId>]) opens the editor once in-world: land rather than wait in the lobby.
      if (editorEntry(location.search).open) return { kind: 'parcel', x: 0, y: 0 }
      return null
    })()
  )
  // The sign-out count the realm check in flight started under (null = none): a sign-in after a
  // sign-out starts its own check rather than wait for one whose answer is dropped.
  const validatingRealm = useRef<number | null>(null)
  useEffect(() => {
    if (!submitted || destinationPicked || urlDestination.current == null) return
    const dest = urlDestination.current
    if (dest.kind === 'world' && driverRef.current?.launch == null) {
      // Native: ?realm= is injected by the engine from its own --realm, so the engine is
      // already there — skip the picker and keep the realm (the no-launch pickDestination(null)
      // path). No validation fetch either: the engine booted on this realm, and preview/file
      // realms wouldn't pass the worlds-server about probe anyway.
      // A realm the engine held the world over (realmHeld) it is not in: the welcome answer
      // travels there once the terms allow (heldDest), and with no welcome page (a --guest
      // launch, a hidden HUD) nothing else would, so this does.
      pickDestination(realmHeld.current && !welcomeShown() ? dest : null)
      return
    }
    // An unattended run skips the pre-flight: the run is the engine's, and an unreachable realm fails
    // there, where the run reports it.
    if (dest.kind === 'world' && boot.current.autoLogin === 'unattended') {
      pickDestination(dest)
      return
    }
    if (dest != null && dest.kind === 'world') {
      if (validatingRealm.current === signOuts.current) return
      const signOut = signOuts.current
      validatingRealm.current = signOut
      // Launching against an unreachable realm strands the engine in a cryptic login failure, so
      // block up front: 404 → not found, no/failed answer (incl. timeout) → unreachable.
      checkRealm(dest.realm)
        .then((result) => {
          // signed out meanwhile: the next sign-in checks the realm again
          if (signOuts.current !== signOut) return
          if (result === 'ok') pickDestination(dest)
          else {
            urlDestination.current = null
            setFatalError({ message: realmCheckMessage(dest.realm, result), source: 'realm' })
            // a /hud_login's sign-in never ran: answered with that, its stored sign-in put back,
            // and it never runs later from the picker the dismissed dialog leads to (a person's
            // own link sign-in does), so the HUD goes back to its start page
            const runners = hudStored.current != null && !hudStored.current.landed
            restoreHudSignIn()
            settleHudLogin(new Error(realmCheckMessage(dest.realm, result)))
            if (runners) {
              guestPick.current = null
              pendingLogin.current = null
              pendingLoginType.current = null
              setSubmitted(false)
              submittedRef.current = false
            }
          }
        })
        .finally(() => {
          if (validatingRealm.current === signOut) validatingRealm.current = null
        })
      return
    }
    pickDestination(dest)
  }, [submitted, destinationPicked, pickDestination, settleHudLogin, restoreHudSignIn])
  // Optimistically reflect a new equipped set so the button flips to "Unequip" immediately AND the
  // equipped set stays authoritative for the next equip — the engine deploy + wearables re-emit lags,
  // and a failed deploy never re-emits at all. `urns` is the full next set (see BackpackPage), so
  // rebuild `equippedWearables` from it (resolving each urn against the catalog ∪ current equipped),
  // mirroring bevy-ui-scene's local-store-is-source-of-truth model. Otherwise a stale equipped set
  // makes each subsequent equip drop the previously-equipped items from the deploy.
  const applyEquippedOptimistic = useCallback((urns: string[]) => {
    const matches = (u: string, urn: string): boolean => u === urn || u.startsWith(`${urn}:`)
    setCatalogItems((list) => list.map((w) => ({ ...w, equipped: urns.some((u) => matches(u, w.urn)) })))
    setEquippedWearables((prev) => {
      const pool = new Map<string, Wearable>([...catalogItemsRef.current, ...prev].map((w) => [w.urn, w]))
      return urns
        .map((u): Wearable | null => {
          const w = pool.get(u) ?? [...pool.values()].find((x) => u.startsWith(`${x.urn}:`))
          return w != null ? { ...w, equipped: true } : null
        })
        .filter((w): w is Wearable => w != null)
    })
  }, [])
  const equipWearables = useCallback((urns: string[]) => {
    driverRef.current?.send({ kind: 'equip', urns })
    applyEquippedOptimistic(urns)
  }, [applyEquippedOptimistic])
  const retrySave = useCallback(() => {
    setSaveError(null)
    driverRef.current?.send({ kind: 'commitAvatar', source: backpackSource.current })
  }, [])
  // The bridge swaps its look back straight away, so re-reading the equipped sets picks it up.
  const revertSave = useCallback(() => {
    setSaveError(null)
    driverRef.current?.send({ kind: 'revertAvatar' })
    send('getWearables')
    send('getEmotes')
  }, [send])
  // Closing the Backpack (its own toggle, or another page opening) deploys its look in one go, as
  // Unity does; the bridge skips it when nothing changed.
  // The randomize history only covers one Backpack session. It resets first, so a roll still loading
  // drops its result instead of editing the look after the commit captured it.
  const backpackWasOpen = useRef(false)
  useEffect(() => {
    if (!backpackWasOpen.current && backpackOpen) {
      backpackSource.current = lobbyOpen || (lobby && !destinationPicked) ? 'lobby' : 'explore'
      track('backpack_opened', { source: backpackSource.current })
    }
    if (backpackWasOpen.current && !backpackOpen) {
      driverRef.current?.send({ kind: 'resetOutfitHistory' })
      // An outfit shown but not equipped is not part of the look that deploys.
      driverRef.current?.send({ kind: 'restoreOutfitPreview' })
      driverRef.current?.send({ kind: 'commitAvatar', source: backpackSource.current })
      setOutfitHistory(NO_OUTFIT_HISTORY)
    }
    backpackWasOpen.current = backpackOpen
  }, [backpackOpen, destinationPicked, lobby, lobbyOpen])
  const setAvatarColor = useCallback((target: AvatarColorTarget, hex: string) => {
    setAvatarColors((prev) => ({ ...prev, [target]: hex }))
    driverRef.current?.send({ kind: 'setAvatarColor', target, color: hexToColor3(hex) })
  }, [])
  const previewWearables = useCallback((urns: string[] | null) => {
    driverRef.current?.send({ kind: 'previewAvatar', urns })
  }, [])
  const focusPreview = useCallback((focus: PreviewFocus) => {
    driverRef.current?.send({ kind: 'previewFocus', focus })
  }, [])
  const stagePreview = useCallback((rect: { x: number; y: number; width: number; height: number } | null, framing?: PreviewStageFraming, theme?: PreviewStageTheme) => {
    driverRef.current?.send({ kind: 'previewStage', rect, ...(framing != null ? { framing } : {}), ...(theme != null ? { theme } : {}) })
  }, [])
  const nametagPreview = useCallback((nametag: PreviewNametag | null) => {
    driverRef.current?.send({ kind: 'previewNametag', nametag })
  }, [])
  const emotePreview = useCallback((urn: string | null) => {
    driverRef.current?.send({ kind: 'previewEmote', urn })
  }, [])
  const rotatePreview = useCallback((degrees: number) => {
    driverRef.current?.send({ kind: 'previewRotate', degrees })
  }, [])
  const [passportPreviewState, setPassportPreviewState] = useState<{ id: number; state: 'ready' | 'failed' } | null>(null)
  const sendPassportPreview = useCallback((msg: PassportPreviewMessage) => {
    driverRef.current?.send(msg)
  }, [])
  const passportPreview = useMemo(() => ({ send: sendPassportPreview, state: passportPreviewState }), [sendPassportPreview, passportPreviewState])
  const turnLobbyAvatar = useCallback((degrees: number) => {
    driverRef.current?.send({ kind: 'previewRotate', degrees, stage: 'lobby' })
  }, [])
  const zoomPreview = useCallback((zoom: number, anchor: number) => {
    driverRef.current?.send({ kind: 'previewZoom', zoom, anchor })
  }, [])
  const scrollPreview = useCallback((delta: number) => {
    driverRef.current?.send({ kind: 'previewScroll', delta })
  }, [])
  const panPreview = useCallback((dy: number) => {
    driverRef.current?.send({ kind: 'previewPan', dy })
  }, [])
  const setForceRender = useCallback((categories: string[]) => {
    setForceRenderState(categories)
    driverRef.current?.send({ kind: 'setForceRender', categories })
  }, [])
  const queryCatalog = useCallback((q: CatalogQuery) => {
    catalogReqId.current += 1
    lastCatalogQuery.current = q
    setCatalogLoading(true)
    driverRef.current?.send({ kind: 'catalogQuery', catalog: 'wearables', requestId: catalogReqId.current, ...q })
  }, [])
  const retryCatalog = useCallback(() => {
    if (lastCatalogQuery.current != null) queryCatalog(lastCatalogQuery.current)
  }, [queryCatalog])
  // A page the bridge never answers (or no engine) reads as a failed one.
  const queryGifting = useCallback(
    async (q: GiftingQuery): Promise<GiftingPageMessage> =>
      (await bridgeCall('giftingPage', (requestId) => ({ kind: 'giftingQuery', requestId, ...q }))) ?? {
        kind: 'giftingPage',
        catalog: q.catalog,
        items: [],
        total: 0,
        equipped: [],
        failed: true,
        requestId: 0
      },
    [bridgeCall]
  )
  // An outfit request shows as running from the click; the scene's `outfitBusy` end, sent whatever
  // the outcome, clears it.
  const saveOutfit = useCallback((slot: number) => {
    const driver = driverRef.current
    if (driver == null) return
    setOutfitOperation({ slot, action: 'save' })
    driver.send({ kind: 'saveOutfit', slot })
  }, [])
  const deleteOutfit = useCallback((slot: number) => {
    const driver = driverRef.current
    if (driver == null) return
    setOutfitOperation({ slot, action: 'delete' })
    driver.send({ kind: 'deleteOutfit', slot })
  }, [])
  const dismissOutfitError = useCallback(() => setOutfitFailure(null), [])
  // The live names lookup decides; until it answers, the outfits read does. An occupied extra slot
  // stays visible so the player can still delete it.
  const extraSlotCount = outfits.outfits.filter((o) => o.slot >= 5).length
  const extraOutfitSlots =
    extraSlotCount > 0 || (ownedNamesKnown ? ownedNames.length > 0 : outfits.namesForExtraSlots.length > 0)
  const extraSlotsWithoutName = ownedNamesKnown && ownedNames.length === 0 && extraSlotCount > 0
  const warnAboutClearingExtraOutfits = extraSlotsWithoutName && extraSlotCount > 1
  let outfitError: string | null = null
  if (outfitFailure != null) {
    outfitError = OUTFIT_FAILED_MESSAGE[outfitFailure.action]
    if (extraSlotsWithoutName) {
      if (outfitFailure.action !== 'delete' || outfitFailure.slot < 5) {
        outfitError = OUTFIT_FAILED_MESSAGE.extraSlotWithoutName
      } else if (warnAboutClearingExtraOutfits) {
        outfitError = OUTFIT_FAILED_MESSAGE.deleteExtraWithoutName
      }
    }
  }
  const equipOutfit = useCallback((slot: number) => {
    // The bridge resolves the outfit's wearables by urn and re-emits the full `wearables` set (incl.
    // items off the loaded catalog page), which becomes the authoritative equipped set — so no
    // client-side rebuild here (that dropped off-page items and later un-equipped them).
    const driver = driverRef.current
    if (driver == null) return
    setOutfitEquipping(slot)
    driver.send({ kind: 'equipOutfit', slot })
  }, [])
  const previewOutfit = useCallback((slot: number) => {
    const driver = driverRef.current
    if (driver == null) return
    setOutfitEquipping(slot)
    driver.send({ kind: 'previewOutfit', slot })
  }, [])
  const restoreOutfitPreview = useCallback(() => {
    driverRef.current?.send({ kind: 'restoreOutfitPreview' })
  }, [])
  const showOutfits = useCallback((shown: boolean) => {
    driverRef.current?.send({ kind: 'showOutfits', shown })
  }, [])
  // The bridge re-emits the full `wearables` set after each step, like equipOutfit.
  const randomizeOutfit = useCallback(() => {
    driverRef.current?.send({ kind: 'randomizeOutfit' })
  }, [])
  const undoOutfit = useCallback(() => {
    driverRef.current?.send({ kind: 'undoOutfit' })
  }, [])
  const redoOutfit = useCallback(() => {
    driverRef.current?.send({ kind: 'redoOutfit' })
  }, [])
  const createCommunity = useCallback((input: CreateCommunityInput) => {
    communitySaveInFlight.current = true
    pendingCommunityPicture.current = null
    setCommunitySave({ status: 'saving' })
    driverRef.current?.send({ kind: 'createCommunity', ...input })
  }, [])
  const updateCommunity = useCallback((input: UpdateCommunityInput) => {
    communitySaveInFlight.current = true
    pendingCommunityPicture.current = input.thumbnail != null ? { id: input.id, picture: input.thumbnail } : null
    setCommunitySave({ status: 'saving' })
    driverRef.current?.send({ kind: 'updateCommunity', ...input })
  }, [])
  const clearCommunitySave = useCallback(() => {
    communitySaveInFlight.current = false
    pendingCommunityPicture.current = null
    setCommunitySave(null)
  }, [])
  const loadCommunityPlaceOptions = useCallback((communityId?: string) => {
    placeOptionsWanted.current = communityId ?? ''
    setCommunityPlaceOptions(null)
    driverRef.current?.send({ kind: 'getCommunityPlaceOptions', ...(communityId != null ? { communityId } : {}) })
  }, [])
  const clearCommunityPlaceOptions = useCallback(() => {
    placeOptionsWanted.current = null
    setCommunityPlaceOptions(null)
  }, [])
  const deleteCommunity = useCallback((id: string) => {
    setCommunityError(null)
    driverRef.current?.send({ kind: 'deleteCommunity', id })
  }, [])
  const removeCommunityPlace = useCallback((id: string, placeId: string) => {
    setCommunityError(null)
    driverRef.current?.send({ kind: 'removeCommunityPlace', id, placeId })
  }, [])
  const communityMemberAction = useCallback((id: string, address: string, action: CommunityMemberAction) => {
    setCommunityError(null)
    driverRef.current?.send({ kind: 'communityMemberAction', id, address, action })
  }, [])
  const joinCommunity = useCallback((id: string) => {
    setCommunityError(null)
    driverRef.current?.send({ kind: 'joinCommunity', id })
  }, [])
  const requestToJoinCommunity = useCallback((id: string) => {
    setCommunityError(null)
    driverRef.current?.send({ kind: 'requestToJoinCommunity', id })
  }, [])
  const cancelJoinRequest = useCallback((id: string, requestId: string) => {
    setCommunityError(null)
    driverRef.current?.send({ kind: 'cancelJoinRequest', id, requestId })
  }, [])
  const leaveCommunity = useCallback((id: string) => {
    setCommunityError(null)
    driverRef.current?.send({ kind: 'leaveCommunity', id })
  }, [])
  const loadCommunityNotifications = useCallback((id: string) => {
    setCommunityNotifications({ id, subscribed: null, busy: false })
    driverRef.current?.send({ kind: 'getCommunityNotifications', id })
  }, [])
  const setCommunityNotificationsFor = useCallback((id: string, subscribed: boolean) => {
    // shown at once: the answer carries the value that holds, the old one when the switch failed
    setCommunityNotifications({ id, subscribed, busy: true })
    driverRef.current?.send({ kind: 'setCommunityNotifications', id, subscribed })
  }, [])
  const loadCommunityInvites = useCallback(() => {
    driverRef.current?.send({ kind: 'getCommunityInvites' })
  }, [])
  const loadCommunityInvitesCount = useCallback(() => {
    driverRef.current?.send({ kind: 'getCommunityInvitesCount' })
  }, [])
  const manageCommunityRequest = useCallback((id: string, requestId: string, intention: 'accepted' | 'rejected' | 'cancelled', address?: string) => {
    // one answer per request: a second click while the first runs would answer a request the
    // first already settled, and toast an error after the success. Released when the bridge says
    // this request settled.
    if (answering.current.has(requestId)) return
    answering.current.add(requestId)
    driverRef.current?.send({ kind: 'manageCommunityRequest', id, requestId, intention, ...(address != null ? { address } : {}) })
  }, [])
  const setOpenCard = useCallback((id: string | null) => {
    openCard.current = id
  }, [])
  const loadMemberSection = useCallback((id: string, section: CommunityMemberSection) => {
    driverRef.current?.send({ kind: 'getCommunityMemberSection', id, section, page: 1 })
  }, [])
  const loadMoreMemberSection = useCallback((id: string, section: CommunityMemberSection) => {
    const held = memberSectionsRef.current[section]
    if (held == null || held.id !== id || held.failed === true || held.loadingMore === true || held.members.length >= held.total) return
    setMemberSections((prev) => (prev[section] == null ? prev : { ...prev, [section]: { ...prev[section], loadingMore: true } }))
    driverRef.current?.send({ kind: 'getCommunityMemberSection', id, section, page: held.page + 1 })
  }, [setMemberSections])
  const loadCommunityMembers = useCallback((id: string) => {
    communityMembersPage.current = 0
    updateCommunityMembers(() => ({ id, members: [], total: 0, loading: true, loadingMore: false }))
    driverRef.current?.send({ kind: 'getCommunityMembers', id, page: 1 })
  }, [updateCommunityMembers])
  const loadMoreCommunityMembers = useCallback(() => {
    const current = communityMembersRef.current
    if (current == null || current.loading || current.loadingMore) return
    if (communityMembersPage.current === 0 || current.members.length >= current.total) return
    updateCommunityMembers((prev) => (prev == null ? prev : { ...prev, loadingMore: true }))
    driverRef.current?.send({ kind: 'getCommunityMembers', id: current.id, page: communityMembersPage.current + 1 })
  }, [updateCommunityMembers])
  const loadInvitable = useCallback((address: string) => {
    invitableWanted.current = address
    setInvitable(null)
    driverRef.current?.send({ kind: 'getInvitableCommunities', address })
  }, [])
  const loadCommunityPosts = useCallback((id: string) => {
    communityPostsPage.current = 0
    updateCommunityPosts(() => ({ id, posts: [], total: 0, loading: true, loadingMore: false, posting: false, posted: 0, liking: [], deleting: [] }))
    driverRef.current?.send({ kind: 'getCommunityPosts', id, page: 1 })
  }, [updateCommunityPosts])
  const loadMoreCommunityPosts = useCallback(() => {
    const current = communityPostsRef.current
    if (current == null || current.loading || current.loadingMore) return
    if (communityPostsPage.current === 0 || current.posts.length >= current.total) return
    updateCommunityPosts((prev) => (prev == null ? prev : { ...prev, loadingMore: true }))
    driverRef.current?.send({ kind: 'getCommunityPosts', id: current.id, page: communityPostsPage.current + 1 })
  }, [updateCommunityPosts])
  const holdCommunityEvents = eventsData.holdCommunity
  const loadCommunityEvents = useCallback((id: string) => {
    communityEventsPage.current = 0
    updateCommunityEvents(() => ({ id, total: 0, read: 0, loading: true, loadingMore: false }))
    holdCommunityEvents([], false)
    driverRef.current?.send({ kind: 'getCommunityEvents', id, page: 1 })
  }, [updateCommunityEvents, holdCommunityEvents])
  const loadMoreCommunityEvents = useCallback(() => {
    const current = communityEventsRef.current
    if (current == null || current.loading || current.loadingMore) return
    if (communityEventsPage.current === 0 || current.read >= current.total) return
    updateCommunityEvents((prev) => (prev == null ? prev : { ...prev, loadingMore: true }))
    driverRef.current?.send({ kind: 'getCommunityEvents', id: current.id, page: communityEventsPage.current + 1 })
  }, [updateCommunityEvents])
  const createCommunityPost = useCallback((id: string, content: string) => {
    const current = communityPostsRef.current
    if (current == null || current.id !== id || current.posting) return
    updateCommunityPosts((prev) => (prev == null ? prev : { ...prev, posting: true }))
    driverRef.current?.send({ kind: 'createCommunityPost', id, content })
  }, [updateCommunityPosts])
  const deleteCommunityPost = useCallback((id: string, postId: string) => {
    const current = communityPostsRef.current
    if (current == null || current.id !== id || current.deleting.includes(postId)) return
    updateCommunityPosts((prev) => (prev == null ? prev : { ...prev, deleting: [...prev.deleting, postId] }))
    driverRef.current?.send({ kind: 'deleteCommunityPost', id, postId })
  }, [updateCommunityPosts])
  const likeCommunityPost = useCallback((id: string, postId: string, like: boolean) => {
    const current = communityPostsRef.current
    if (current == null || current.id !== id || current.liking.includes(postId)) return
    updateCommunityPosts((prev) => (prev == null ? prev : { ...prev, liking: [...prev.liking, postId] }))
    driverRef.current?.send({ kind: 'likeCommunityPost', id, postId, like })
  }, [updateCommunityPosts])
  const unbanCommunityMember = useCallback((id: string, address: string) => {
    driverRef.current?.send({ kind: 'unbanCommunityMember', id, address })
  }, [])
  const inviteToCommunity = useCallback((id: string, address: string) => {
    driverRef.current?.send({ kind: 'inviteToCommunity', id, address })
  }, [])
  const loadCommunityDetail = useCallback((id: string) => {
    if (detailWanted.current !== id) setMemberSections({})
    detailWanted.current = id
    setCommunityDetail(null) // clear stale detail while the new one loads
    // and its photos, which wait for the card's places
    communityPhotosPlaces.current = null
    communityPhotosAsked.current = -1
    updateCommunityPhotos(() => null)
    driverRef.current?.send({ kind: 'getCommunityDetail', id })
  }, [setMemberSections, updateCommunityPhotos])
  const loadMoreCommunityPhotos = useCallback(() => {
    const current = communityPhotosRef.current
    if (current == null || current.loading || current.loadingMore || current.done || current.failed) return
    communityPhotosAsked.current = communityPhotosNext.current
    updateCommunityPhotos((prev) => (prev == null ? prev : { ...prev, loadingMore: true, moreFailed: false }))
    driverRef.current?.send({ kind: 'getCommunityPhotos', id: current.id, offset: communityPhotosNext.current, limit: COMMUNITY_PHOTOS_PAGE })
  }, [updateCommunityPhotos])
  const retryCommunityPhotos = useCallback(() => {
    const current = communityPhotosRef.current
    if (current == null || current.loading) return
    startCommunityPhotos(current.id, true)
  }, [startCommunityPhotos])
  const playEmote = useCallback((urn: string) => {
    driverRef.current?.send({ kind: 'triggerEmote', urn })
    setEmotesOpen(false)
  }, [])
  // Assign an owned emote to a wheel slot (urn:'' clears it) on the Backpack's look, reflecting the
  // slot move here straight away (nothing deploys until the Backpack closes).
  const equipEmote = useCallback((slot: number, urn: string) => {
    const driver = driverRef.current
    if (driver == null) return
    driver.send({ kind: 'equipEmote', slot, urn })
    const emote = emotes.find((e) => e.urn === urn)
    if (emote != null && emote.slot !== slot) {
      track('equipped_emote', {
        item_id: urn,
        is_base: !urn.startsWith('urn:') || urn.startsWith('urn:decentraland:off-chain:'),
        name: emote.name,
        emote_index: slot,
        source: 'backpack'
      })
    }
    setEmotes((list) =>
      list.map((e) => {
        if (e.urn === urn) return { ...e, slot } // the newly assigned one
        if (e.slot === slot) return { ...e, slot: undefined } // whatever was in that slot
        return e
      })
    )
  }, [emotes])
  const voiceChatAct = useCallback((action: VoiceChatActionWire) => {
    driverRef.current?.send({ kind: 'voiceChatAction', action })
  }, [])
  const sceneVoiceChat = useMemo(
    () => (scenePlace == null ? null : streamHere(activeVoiceChats, scenePlace.parcel, scenePlace.realm)),
    [activeVoiceChats, scenePlace]
  )
  const toggleMic = useCallback(() => {
    setMic((m) => {
      driverRef.current?.send({ kind: 'setMic', enabled: !m.enabled })
      return { ...m, enabled: !m.enabled } // optimistic; relay confirms
    })
  }, [])
  const setNearbyMute = useCallback((address: string, muted: boolean) => {
    const wallet_id = address.toLowerCase()
    if (nearbyMutedRef.current.has(wallet_id) === muted) return
    // optimistic; the engine's list confirms or puts it back
    const next = new Set(nearbyMutedRef.current)
    if (muted) next.add(wallet_id)
    else next.delete(wallet_id)
    applyNearbyMuted(next)
    track('nearby_voice_user_mute', { wallet_id, is_muted: muted })
    driverRef.current?.send({ kind: 'setNearbyMute', address: wallet_id, muted })
  }, [])
  const markNotificationsRead = useCallback(() => {
    const unreadIds = notifications.filter((n) => !n.read).map((n) => n.id)
    if (unreadIds.length === 0) return
    // Persist to the notifications service so it survives a re-fetch on reopen.
    driverRef.current?.send({ kind: 'markNotificationsRead', ids: unreadIds })
    setNotifications((prev) => prev.map((n) => (n.read ? n : { ...n, read: true })))
  }, [notifications])
  const requestOwnedNames = useCallback(() => {
    driverRef.current?.send({ kind: 'getOwnedNames' })
  }, [])
  // Save an edit to YOUR OWN profile. Applied locally straight away — the engine only acks once it
  // has deployed the new version, and the catalyst reindexes later still, so waiting for the round
  // trip would leave the passport showing the old profile for seconds after a save. `profileSaved`
  // either confirms it or hands back the pre-save state (see the message handler).
  startProfileSaveRef.current = (edit: ProfileEdit, quiet: boolean, address = profileRef.current?.address.toLowerCase() ?? ''): void => {
    const current = profileRef.current
    const requestId = nextRequestId()
    profileSubmit.current = { address, quiet, requestId, nameBefore: edit.name != null ? current?.name : undefined }
    if (!quiet) {
      setProfileSaveError(null)
      setProfileSaving(true)
    }
    const next = current != null ? applyProfileEdit(current, edit, ownedNamesRef.current) : current
    // A save chained straight after this one must snapshot the edited profile, not the stale render.
    profileRef.current = next
    setProfile(next)
    beginProfileSave(address, (mine) => applyProfileEdit(mine, edit, ownedNamesRef.current))
    // Older bridges replace the entire about-me section. Derive that snapshot from the latest
    // confirmed profile so a queued edit also carries changes that landed before its turn.
    const info = edit.infoPatch !== undefined && next != null ? next.info ?? {} : undefined
    driverRef.current?.send({ kind: 'saveProfile', requestId, address, ...edit, info })
  }
  const queueOrStartProfileSave = useCallback((edit: ProfileEdit, quiet: boolean) => {
    if (!profileSubmit.current) {
      startProfileSaveRef.current(edit, quiet)
      return
    }
    const waiting = queuedProfileEditRef.current
    const merged = { ...waiting?.edit, ...edit }
    if (waiting?.edit.infoPatch && edit.infoPatch) merged.infoPatch = { ...waiting.edit.infoPatch, ...edit.infoPatch }
    queuedProfileEditRef.current = { edit: merged, quiet: (waiting?.quiet ?? true) && quiet }
    if (!quiet) {
      setProfileSaveError(null)
      setProfileSaving(true)
    }
  }, [])
  const saveProfile = useCallback((edit: ProfileEdit) => queueOrStartProfileSave(edit, false), [queueOrStartProfileSave])
  // The passport's name colour, deployed as it closes. Quiet: a failure only puts the old colour back.
  const saveNameColor = useCallback(
    (nameColor: NonNullable<ProfileEdit['nameColor']>) => queueOrStartProfileSave({ nameColor }, true),
    [queueOrStartProfileSave]
  )
  const dismissProfileSaveError = useCallback(() => setProfileSaveError(null), [])
  const friendAct = useCallback((op: FriendAction, address: string, message?: string) => {
    const key = `${op}:${address.toLowerCase()}`
    if (driverRef.current != null) trackedFriendActions.current.add(key)
    setFriendPending((prev) => new Set(prev).add(key))
    // the social events mobile sends on the click, whatever the outcome
    const receiver_id = address.toLowerCase()
    if (op === 'request') track('Friend Request', { receiver_id })
    else if (op === 'accept') track('Friend Accept', { receiver_id })
    else if (op === 'delete') track('Unfriend', { receiver_id })
    else if (op === 'block') track('Block User', { receiver_id, is_friend: friendsData.friends.some((f) => f.address.toLowerCase() === receiver_id) })
    driverRef.current?.send({ kind: 'friendAction', op, address, message })
  }, [friendsData.friends])
  const loadMutualFriends = useCallback((address: string) => {
    driverRef.current?.send({ kind: 'getMutualFriends', address })
  }, [])
  const loadFriendCount = useCallback((address: string) => {
    driverRef.current?.send({ kind: 'getFriendCount', address })
  }, [])
  const settingSet = useCallback((name: string, value: number) => {
    const driver = driverRef.current
    if (driver == null) return
    driver.send({ kind: 'setSetting', name, value })
    if (name !== 'Language') return
    const setting = settingsRef.current.find((s) => s.name === name)
    if (setting == null || setting.value === value) return
    const language = setting.namedVariants[value]?.name
    if (language != null) track('choose_preferred_language', { language_chosen: language })
  }, [])
  const bindingsSet = useCallback((entries: BindingEntry[]) => {
    driverRef.current?.send({ kind: 'setBindings', bindings: entries })
  }, [])
  const bindingsReset = useCallback(() => {
    driverRef.current?.send({ kind: 'resetBindings' })
  }, [])
  const captureBinding = useCallback(() => {
    const id = `capture-${++captureSeq.current}`
    const input = new Promise<string>((resolve) => {
      captureRef.current = { id, resolve }
    })
    driverRef.current?.send({ kind: 'captureInput', id })
    return {
      input,
      cancel: () => {
        if (captureRef.current?.id === id) captureRef.current = null
      }
    }
  }, [])

  const nav = useCallback((action: NavAction, options?: { preAuth?: true }) => {
    // Opening another panel closes the React panels (single active panel).
    closeAllPanels()
    if (action === 'support') track('open_support', {}, options)
    driverRef.current?.send({ kind: 'navAction', action })
  }, [closeAllPanels])

  const setEditorMode = useCallback((mode: EditorHudMode) => {
    if (mode !== 'off') panelSetters.forEach((set) => set(false))
    setEditorModeState(mode)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  // Back to the first screen, signed out of the engine. `forget` drops the stored sign-in too (Sign
  // out); without it (Cancel on Verifying, a sign-in that failed) the next visit still finds it.
  const signOut = useCallback((forget: boolean) => {
    signOuts.current += 1
    // a /goto still waiting for its answer has no chat of this session to post it in
    gotoReplies.current.clear()
    // the next sign-in starts with the whole UI shown; sent before the logout, while the engine listens
    setUiHidden('none')
    driverRef.current?.logout(forget).catch((e: Error) => console.error('[session] logout failed', e))
    if (forget) {
      clearLogins() // drop the same-domain SSO identity for this origin
      setStored(null)
      // the ref at once too: a /hud_login in the same task sees the sign-out
      storedRef.current = null
    }
    pendingLoginType.current = null
    pendingFreshLogin.current = false
    resolvedLogin.current = null
    onboardingReported.current = false
    lastLoginType.current = null
    setSignedInAs(null)
    setAcceptedLogin(null)
    setHome(null)
    setCanPinHome(false)
    welcomeRef.current = null
    guestPick.current = null
    setQueuedGuest(false)
    setQueuedEmail(null)
    setSignInEmail(null)
    setStatus('sign-in-or-guest')
    closeAllPanels()
    setPlayerReady(false)
    setSubmitted(false) // back to the login screen
    submittedRef.current = false
    setDestinationPicked(false) // re-show the picker on the next jump-in
    setLobby(false)
    setLobbyOpen(false)
    setLobbyStageReady(false)
    setWelcome(null)
    setWelcomePending(false)
    setWelcomeSaving(false)
    setWelcomeError(null)
    welcomeLink.current = null
    heldDest.current = undefined
    visitedTitle.current = ''
    pendingLogin.current = null
    // nothing to put back: a /hud_login's sign-in the engine still holds goes with the rest
    hudStored.current = null
    settleHudLogin(new Error('signed out'))
    // The next account starts clean: it fetches its own data and hasn't spawned yet.
    fetchedRef.current.clear()
    playerReadyRef.current = false
    pendingParcel.current = null
    // Nothing of this account's may show under the next one, or be saved onto it: an unsaved
    // Backpack look is dropped rather than committed after the engine has let the account go.
    backpackWasOpen.current = false
    profileSubmit.current = null
    confirmedProfile.current = null
    queuedProfileEditRef.current = null
    setOwnProfile(null)
    setProfile(null)
    setPrevUserId(null)
    setOwnedNames([])
    setOwnedNamesKnown(false)
    setProfileSaving(false)
    setProfileSaveError(null)
    setSaveError(null)
    setEquippedWearables([])
    setBodyShape(undefined)
    setForceRenderState([])
    setAvatarColors(undefined)
    setNotifications([])
    clearNotificationToasts()
    clearRewardPopups()
    clearGiftPopups()
    // the engine sends its state again after an account change
    setVoiceChatState(null)
    // the live streams are per account (`isMember`)
    setActiveVoiceChats([])
    setActiveVoiceChatsLoaded(false)
    setCommunities([])
    setCommunitiesLoaded(false)
    resetEvents()
    setCommunityCards({})
    setCommunityInvites(null)
    setPendingCount(null)
    setRequestsReceived({})
    answering.current.clear()
    setMemberSections({})
    setInvitable(null)
    communityBrowseWanted.current = null
    communityBrowsePage.current = 0
    updateCommunityBrowse(() => NO_BROWSE)
    clearCommunitySave()
    clearCommunityPlaceOptions()
    setDeletedCommunity(null)
    setCommunityNotifications(null)
    savedCommunityPictures.current = {}
    setFriendPending(new Set())
    trackedFriendActions.current.clear()
    setMutualFriends({})
    setFriendCounts({})
    setMessages(initialMessages)
    setChannel('Nearby')
    openTabsRef.current.clear()
    setConversations([])
    setCommunityConvos([])
    setClosedCommunities(new Set())
    setDmLines({})
    setChatUnread(0)
    setNearbyUnread(0)
    // the next account's community members lists don't follow this one's blocks
    setKnownBlocks({ blocked: [], blockedBy: [] })
    setPortables([])
    portableStates.current = null
    portableToasts.current = false
    // clears the ban and the refused travel, and retires the travel id and loader in flight
    setPlatformBan(null)
    setSceneBan(null)
    setBanRefusedTravel(false)
    setAutoGraphicsNotice(null)
    setBanConfirmed(false)
    travelSeq.current++
    setTravellingTo(null)
  }, [closeAllPanels, resetEvents, setUiHidden])
  const logout = useCallback(() => signOut(true), [signOut])
  // Cancel on Verifying, or a sign-in that took too long (`error`): the first screen, the stored
  // sign-in kept, and the error shown there.
  const cancelSignIn = useCallback(
    (reason?: string) => {
      signOut(false)
      setError(reason ?? null)
    },
    [signOut]
  )

  // Where the Backpack's avatar shows through, so the lobby under its modal can open the same hole.
  const [avatarPreviewRect, setAvatarPreviewRect] = useState<{ x: number; y: number; width: number; height: number } | null>(null)
  // The player's own choice, kept as stored even while it is not on offer.
  const [lobbyStageStored, setLobbyStageStored] = useState(() => getPref(PREF.lobbyStagePreset))
  const lobbyStagePresetState = useMemo(() => chosenStagePreset(lobbyStageStored, lobbyStageOffered), [lobbyStageStored, lobbyStageOffered])
  // Sent with every report of the lobby's region.
  const lobbyStageOptions = useRef({ preset: getPref(PREF.lobbyStagePreset) ?? undefined, idleEmotes: false })
  const lastLobbyReport = useRef<{ rect: { x: number; y: number; width: number; height: number } | null; dpr?: number } | null>(null)
  const setEngineViewport = useCallback(
    (
      region: EngineViewportRegion,
      rect: { x: number; y: number; width: number; height: number } | null,
      dpr?: number,
      focus?: { x: number; y: number; width: number; height: number },
      clip?: { x: number; y: number; width: number; height: number }
    ) => {
      if (region === 'avatarPreview') {
        setAvatarPreviewRect(rect)
        if (rect == null) {
          previewOpen.current = false
          previewReadyFallback.clear()
          setAvatarPreviewReady(false)
        } else if (!previewOpen.current) {
          previewOpen.current = true
          setAvatarPreviewReady(false)
          previewReadyFallback.start(() => {
            if (previewOpen.current) setAvatarPreviewReady(true)
          })
        }
      }
      if (region === 'map') expectMinimapCamera({ rect: rect != null })
      // a closed sign-in stage is drawn again from scratch: the page keeps its background until then
      if (region === 'signin' && rect == null) setSigninStageReady(false)
      // likewise the lobby's, which the bridge announces again to the next report
      if (region === 'lobby' && rect == null) setLobbyStageReady(false)
      if (region === 'lobby') {
        lastLobbyReport.current = { rect, dpr }
        const { preset, idleEmotes } = lobbyStageOptions.current
        driverRef.current?.send({ kind: 'engineViewport', region, rect, dpr, stagePreset: preset, idleEmotes })
        return
      }
      driverRef.current?.send({ kind: 'engineViewport', region, rect, dpr, ...(focus != null && rect != null ? { focus } : {}), ...(clip != null && rect != null ? { clip } : {}) })
    },
    [previewReadyFallback, expectMinimapCamera]
  )
  const setLobbyStage = useCallback((options: { preset?: string; idleEmotes?: boolean }) => {
    lobbyStageOptions.current = { ...lobbyStageOptions.current, ...options }
    if (options.preset != null) setPref(PREF.lobbyStagePreset, options.preset)
    const last = lastLobbyReport.current
    if (last?.rect != null) {
      const { preset, idleEmotes } = lobbyStageOptions.current
      driverRef.current?.send({ kind: 'engineViewport', region: 'lobby', rect: last.rect, dpr: last.dpr, stagePreset: preset, idleEmotes })
    }
    if (options.preset != null) setLobbyStageStored(options.preset)
  }, [])

  const setInteractableArea = useCallback((area: InteractableArea) => {
    driverRef.current?.send({ kind: 'interactableArea', ...area })
  }, [])

  // engine_run briefly blocks the main thread, so the lobby (or the loader) paints first and the
  // launch runs behind it (the first screen's early launch, above, is the one that runs under an
  // interactive screen). On failure, back to sign-in.
  const submitLogin = useCallback(
    (loginCall: (driver: LoginDriver) => Promise<string | void>, loginType: LoginType | 'stored' | null, fresh = false): boolean => {
      const driver = driverRef.current
      if (driver == null || busy || !engineReady) return false
      setError(null)
      pendingLogin.current = loginCall
      pendingLoginType.current = loginType
      pendingFreshLogin.current = fresh
      setSubmitted(true)
      // at once, not on the next render: a /hud_login in the same task is refused as signed in
      submittedRef.current = true
      // A ?position/?realm link launches straight there (pickDestination, from the url effect); the
      // sign-in still shows Verifying, and a new account its look and name, before the world. On
      // desktop that is every sign-in: the engine puts its own realm in the address.
      if (urlDestination.current != null) {
        setWelcomePending(welcomeShown())
        return true
      }
      // Otherwise the lobby: launch now holding the world back, so signing in, the avatar and
      // friends work but no scene loads until a destination is picked (which releases it).
      setLobby(true)
      setWelcomePending(welcomeShown())
      // an engine launched under the first screen keeps its stage, avatar and all, into the lobby
      if (!launchedRef.current) setLobbyStageReady(false)
      setBusy(true)
      busyRef.current = true
      const signOut = signOuts.current
      let ran = false
      const run = (): void => {
        if (ran || driverRef.current == null) return
        ran = true
        // signed out before the deferred run: the sign-in never runs
        if (signOuts.current !== signOut) return setBusy(false)
        // a mock capture's hold: the sign-in stays ahead, its wait on screen
        if (MOCK_HOLD === 'verifying') return
        if (driver.launch != null && !launchedRef.current) {
          const home = driver.homeScene?.()
          if (!launchEngine(driver, home?.realm ?? DEFAULT_REALM, home?.parcel ?? '0,0', { holdWorld: true })) {
            setWelcomePending(false) // no sign-in to answer it
            // a /hud_login's sign-in never ran: answered with that, its stored sign-in put back
            restoreHudSignIn()
            settleHudLogin(new Error('the engine failed to launch'))
            return
          }
        }
        runPendingLogin(driver)
      }
      // Defer a paint so the lobby is on screen before engine_run's main-thread work.
      requestAnimationFrame(() => requestAnimationFrame(run))
      setTimeout(run, 60)
      return true
    },
    [busy, engineReady, launchEngine, runPendingLogin, settleHudLogin, restoreHudSignIn]
  )

  // A test runner's sign-in (/hud_login, lib/hudAutomation.ts): the identity becomes this page's
  // stored sign-in, as the auth site's return leaves one, and goes in the way Jump In takes a stored
  // one, so the HUD leaves its start page for the lobby. The sign-in stands for the terms the
  // welcome page asks for, and the pick names and dresses a first login's profile; the destination
  // is picked from the lobby once it takes picks (the effect after the phase). Answered once the
  // sign-in has landed and the page is done, or failed; the stored sign-in goes back to what it
  // was if the engine refuses the sign-in or never runs it.
  const hudLogin = useCallback(
    (request: HudLoginRequest): Promise<HudLoginReply> =>
      new Promise((resolve, reject) => {
        // the refs, as the command may come between a render and the effect that hands it over
        if (hudLoginPending.current != null) return reject(new Error('a /hud_login is already under way: /hud_logout ends it'))
        if (fatalErrorRef.current != null) return reject(new Error(fatalErrorRef.current.message))
        if (submittedRef.current) return reject(new Error('already signed in: /hud_logout first'))
        // a sign-out under a sign-in the engine has not answered yet: busy until it does
        if (busyRef.current) return reject(new Error('a sign-in is still finishing'))
        if (!engineReady) return reject(new Error('the engine is not ready to take a sign-in yet'))
        const { identity, guest, defaultOnError, pick, destination } = request
        const login: StoredLogin = { address: rootAddress(identity).toLowerCase(), identity, guest }
        hudStored.current = { replaced: storedRef.current, landed: false }
        setStored(login)
        storedRef.current = login
        guestPick.current = pick ?? null
        hudDestination.current = hudDestinationOf(destination)
        // the runner's sign-in stands in for a stored account's own: no Jump In with that one
        // once its profile check ends, should this sign-in fail
        autoEntered.current = true
        hudLoginPending.current = { resolve, reject, login, landed: false, welcomeAwaited: false }
        if (!submitLogin((d) => d.loginWithIdentity(identity, defaultOnError, guest, pick), 'stored')) {
          guestPick.current = null
          restoreHudSignIn()
          settleHudLogin(new Error('the sign-in could not start: another is under way'))
        }
      }),
    [engineReady, submitLogin, settleHudLogin, restoreHudSignIn]
  )
  // handed over once, through a ref to the latest callback (and so the latest `submitLogin`): a
  // command between a render and an effect that would hand a new one over sees the current state
  const hudLoginRef = useRef(hudLogin)
  hudLoginRef.current = hudLogin
  // and the sign-out a runner's `/hud_logout` takes, the HUD's own, which the engine's `/logout`
  // never reaches
  const logoutRef = useRef(logout)
  logoutRef.current = logout
  useEffect(() => {
    provideHudLogin((request) => hudLoginRef.current(request))
    provideHudLogout(() => logoutRef.current())
    return () => {
      provideHudLogin(null)
      provideHudLogout(null)
    }
  }, [])
  // a sign-in the HUD went away under is answered with that, not left to the runner's timeout
  useEffect(() => () => settleHudLogin(new Error('the HUD unmounted')), [settleHudLogin])

  // a look on the new account's avatar (its starting look, deployed on accept)
  const showLook = useCallback((look: number, avatar: AvatarLook) => {
    driverRef.current?.send({ kind: 'showLook', look, avatar })
  }, [])
  const openLegal = useCallback((doc: 'terms' | 'privacy') => driverRef.current?.send({ kind: 'openLegal', doc }), [])
  const acceptWelcome = useCallback((name?: string, newsletter?: boolean) => {
    clickButton('LETS_GO', welcomeRef.current?.newProfile ? 'AVATAR_NAMING' : 'WELCOME')
    // the newsletter opt-in goes with the accept, best effort: the sign-up never waits on it
    if (newsletter === true && signInEmail != null) {
      void fetch(`${serviceUrl('builderApi')}/v1/newsletter`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ email: signInEmail, source: 'auth' })
      })
        .then((res) => {
          if (!res.ok) console.error('[welcome] newsletter sign-up failed', res.status)
          return res.body?.cancel()
        })
        .catch((e: unknown) => console.error('[welcome] newsletter sign-up failed', e))
    }
    setWelcomeSaving(true)
    setWelcomeError(null)
    driverRef.current?.send({ kind: 'acceptWelcome', name })
  }, [signInEmail])

  // The button creates a guest account that persists; ?guest=1 stays a throwaway guest.
  const startGuest = useCallback(() => {
    const persistent = driverRef.current?.loginPersistentGuest != null
    guestPick.current = null
    if (submitLogin((d) => d.loginPersistentGuest?.() ?? d.loginGuest(), 'guest') && persistent) screenViewed('ACCOUNT_GUEST_CREATE')
  }, [submitLogin])
  const exploreAsGuest = useCallback(() => {
    clickButton('PLAY_GUEST', 'ACCOUNT_HOME')
    trackPreAuth('login_requested')
    // before the engine is ready the click is kept, and runs once it is (the effect below)
    if (!engineReady && driverRef.current != null) {
      setQueuedGuest(true)
      return
    }
    startGuest()
  }, [engineReady, startGuest])
  useEffect(() => {
    if (!queuedGuest || !engineReady) return
    setQueuedGuest(false)
    startGuest()
  }, [queuedGuest, engineReady, startGuest])
  // Email sign-in (features/startup): the code is checked before anything signs in, so a wrong one is
  // told on its screen; the checked account then signs in like any other, once the engine can take it.
  const sendEmailCode = useCallback(async (email: string) => {
    const driver = driverRef.current
    if (driver?.emailSendCode == null) throw new Error('email sign-in is not available here')
    await driver.emailSendCode(email)
  }, [])
  const verifyEmailCode = useCallback(async (email: string, code: string, signal?: AbortSignal) => {
    const driver = driverRef.current
    if (driver?.emailVerify == null) throw new Error('email sign-in is not available here')
    const identity = await driver.emailVerify(email, code)
    // Back while it was checked: the account the shell already keeps is let go, so nothing finds it later
    if (signal?.aborted) return clearLogins()
    setSignInEmail(email)
    setQueuedEmail(identity)
  }, [])
  // the code screen shows Success for a moment before the sign-in starts and Verifying takes over
  useEffect(() => {
    if (queuedEmail == null || !engineReady) return
    const id = setTimeout(() => {
      setQueuedEmail(null)
      submitLogin(async (d) => {
        await (d.loginEmail?.(queuedEmail) ?? d.loginWithIdentity(queuedEmail))
        return rootAddress(queuedEmail)
      }, 'fully_registered')
    }, EMAIL_SUCCESS_MS)
    return () => clearTimeout(id)
  }, [queuedEmail, engineReady, submitLogin])
  const autoGuest = useCallback(() => submitLogin((d) => d.loginGuest(), 'guest'), [submitLogin])
  // An unattended run signs in with its own identity (the host's `unattendedRun`), never a stored account
  const unattendedLogin = useCallback(
    () => submitLogin((d) => unattendedRun()?.login(d) ?? d.loginGuest(), 'guest'),
    [submitLogin]
  )
  // Reuse the existing login. The driver picks the path its backend supports (console
  // `/login_identity` for the engine, `loginPrevious` over the bridge).
  const enterStored = useCallback(() => submitLogin((d) => d.jumpIn(), 'stored', authReturn.current), [submitLogin])
  // A stored session goes straight to the lobby, once per page: the lobby's profile menu is where
  // to sign out or switch accounts.
  const autoEntered = useRef(false)
  useEffect(() => {
    if (status !== 'reuse-login-or-new' || submitted || !engineReady || autoEntered.current) return
    if (MOCK_HOLD === 'returning') return
    if (accountChecking) return
    autoEntered.current = true
    enterStored()
  }, [status, submitted, engineReady, enterStored, accountChecking])

  // Set once the web sign-in navigates away. The page comes back from the browser's back/forward
  // cache as it was left (Back from the auth site), so showing it again clears the flag.
  const leavingForAuth = useRef(false)
  useEffect(() => {
    const shown = (): void => {
      leavingForAuth.current = false
    }
    window.addEventListener('pageshow', shown)
    return () => window.removeEventListener('pageshow', shown)
  }, [])
  // Where its origin has no sign-in page the shell signs in with the browser wallet instead of
  // leaving, and loads the page again once signed in. It answers only when that came to nothing,
  // a wallet that never answered included: the methods are offered again.
  useEffect(() => {
    if (!inShell) return
    return onShellMessage('bevy-shell:auth-login-failed', (m) => {
      const failure = walletLoginFailure(m.code)
      leavingForAuth.current = false
      screenViewed('AUTH_ERROR', { error: `wallet sign-in: ${failure.code}` })
      showToast(failure.message, { tone: 'error' })
    })
  }, [])

  // Fresh sign-in (or signing in with a different account). Web: bounce to the same-domain
  // auth site, which writes the identity back to this origin's localStorage and redirects
  // here; on an origin without that site the shell signs in with the browser wallet itself.
  // Native (the driver has loginNew): that redirect would resolve against cef:// and
  // 404 into the asset server — instead run the engine's remote-wallet flow, which opens the
  // auth site in the user's EXTERNAL browser and streams back a verification code to show.
  // The auth runs now (not deferred like Jump in — it needs the user at the code panel);
  // approval means the engine is already logged in, so the destination pick has no deferred
  // login left to run.
  const startWithAccount = useCallback((method?: LoginMethod, options?: { afterEmailVerification?: true }) => {
    if (busy || leavingForAuth.current) return
    if (options?.afterEmailVerification !== true) {
      clickButton('SIGN_IN', 'ACCOUNT_HOME')
      trackPreAuth('login_requested')
    }
    guestPick.current = null
    const driver = driverRef.current
    if (driver?.loginNew == null) {
      // the navigation is under way: a second click or another choice must not start a second one
      leavingForAuth.current = true
      screenViewed('AUTH_BROWSER_OPEN', { method: method ?? 'sso' })
      if (!options?.afterEmailVerification) trackPreAuth('verification_requested')
      redirectToAuth(undefined, method)
      return
    }
    const attempt = ++authAttempt.current
    browserVerificationReported.current = options?.afterEmailVerification === true
    setError(null)
    setBusy(true)
    setAuth({ code: null })
    driver
      .loginNew()
      .then(() => {
        if (attempt !== authAttempt.current) return // cancelled meanwhile
        browserVerificationReported.current = null
        setAuth(null)
        setBusy(false)
        pendingLogin.current = null
        setSubmitted(true)
        setAcceptedLogin({ address: null })
        resolveLogin({ cached: false, method: 'ANY' }, welcomeShown())
        // at once: the welcome page's answer may come before the next render
        submittedRef.current = true
        welcomeLink.current = urlDestination.current
        if (welcomeShown() && driverRef.current != null) askWelcome(driverRef.current)
        // the engine booted holding the world, as for Jump in: the pick is the lobby's
        if (urlDestination.current == null) {
          setLobby(true)
          setLobbyStageReady(false)
          setWelcomePending(welcomeShown())
        }
      })
      .catch((e: unknown) => {
        if (attempt !== authAttempt.current) return // cancelled: the rejection is expected
        browserVerificationReported.current = null
        setAuth(null)
        setBusy(false)
        const msg = e instanceof Error ? e.message : String(e)
        setError(msg !== '' ? msg : 'Sign-in failed')
      })
  }, [busy, resolveLogin])

  // Abort an in-flight fresh sign-in: drop the engine's login task and invalidate the pending
  // loginNew promise (it settles late — as cancelled from the relay or rejected — and is ignored).
  const cancelLogin = useCallback(() => {
    authAttempt.current++
    browserVerificationReported.current = null
    setAuth(null)
    setBusy(false)
    driverRef.current?.loginCancel().catch(() => {})
  }, [])


  // Auto-login (see lib/bootMode.ts): skip the sign-in screen the moment the engine is warm —
  // as a guest (?guest=1, the sites `/discover` embed), or with no React login at all
  // (?systemScene=: the substituted ui scene owns login in-engine, pre-react behavior), or, for a
  // host's unattended run, with the run's own identity and nothing else; a sign-in that fails ends
  // the run (runPendingLogin). The destination is auto-picked by the effect above
  // (?position / ?realm, else the hidden-HUD Genesis fallback), so this goes straight into the
  // scene. Fires once — `submitted` flips true on the first call and gates re-entry.
  useEffect(() => {
    if (boot.current.autoLogin == null || !engineReady || submitted) return
    if (boot.current.autoLogin === 'guest') autoGuest()
    // scene-owned: no React login at all — just boot the engine (a no-op deferred login).
    else if (boot.current.autoLogin === 'scene-owned') submitLogin(() => Promise.resolve(), null)
    else unattendedLogin()
  }, [engineReady, submitted, autoGuest, unattendedLogin, submitLogin])

  // Render-settle. When the scene flips from loading → loaded (visible true→false), hold the loader
  // a beat longer while the engine actually renders the world (compiling shaders / uploading
  // textures) — otherwise it's revealed as black models. Gated on the engine's `renderBusy` probe
  // and capped by MAX_REVEAL_MS so it never hangs. Mock has no engine to wait for (no renderBusy) →
  // no delay. Applies to every scene stream, not just the first, so crossings don't flash black.
  const [revealing, setRevealing] = useState(false)
  const prevSceneVisible = useRef<boolean | undefined>(undefined)
  useEffect(() => {
    const visible = sceneLoading?.visible
    const justLoaded = prevSceneVisible.current === true && visible === false
    prevSceneVisible.current = visible
    if (!justLoaded || typeof driverRef.current?.renderBusy !== 'function') return
    setRevealing(true)
    const startedAt = performance.now()
    let timer: ReturnType<typeof setTimeout>
    const tick = (): void => {
      const elapsed = performance.now() - startedAt
      const stillRendering = driverRef.current?.renderBusy?.() === true
      if ((elapsed >= MIN_REVEAL_MS && !stillRendering) || elapsed >= MAX_REVEAL_MS) {
        setRevealing(false)
        return
      }
      timer = setTimeout(tick, 120)
    }
    timer = setTimeout(tick, MIN_REVEAL_MS)
    return () => clearTimeout(timer)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sceneLoading?.visible])

  // Mirror the engine's native loading screen (SDK7 SceneLoadingWindow: `if (!visible) return null`).
  // The engine keeps its loader visible until the player's scene is rendered, and flips it back on
  // for each scene streamed into Genesis Plaza. We debounce the *reveal* (loading→world) so a brief
  // `visible` gap between scenes doesn't flash the HUD; the loader still appears INSTANTLY whenever
  // loading re-asserts. Loading = a HUD travel pending, or scene visible, or not spawned, or the
  // render-settle still holding.
  // No state received yet (sceneLoading == null) counts as loading: the loading stream is the
  // bridge-scene's domain, and until it's running and reports otherwise the world isn't ready
  // (on native the engine relay itself sends no loading state at all).
  const loadingNow = travellingTo != null || sceneLoading?.visible !== false || !playerReady || revealing
  const [loaderActive, setLoaderActive] = useState(true)
  useEffect(() => {
    if (loadingNow) {
      setLoaderActive(true)
      return
    }
    // No engine to stream scenes (mock / tests) → nothing to bridge, reveal immediately.
    if (typeof driverRef.current?.renderBusy !== 'function') {
      setLoaderActive(false)
      return
    }
    const t = setTimeout(() => setLoaderActive(false), REVEAL_DEBOUNCE_MS)
    return () => clearTimeout(t)
  }, [loadingNow])

  // A scene or world ban says why once the world shows, once for as long as it stands: the minimap
  // that marks it can be hidden, and scenes loading nearby raise the loader again and again.
  const sceneBanAnnounced = useRef(false)
  useEffect(() => {
    if (sceneBan == null) {
      sceneBanAnnounced.current = false
      dismissToast(SCENE_BAN_TOAST)
      return
    }
    if (loaderActive || sceneBanAnnounced.current) return
    sceneBanAnnounced.current = true
    showToast(SCENE_BAN_NOTICE[sceneBan], { key: SCENE_BAN_TOAST, duration: SCENE_BAN_NOTICE_MS })
  }, [sceneBan, loaderActive])

  const loadingTracker = useRef(createLoadingProgress())
  if (!loaderActive) loadingTracker.current.reset()
  const loadingProgress = loaderActive
    ? MOCK_HOLD === 'loading'
      ? MOCK_HOLD_LOADING_PROGRESS
      : loadingTracker.current.next({ scene: sceneLoading, playerReady, revealing, travelling: travellingTo != null })
    : 100
  const loadingAdvances = loadingTracker.current.advances()

  const phase: SessionPhase = !submitted
    ? 'login'
    : welcome != null || welcomePending
      ? 'welcome'
      : !destinationPicked
      ? urlDestination.current != null
        ? 'entering' // a ?position/?realm launch is about to fire — never flash the picker
        : lobby
          ? 'lobby'
          : 'picking'
      : loaderActive
        ? 'entering'
        : 'world'

  // Verifying your account: signed in to the lobby's held world, waiting for the sign-in and the
  // account's welcome answer (and an existing account's terms, answered for it). It gives up after
  // VERIFY_TIMEOUT_MS, back to the first screen with Connection Error, the stored sign-in kept. The
  // welcome answer is the bridge scene's, so the clock starts once that scene has answered the page
  // (or is reported unreachable): on a cold, busy boot it can start long after the sign-in. A bridge
  // that does neither still gives up after VERIFY_BRIDGE_WAIT_MS.
  const verifying = phase === 'welcome' && welcome == null
  useEffect(() => {
    if (!verifying) return
    const wait = bridgeAnswered ? VERIFY_TIMEOUT_MS : VERIFY_BRIDGE_WAIT_MS
    const id = setTimeout(() => cancelSignIn(VERIFY_TIMED_OUT), wait)
    return () => clearTimeout(id)
  }, [verifying, bridgeAnswered, cancelSignIn])

  const connectivity = useConnectivity(driverRef.current, phase === 'world' || phase === 'entering')
  // A /hud_login is answered once the engine took the sign-in and the HUD is past the welcome page
  // (still to come, shown, or its accept still saving): in the lobby, where its destination is
  // picked as a card's would be (or from the picker), or already entering a link's destination,
  // which wins over its own. On a link the phase is `entering` from the submit on and no lobby
  // waits for the page, so the sign-in's landing and the page are waited for apart.
  useEffect(() => {
    const pending = hudLoginPending.current
    if (pending == null || !pending.landed || pending.welcomeAwaited || phase === 'login' || phase === 'welcome' || welcomeSaving) return
    if (phase === 'lobby' && busy) return
    const destination = hudDestination.current
    // `entering` only when the pick went out: a pick that did nothing leaves the HUD where it is
    const picked = destination != null && (phase === 'lobby' || phase === 'picking') && pickDestination(destination)
    // the identity the command sent, not the page's stored sign-in as it may have moved on
    settleHudLogin({ address: pending.login.address, guest: pending.login.guest === true, phase: picked ? 'entering' : phase })
  }, [phase, busy, welcomeSaving, hudLoginTick, pickDestination, settleHudLogin])

  // A pending /hud_login is answered at once with the error (the launch and realm-check failures
  // have answered theirs by the time this runs). Only a failed launch leaves no engine to answer
  // the sign-in, so only then does its stored sign-in go back here: a boot panic the poll reports
  // after launch() returned (a launch that throws has put it back already). The bridge's dialog
  // leaves the world running, and the watchdog's stall may pass, so the engine can still land or
  // refuse the sign-in, and its answer decides (runPendingLogin).
  useEffect(() => {
    if (fatalError == null) return
    if (fatalError.source === 'launch') restoreHudSignIn()
    settleHudLogin(new Error(fatalError.message))
  }, [fatalError, settleHudLogin, restoreHudSignIn])

  // The shell's question before the page goes (apps/bevy-explorer/src/play/shell/mount.ts) is for
  // a session (the start screen has none to lose), and only for a player who turned it on in
  // Settings.
  const askBeforeLeaving = useAskBeforeLeaving()
  const sessionLive = phase !== 'login' && askBeforeLeaving
  useEffect(() => {
    if (inShell) postToShell({ type: 'bevy-shell:session', live: sessionLive })
  }, [sessionLive])
  // It asks too while a bound Ctrl, or Cmd on macOS, is held, when Ctrl+W (Cmd+W) would close the tab:
  // the shell hears the bound keys and the hold from here, and locks the bound keys in fullscreen
  // (browserKeyGuard.tsx).
  useEffect(() => (inShell ? startBrowserKeyGuard() : undefined), [])
  // The debug panel holds no input, so the engine cannot see it: while it is open, a Cancel in
  // fullscreen closes it (the Cancel dispatch below) rather than leaving fullscreen.
  useEffect(() => {
    const page = window as HudCancelWindow
    page.__hudTakesCancel = isDebugPanelOpen
    return () => {
      delete page.__hudTakesCancel
    }
  }, [])

  // The screens a phase shows (the loading screen's own are the engine's: LOADING_START / END /
  // TIMEOUT come from `crates/analytics/src/loading.rs`).
  const prevPhase = useRef<SessionPhase | null>(null)
  useEffect(() => {
    const prev = prevPhase.current
    prevPhase.current = phase
    if (prev === phase) return
    if (phase === 'lobby') screenViewed('LOBBY')
    else if (phase === 'picking') screenViewed('PLACES_PICKER')
  }, [phase])
  // The sign-in screens as mobile names them, once per showing (an error flip on the same screen
  // is not a new view). The "welcome back" panel only shows after a failed sign-in: a stored login
  // heads for the lobby under the splash.
  const loginScreen = useRef<string | null>(null)
  useEffect(() => {
    const screen =
      phase !== 'login' || boot.current.hideHud
        ? null
        : status === 'sign-in-or-guest'
          ? 'ACCOUNT_HOME'
          : status === 'reuse-login-or-new' && error != null
            ? 'COMEBACK'
            : null
    if (screen != null && screen !== loginScreen.current) {
      screenViewed(screen)
      if (screen === 'ACCOUNT_HOME') trackPreAuth('entry_screen')
    }
    loginScreen.current = screen
  }, [phase, status, error])

  // Once launched the bridge scene must exist, so from here on its absence is a fault. Not
  // 'picking': nothing is launched behind the picker.
  useEffect(() => {
    if (phase === 'welcome' || phase === 'lobby' || phase === 'entering' || phase === 'world') driverRef.current?.expectBridge?.()
  }, [phase])

  // HUD focus, declared to the engine (fire-and-forget; latest wins). `ui` reserves all
  // input above scenes — the avatar stops walking when a menu/popup opens — while the
  // system-action stream keeps flowing so Cancel/hotkeys still arrive here. `text` reserves
  // the keyboard above the stream too: keys are typing, no actions resolve at all. Chat
  // alone is deliberately NOT ui — you can walk with the chat panel open.
  const popupOpen = useSyncExternalStore(subscribePopups, hasOpenPopup)
  const locked = useSyncExternalStore(subscribeInputLock, isInputLocked)
  const [textFocused, setTextFocused] = useState(false)
  useEffect(() => {
    const update = (): void => setTextFocused(isEditableTarget(document.activeElement))
    const onFocusOut = (): void => void setTimeout(update, 0) // activeElement settles next tick
    // The cancel key blurs a focused text field (fields are otherwise sticky: while one
    // holds focus no actions resolve, so cancel could never escape it). Bubble phase, so a
    // widget that owns the key — chat's layered Escape — can stopPropagation first. A focused
    // slider's cancel key also closes the top layer, once per press and only while the engine
    // reports the claim (the exception bindingLabels states).
    const onKey = (e: KeyboardEvent): void => {
      if (!isCancelKey(e) || !isEditableTarget(e.target)) return
      const field = e.target as HTMLElement
      field.blur()
      const engineHoldsKeys = (window as EngineFocusWindow).__engineTextFocus === true
      if (isSliderTarget(field) && engineHoldsKeys && !e.repeat) systemActionRef.current('Cancel', true, true)
    }
    document.addEventListener('focusin', update, true)
    document.addEventListener('focusout', onFocusOut, true)
    window.addEventListener('keydown', onKey)
    return () => {
      document.removeEventListener('focusin', update, true)
      document.removeEventListener('focusout', onFocusOut, true)
      window.removeEventListener('keydown', onKey)
    }
  }, [])
  // `scroll` focus: the cursor sits over a scrollable HUD element, so the SCROLL gesture
  // belongs to that panel — the engine reserves the Scroll actions (every input bound to
  // them stands down for world consumers: camera zoom on a shared wheel, movement on a
  // shared key) while their edges keep streaming for the driver below. Tracked on
  // pointer crossings (pointerover, and pointermove for shadow roots), walking up for scrollable overflow.
  const [scrollHover, setScrollHover] = useState(false)
  const scrollElRef = useRef<Element | null>(null)
  const lastWheelAtRef = useRef(0)
  useEffect(() => {
    const scrollable = (el: Element): boolean => {
      const s = getComputedStyle(el)
      return (
        (/(auto|scroll)/.test(s.overflowY) && el.scrollHeight > el.clientHeight) ||
        (/(auto|scroll)/.test(s.overflowX) && el.scrollWidth > el.clientWidth)
      )
    }
    // A control that lies over a scrollable element without being inside it (the chat rail's
    // scroll arrows) names that element's id in `data-scrolls`, and stands for it.
    const scrolledBy = (el: Element): Element | null => {
      const id = el.getAttribute('data-scrolls')
      const named = id == null ? null : document.getElementById(id)
      return named != null && scrollable(named) ? named : null
    }
    // from the composed path: inside a shadow root (the scene editor's UI) e.target is its host
    const findScrollable = (t: EventTarget | undefined): Element | null => {
      let el = t instanceof Element ? t : null
      while (el != null && el !== document.body) {
        if (scrollable(el)) return el
        const named = scrolledBy(el)
        if (named != null) return named
        const root = el.parentElement == null ? el.getRootNode() : null
        el = root instanceof ShadowRoot ? root.host : el.parentElement
      }
      return null
    }
    // a crossing inside a shadow root never reaches the window as pointerover
    let over: EventTarget | undefined
    const onOver = (e: PointerEvent): void => {
      const t = e.composedPath()[0]
      if (t === over) return
      over = t
      scrollElRef.current = findScrollable(t)
      setScrollHover(scrollElRef.current != null)
    }
    // Every wheel event is stamped so the scroll driver can tell a wheel-sourced Scroll
    // edge (the DOM already scrolled natively — the wheel directions are FIXED Scroll
    // bindings, engine-enforced) from a key/gamepad one.
    const onWheel = (): void => {
      lastWheelAtRef.current = performance.now()
    }
    window.addEventListener('pointerover', onOver)
    window.addEventListener('pointermove', onOver)
    window.addEventListener('wheel', onWheel, true)
    return () => {
      window.removeEventListener('pointerover', onOver)
      window.removeEventListener('pointermove', onOver)
      window.removeEventListener('wheel', onWheel, true)
    }
  }, [])
  // The scroll driver: Scroll press/release edges from the action stream scroll the hovered
  // panel at a steady rate while held — this is what makes panels scrollable from ANY
  // Scroll binding (gamepad shoulder buttons, keys), not just the wheel.
  const scrollDirsRef = useRef(new Set<string>())
  const scrollAnimRef = useRef<number | null>(null)
  const scrollTickAtRef = useRef(0)
  const HUD_SCROLL_SPEED = 800 // px/s
  const ensureScrollLoop = (): void => {
    if (scrollAnimRef.current != null || scrollDirsRef.current.size === 0) return
    scrollTickAtRef.current = performance.now()
    const tick = (): void => {
      const dirs = scrollDirsRef.current
      if (dirs.size === 0) {
        scrollAnimRef.current = null
        return
      }
      const now = performance.now()
      const d = (HUD_SCROLL_SPEED * (now - scrollTickAtRef.current)) / 1000
      scrollTickAtRef.current = now
      scrollElRef.current?.scrollBy({
        left: (dirs.has('Right') ? d : 0) - (dirs.has('Left') ? d : 0),
        top: (dirs.has('Down') ? d : 0) - (dirs.has('Up') ? d : 0)
      })
      scrollAnimRef.current = requestAnimationFrame(tick)
    }
    scrollAnimRef.current = requestAnimationFrame(tick)
  }
  useEffect(
    () => () => {
      if (scrollAnimRef.current != null) cancelAnimationFrame(scrollAnimRef.current)
    },
    []
  )
  // photo mode reserves all input like a page; the engine reads the camera's keys above that
  const photoModeActive = photoMode?.active ?? false
  const uiFocus = anyPanelOpen || popupOpen || locked || photoModeActive
  // a popup opening on top of photo mode ends it
  useEffect(() => {
    if (popupOpen && photoModeActive) setPhotoModeEnabled(false, 'button')
  }, [popupOpen, photoModeActive, setPhotoModeEnabled])
  // `covered` also spans the loading overlay: it outlives the engine's own out-of-world state
  // (player spawn, render-settle, reveal debounce), so the engine can't see that tail itself.
  const covered = menuPageOpen || phase === 'welcome' || phase === 'lobby' || phase === 'entering'
  // The open menu page, by the SystemAction that toggles it, or 'Shop', which has none (the pages
  // are exclusive, so at most one is open). The engine answers a scene's openExplorerUi from this,
  // and writes the page's opened/closed events to the scene whose request opened it.
  const menu = settingsOpen ? 'Settings'
    : backpackOpen ? 'Backpack'
    : communitiesOpen ? 'Communities'
    : mapOpen ? 'Map'
    : placesOpen ? 'Places'
    : galleryOpen ? 'Gallery'
    : eventsOpen ? 'Events'
    : shopOpen ? 'Shop'
    : null
  useEffect(() => {
    if (phase !== 'world' && phase !== 'entering' && phase !== 'lobby' && phase !== 'welcome') return
    // The lobby and the welcome page hold input like a menu page: the player can't walk under them.
    const ui = uiFocus || phase === 'lobby' || phase === 'welcome'
    driverRef.current?.send({ kind: 'uiFocus', ui, text: textFocused, scroll: scrollHover, covered, menu })
  }, [phase, uiFocus, textFocused, scrollHover, covered, menu])

  // Pre-world the bridge stream doesn't exist, so popups opened during login/entering
  // (realm errors, world-visit prompts) need a DOM cancel fallback; in-world the engine's
  // 'Cancel' action owns closing (see the dispatcher below).
  useWindowKeyDown(
    (e) => {
      if (!isCancelKey(e) || isInputLocked() || !hasOpenPopup()) return
      e.preventDefault()
      e.stopPropagation()
      closeTopPopup()
    },
    { capture: true, enabled: phase !== 'world' && phase !== 'lobby' }
  )

  // A scene's request to open the Shop on a section (openExplorerUi). The engine waits for the
  // Shop in the uiFocus report above, or for a refusal: `unavailable` where this host's Shop has
  // no such sections (or the editor holds the HUD), `busy` where a panel key would be dropped too
  // or a panel is already up, which the request must not close. It is decided here, on the render
  // that follows its receipt, and not in the message handler: this render holds every panel opened
  // before the request, one a key press opened in the same tick included. A layout effect, so
  // no later event is handled between that render and the decision.
  useLayoutEffect(() => {
    if (shopAsk == null) return
    setShopAsk(null)
    const refuse = (reason: ShopRefusal): void => {
      driverRef.current?.send({ kind: 'shopRequestRefused', id: shopAsk.id, reason })
    }
    if (!IN_WORLD_SHOP || (EDITOR_BUILD && !hudActsOn(editorMode, 'Shop'))) {
      refuse('unavailable')
      return
    }
    const typing = isEditableTarget(document.activeElement) || (window as EngineFocusWindow).__engineTextFocus === true
    if (phase !== 'world' || isInputLocked() || hasOpenPopup() || photoModeActiveRef.current || typing || anyPanelOpen) {
      refuse('busy')
      return
    }
    setShopRequest(shopAsk)
    showShop()
    // as a panel shortcut does, the request brings the whole UI back with the Shop
    setUiHidden('none')
    // Fires once per received request and decides on the render that holds it: the rest is read
    // from that render on purpose.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [shopAsk])

  // Engine-authoritative hotkeys (the [M]/[Z]/… hints in the nav + sidebar): SystemAction
  // edges relayed from the engine's input stream via the bridge, so user rebinds apply and
  // keys fire regardless of where keyboard focus sits. The engine already resolves nothing
  // while `text` focus is declared; the DOM-focus guards stay as defence for the declaration
  // race (a keystroke landing before the uiFocus relay does).
  systemActionRef.current = (action, pressed, heldByHud = false) => {
    // Scroll edges (both edges — held scrolls continuously) drive the hovered panel via
    // the driver above. Wheel-sourced edges are skipped: the DOM scrolled natively on the
    // wheel event itself, and acting on its echo would double-scroll.
    const scrollDir = /^Scroll(Up|Down|Left|Right)$/.exec(action)
    if (scrollDir != null) {
      if (pressed && performance.now() - lastWheelAtRef.current < 250) return
      if (pressed) scrollDirsRef.current.add(scrollDir[1])
      else scrollDirsRef.current.delete(scrollDir[1])
      ensureScrollLoop()
      return
    }
    if (!pressed || (phase !== 'world' && phase !== 'lobby') || isInputLocked()) return
    if (isEditableTarget(document.activeElement)) return
    // A key the HUD held from the engine itself never reached it: the claim this guard sees is
    // the slider's own, still being released (the engine reports every keyboard claim).
    if (!heldByHud && (window as EngineFocusWindow).__engineTextFocus) return
    if (EDITOR_BUILD && !hudActsOn(editorMode, action)) return
    // 'Cancel' is the one action handled even with a popup open: the engine resolved the
    // cancel key or gamepad button, and this is the single layered close — the most recent of
    // the topmost popup and the topmost registered leaf layer (lightbox, open dropdown, a menu
    // inside a popup — see cancelLayers) first, else any open panels. One layer per press.
    if (action === 'Cancel') {
      if (dispatchCancelLayer(topPopupOrder())) return
      if (hasOpenPopup()) closeTopPopup()
      // the lobby sits under the panels it opens: close those first, then the lobby
      else if (anyPanelOpenExceptLobby) panelSetters.forEach((set) => set(false))
      // the debug panel closes after every popup, leaf layer, panel and the lobby
      else if (isDebugPanelOpen() && !lobbyOpen) closeDebugPanel()
      else setLobbyOpen(false)
      return
    }
    // the startup lobby mounts only what it opens itself; the world's hotkeys wait for the world
    if (phase === 'lobby') return
    if (hasOpenPopup()) return
    // in photo mode only its own key and the gallery key act, and both close it
    if (photoModeActiveRef.current) {
      if (action === 'PhotoMode' || action === 'Gallery') setPhotoModeEnabled(false, 'shortcut')
      if (action === 'Gallery') toggleGallery()
      return
    }
    // Quick emotes: while the wheel is open, QuickEmoteN plays that slot's emote (which also
    // closes the wheel). With the wheel closed a number does nothing — this covers both
    // "hold B, tap a number" and "tap B, then a number", since either way B opened the wheel.
    const quickEmote = /^QuickEmote(\d)$/.exec(action)
    if (quickEmote != null) {
      if (!emotesOpen) return
      const emote = emotes.find((em) => em.slot === Number(quickEmote[1]))
      if (emote) playEmote(emote.urn)
      return
    }
    if (action === 'HideUi') {
      setUiHidden(uiHiddenRef.current === 'none' ? 'explorer' : uiHiddenRef.current === 'explorer' ? 'all' : 'none')
      return
    }
    switch (action) {
      case 'Map': toggleMap(); break
      case 'Places': togglePlaces('shortcut'); break
      case 'Events': toggleEvents('shortcut'); break
      case 'Communities': toggleCommunities(); break
      case 'Backpack': toggleBackpack(); break
      case 'Gallery': toggleGallery(); break
      case 'PhotoMode': setPhotoModeEnabled(true, 'shortcut'); break
      case 'Settings': toggleSettings(); break
      case 'Friends': toggleFriends(); break
      case 'ChatPanel': toggleChat(); break
      case 'Emote': toggleEmotes(); break
      default: return
      // 'Microphone' is NOT handled here: MicUiPlugin isn't NativeUi-gated, so the engine
      // itself opens the mic on press and closes it on release (the mic relay updates the
      // HUD icon).
      // 'Chat' (Enter) is NOT handled here: the bridge's chat domain turns it into the
      // dedicated 'focusChat' message (releasing the engine pointer lock scene-side too).
    }
    // a panel shortcut brings the whole UI back with the panel it opens
    setUiHidden('none')
  }

  // Stable slices let memoized surfaces (the minimap) skip HUD re-renders they don't depend on.
  // Travel asked from a menu page over the startup lobby is the lobby's pick: it releases the held
  // world and leaves the lobby, and closes the page here, once, so it is not there on arrival (the
  // page must not toggle itself after: that would open it again). A pick the lobby refuses leaves
  // the page as it is and says why.
  const mapSlice = useMemo(() => {
    const pick = (dest: Destination): TravelOutcome | null => {
      if (!lobbyRef.current) return null
      if (!pickDestination(dest)) {
        showToast(SIGNING_IN_PICK)
        return 'refused'
      }
      closeAllPanels()
      return 'lobby'
    }
    return {
      x: mapParcel.x,
      y: mapParcel.y,
      open: mapOpen,
      toggle: toggleMap,
      teleport: (x: number, y: number): TravelOutcome => pick({ kind: 'parcel', x, y }) ?? (teleport(x, y), 'sent'),
      changeRealm: (realm: string): TravelOutcome => pick({ kind: 'world', realm }) ?? (changeRealm(realm), 'sent'),
      teleportToPlace: (x: number, y: number): TravelOutcome => pick({ kind: 'parcel', x, y }) ?? (teleportToPlace(x, y), 'sent'),
      home: homeScene(),
      canPinHome,
      setHome: setHomeScene,
      clearHome: clearHomeScene
    }
  }, [mapParcel, mapOpen, toggleMap, teleport, changeRealm, teleportToPlace, homeScene, canPinHome, setHomeScene, clearHomeScene, pickDestination, closeAllPanels])
  const minimapSlice = useMemo(
    () => ({
      pose: poseRef,
      satelliteView,
      sceneTitle,
      restrictions: mic.sceneBlocked ? [NEARBY_VOICE_RESTRICTION] : [],
      sceneBan,
      donatePlace: donatePlaceKey ? (JSON.parse(donatePlaceKey) as DonatePlace) : null,
      linkRealm,
      setConfig: setMinimapConfig,
      cameraReady: minimapCameraReady,
      reloadScene
    }),
    [satelliteView, sceneTitle, mic.sceneBlocked, sceneBan, donatePlaceKey, linkRealm, setMinimapConfig, minimapCameraReady, reloadScene]
  )
  // Where this host has an in-world Shop the HUD may open: not while the scene editor holds the Shop's surface.
  const shopActsHere = IN_WORLD_SHOP && !(EDITOR_BUILD && !hudActsOn(editorMode, 'Shop'))

  return {
    phase,
    playSound: playUiSound,
    playerReady,
    lobbyStageReady,
    signinStageReady,
    turnLobbyAvatar,
    lobbyPage: { open: lobbyOpen, toggle: toggleLobby, travel: travelFromLobbyInWorld },
    lobbyData: { warm: warmLobby, communitiesLoaded, covered: anyPanelOpenExceptLobby },
    homeScene,
    avatarPreviewRect,
    avatarPreviewReady,
    passportPreview,
    pickDestination,
    welcome: {
      terms: welcome?.terms ?? false,
      newProfile: welcome?.newProfile ?? false,
      pending: welcome == null,
      saving: welcomeSaving,
      error: welcomeError,
      showLook,
      accept: acceptWelcome,
      email: signInEmail,
      openLegal
    },
    sceneLoading,
    connectivity,
    loadingProgress,
    loadingAdvances,
    travelError,
    dismissTravelError,
    platformBan: { notice: platformBan, travelRefused: banRefusedTravel, dismissTravelRefused: dismissBanRefusedTravel, confirmed: banConfirmed, recheck: recheckPlatformBan },
    autoGraphics: { notice: autoGraphicsNotice, dismiss: dismissAutoGraphics },
    travellingTo,
    loadingTips,
    fatalError,
    reload: () => location.reload(),
    dismissFatal: () => {
      // Re-arm the engine watchdog (it left its `shown` flag set when it bridged the crash) so a later
      // genuine crash still surfaces, and clear the stashed panic so it isn't re-read stale.
      driverRef.current?.rearmCrashWatchdog?.()
      driverRef.current?.clearEnginePanic?.()
      setFatalError(null)
    },
    hover,
    cursorLocked,
    proximity,
    chat: {
      messages: channelMessages,
      send: sendChat,
      playSound: playUiSound,
      react: reactInChat,
      sendReaction,
      onReaction,
      nearby: messages,
      bubbleText,
      channel,
      select: selectChannel,
      conversations,
      openConversation,
      closeConversation,
      deleteHistory,
      communities: communityConversations,
      openCommunity,
      closeCommunity,
      open: chatOpen,
      toggle: toggleChat,
      members,
      speaking,
      mention: mentionInChat,
      pendingMention,
      consumeMention,
      unread: chatUnread,
      setActive: setChatActive,
      nearbyUnread,
      focusTick: chatFocusTick,
      requestFocus: requestFocusChat
    },
    friends: {
      available: friendsData.available,
      list: friendsData.friends,
      received: friendsData.received,
      sent: friendsData.sent,
      blocked: friendsData.blocked,
      blockedUsers: friendsData.blockedUsers,
      blockedBy: friendsData.blockedBy,
      loading: friendsData.loading,
      open: friendsOpen,
      toggle: toggleFriends,
      close: closeFriends,
      act: friendAct,
      pending: friendPending,
      mutuals: mutualFriends,
      loadMutuals: loadMutualFriends,
      friendCounts,
      loadFriendCount
    },
    settings: { list: settings, open: settingsOpen, toggle: toggleSettings, openOn: openSettingsOn, set: settingSet, load: loadSettings, refresh: refreshSettings },
    bindings: { list: bindings, set: bindingsSet, reset: bindingsReset, capture: captureBinding },
    profile: {
      data: profile,
      open: profileOpen,
      toggle: toggleProfile,
      ownedNames,
      saving: profileSaving,
      saveError: profileSaveError,
      save: saveProfile,
      saveNameColor,
      requestOwnedNames,
      dismissSaveError: dismissProfileSaveError
    },
    runDebugCommand,
    skybox: {
      open: skyboxOpen,
      toggle: toggleSkybox,
      watch: watchSky,
      hours: skyboxHours,
      progressing: skyboxProgressing,
      sceneLocked: skyboxSceneLocked,
      setHours: setSkyboxHours,
      setProgressing: setSkyboxProgressing
    },
    notifications: {
      list: notifications,
      unread: notifications.reduce((n, x) => n + (x.read ? 0 : 1), 0),
      open: notificationsOpen,
      toggle: toggleNotifications,
      markAllRead: markNotificationsRead
    },
    emotes: { list: emotes, open: emotesOpen, toggle: toggleEmotes, play: playEmote, equip: equipEmote },
    queryGifting,
    backpack: {
      list: catalogItems, total: catalogTotal, loading: catalogLoading, failed: catalogFailed, query: queryCatalog, retry: retryCatalog,
      equipped: equippedWearables, loadLook, open: backpackOpen, toggle: toggleBackpack, show: showBackpack, bodyShape, colors: avatarColors, setColor: setAvatarColor, equip: equipWearables, saveError, retrySave, revertSave, preview: previewWearables, focus: focusPreview, stage: stagePreview, nametag: nametagPreview, emote: emotePreview, rotate: rotatePreview, zoom: zoomPreview, scroll: scrollPreview, pan: panPreview, forceRender, setForceRender,
      outfits: outfits.outfits, outfitSlots: extraOutfitSlots ? 10 : 5, outfitsLoaded, outfitOperation, outfitEquipping, warnAboutClearingExtraOutfits,
      saveOutfit, deleteOutfit, outfitError, dismissOutfitError, equipOutfit, previewOutfit, restoreOutfitPreview, showOutfits,
      outfitHistory, randomizeOutfit, undoOutfit, redoOutfit
    },
    communities: { list: communities, loaded: communitiesLoaded, browse: communityBrowse, loadBrowse: loadCommunityBrowse, loadMoreBrowse: loadMoreCommunityBrowse, open: communitiesOpen, toggle: toggleCommunities, create: createCommunity, update: updateCommunity, remove: deleteCommunity, deleted: deletedCommunity, save: communitySave, clearSave: clearCommunitySave, placeOptions: communityPlaceOptions, loadPlaceOptions: loadCommunityPlaceOptions, clearPlaceOptions: clearCommunityPlaceOptions, removePlace: removeCommunityPlace, memberAction: communityMemberAction, join: joinCommunity, requestToJoin: requestToJoinCommunity, cancelRequest: cancelJoinRequest, leave: leaveCommunity, error: communityError, notifications: communityNotifications, loadNotifications: loadCommunityNotifications, setNotifications: setCommunityNotificationsFor, members: communityMembers, loadMembers: loadCommunityMembers, loadMoreMembers: loadMoreCommunityMembers, detail: communityDetail, loadDetail: loadCommunityDetail, cards: communityCards, fetch: fetchCommunity, invites: communityInvites, loadInvites: loadCommunityInvites, pendingCount, requestsReceived, loadInvitesCount: loadCommunityInvitesCount, manageRequest: manageCommunityRequest, memberSections, cardOpen: setOpenCard, loadMemberSection, loadMoreMemberSection, invitable, loadInvitable, invite: inviteToCommunity, unban: unbanCommunityMember, photos: communityPhotos, loadMorePhotos: loadMoreCommunityPhotos, retryPhotos: retryCommunityPhotos, posts: communityPosts, loadPosts: loadCommunityPosts, loadMorePosts: loadMoreCommunityPosts, events: communityEvents, loadEvents: loadCommunityEvents, loadMoreEvents: loadMoreCommunityEvents, createPost: createCommunityPost, deletePost: deleteCommunityPost, likePost: likeCommunityPost },
    map: mapSlice,
    minimap: minimapSlice,
    places: { open: placesOpen, toggle: togglePlaces, close: closePlaces, readSigned: readSignedPlace, worldAccess },
    events: { open: eventsOpen, toggle: toggleEvents, close: closeEvents, data: eventsData, memberOf: eventCommunities },
    shop: { open: shopOpen, toggle: toggleShop, request: shopRequest, item: shopItem, openItem: shopActsHere ? openShopItem : undefined, buyItem: shopActsHere && host.openItemPurchase != null ? buyShopItem : undefined },
    create: { open: createOpen, toggle: toggleCreate, show: showCreate },
    photoMode: {
      snapshot: photoMode,
      active: photoMode?.active ?? false,
      capture: photoCapture,
      set: setPhotoModeEnabled,
      take: takePhoto
    },
    gallery: {
      open: galleryOpen,
      toggle: toggleGallery,
      fetchPage: fetchGalleryPage,
      metas: galleryMetas,
      loadPhoto: loadGalleryPhoto,
      loadWearables: loadGalleryWearables,
      setPublic: setGalleryPhotoPublic,
      remove: removeGalleryPhoto
    },
    permissions: {
      pending: permissionQueue,
      visit: visitAnswers.filter((e) => e.scene === sceneHash),
      triggered: triggeredPermissions,
      inForce: permissionsInForce.filter((e) => e.scene === sceneHash).map((e) => e.ty),
      scene: sceneHash,
      unseenDenied,
      markSeen: markPermissionsSeen,
      rules: permissionRules,
      loadRules: loadPermissionRules,
      setRule: setPermissionRule,
      clearRule: clearPermissionRule,
      resetDefaults: resetPermissions,
      resolve: resolvePermission
    },
    worldPassword: { pending: worldPassword, resolve: resolveWorldPassword },
    portables: { list: portables, stop: stopPortable, restart: restartSmartWearable },
    editor: { mode: editorMode, setMode: setEditorMode },
    mic: { enabled: mic.enabled, available: mic.available, sceneBlocked: mic.sceneBlocked, refusals: mic.refusals, keyHeld: mic.keyHeld, toggle: toggleMic },
    nearbyMutes: { muted: nearbyMuted, set: setNearbyMute },
    voiceChat: { state: voiceChatState, active: activeVoiceChats, activeLoaded: activeVoiceChatsLoaded, scene: sceneVoiceChat, guest: profile?.isGuest === true, act: voiceChatAct },
    nav,
    openExternalUrl,
    fetchSatelliteTile,
    setEngineViewport,
    lobbyStage: { preset: lobbyStagePresetState, offered: lobbyStageOffered, set: setLobbyStage },
    setInteractableArea,
    logout,
    menuOpen,
    hudHidden: uiHidden !== 'none',
    sceneUiHidden: uiHidden === 'all',
    closeAllPanels,
    login: {
      status,
      account,
      authenticated,
      signedInAs,
      busy,
      error,
      engineReady,
      avatarLoaded,
      loadProgress,
      loadStep,
      startWithAccount,
      authPending: auth != null,
      held: MOCK_HOLD === 'returning',
      authCode: auth?.code ?? null,
      cancelLogin,
      cancelSignIn: () => cancelSignIn(),
      exploreAsGuest,
      acceptQueued: queuedGuest,
      emailAvailable: driverRef.current?.emailSendCode != null && driverRef.current.emailAvailable !== false,
      sendEmailCode,
      verifyEmailCode,
      emailQueued: queuedEmail != null,
    }
  }
}
