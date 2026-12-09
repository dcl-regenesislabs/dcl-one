// Typed accessor for the engine's `~system/BevyExplorerApi` (the SystemApi), available only
// inside the super-user (--system-scene) scene sandbox. This is the ENGINE-side surface (raw shapes);
// the wire shapes React sees live in the shared protocol. Only the methods the domains use
// are declared — extend as needed.
import type { ActionWire, Setting } from '@explorer-core/engine/protocol'
import type { CompactProfile, SerializedProfile } from './domains/profile'
import type {
  AnalyticsEvent,
  AvatarModifierState,
  AvatarShapeNametag,
  BlockedUserData,
  BlockingStatusData,
  ChatMessage,
  ChatReactionData,
  CommunityMemberConnectivityData,
  ConnectivitySnapshot,
  CommunityVoiceUpdate,
  DmHistoryEntryData,
  DmUserStateData,
  ListenedCommunity,
  VoiceChatAction,
  VoiceChatState,
  VoiceMessage,
  FriendData,
  FriendRequestData,
  FriendStatusData,
  HoverAction,
  HoverEvent,
  ItemPurchaseRequest,
  SetItemPurchaseState,
  SetShopRequestRefused,
  ShopRequest,
  HomeScene,
  OutfitsData,
  LiveSceneInfo,
  LobbyStage,
  MapPinInfo,
  WorldAccessVerdict,
  FeatureFlag,
  PermanentPermissionItem,
  PermissionRequestEvent,
  PhotoModeState,
  PlatformBanNotice,
  PortableInfo,
  ProfileChangedEvent,
  ProximityEvent,
  ReactionData,
  SatelliteView,
  SceneBanNotice,
  SceneLoadingUi,
  PreviewCollection,
  SelfPreviewEvent,
  SelfPreviewOptions,
  SetAvatarData,
  SetSinglePermission,
  TextureOptimizationStatus,
  Vector3,
  WelcomeState,
  WorldAccessEvent
} from '@explorer-core/engine/generated'

// --- raw social-service shapes (BevyApi.social.*), generated from the Rust structs ---
export type { FriendData, FriendStatusData, FriendRequestData }
export type BlockingStatus = BlockingStatusData

// Per-player AvatarModifierArea flags and Pulse absence. For example, hideProfile disables
// opening the player's passport. A room-only peer appears with pulseAbsent even when both hide
// flags are false. An entry is present when at least one flag is set.
export type { AvatarModifierState }

export type SocialApi = {
  getSocialInitialized: () => Promise<boolean>
  getOnlineFriends: () => Promise<FriendStatusData[]>
  getMutualFriends: (address: string) => Promise<FriendData[]>
  getFriendshipEventStream: () => Promise<AsyncIterable<unknown>>
  getFriendConnectivityStream: () => Promise<AsyncIterable<unknown>>
  getBlockUpdateStream: () => Promise<AsyncIterable<unknown>>
  getReceivedFriendRequests: () => Promise<FriendRequestData[]>
  getSentFriendRequests: () => Promise<FriendRequestData[]>
  getBlockingStatus?: () => Promise<BlockingStatus>
  getBlockedUsers: () => Promise<BlockedUserData[]>
  sendFriendRequest: (address: string, message?: string) => Promise<unknown>
  acceptFriendRequest: (address: string) => Promise<void>
  rejectFriendRequest: (address: string) => Promise<void>
  cancelFriendRequest: (address: string) => Promise<void>
  deleteFriend: (address: string) => Promise<void>
  blockUser: (address: string) => Promise<void>
  unblockUser: (address: string) => Promise<void>
  /** One stream per address; `close()` ends it. */
  getDmUserStateStream: (address: string) => AsyncIterable<DmUserStateData> & { close: () => void }
  /** The stored lines of a conversation: a partner's wallet or `community:<id>`. */
  getDmHistory: (address: string) => Promise<DmHistoryEntryData[]>
  deleteDmHistory: (address: string) => void
  /** Community members coming online or going offline (never away); the local user's own
   *  updates say which communities they are in. */
  getCommunityConnectivityStream: () => Promise<AsyncIterable<CommunityMemberConnectivityData>>
  /** The communities whose chat channels the local user listens to; replaces the set. */
  setCommunityChannels: (communities: ListenedCommunity[]) => void
}

/** Private calls and community streams (BevyApi.voiceChat.*), generated from the Rust structs. */
export type { VoiceChatState, VoiceChatAction, CommunityVoiceUpdate }
export type VoiceChatApi = {
  /** The voice chat state now, then on every change; `close()` ends it. */
  getStateStream: () => AsyncIterable<VoiceChatState> & { close: () => void }
  /** Every community stream started / ended broadcast; `close()` ends it. */
  getCommunityUpdateStream: () => AsyncIterable<CommunityVoiceUpdate> & { close: () => void }
  /** Fire and forget; the outcome shows on the state stream. */
  action: (action: VoiceChatAction) => void
}

export type ChatStreamMessage = ChatMessage
export type SceneLoadingState = SceneLoadingUi
export type MicState = { enabled: boolean; available: boolean; scene_blocked: boolean; refusals: number; key_held?: boolean }

// World-entity hover events. targetType: 0=WORLD, 1=UI, 2=AVATAR. eventType: PointerEventType.
// eventInfo.maxPlayerDistance absent/null → the entry is range-gated by camera distance only (the
// PBPointerEvents default when neither is set is a 10m camera check), per pointer_events.proto's
// distance-rule doc.
export type HoverEntry = HoverAction
export type SystemHoverEvent = HoverEvent

// Proximity (in-range) events for world entities. entityPosition is world-space; the bridge
// projects it to screen each frame so React can anchor a tooltip on it.
export type Vec3 = Vector3
export type SystemProximityEvent = ProximityEvent
export type { PhotoModeState }

// Global engine input actions. `action` is the SystemAction variant name (e.g. 'Cancel' = Escape,
// 'Map', 'Chat'); `pressed` is press vs release. Emitted authoritatively by the engine even while it
// holds keyboard focus, so the HUD can react to Escape without a DOM keydown.
export type SystemActionEvent = { action: string; pressed: boolean }

export type KernelFetchRequest = {
  url: string
  init: { headers?: Record<string, string>; method: 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE'; body?: string | Uint8Array }
  meta: string
}
export type KernelFetchResponse = { ok: boolean; status: number; statusText?: string; body: string }

// A scene's pending permission request (`type: 'request'`; `ty` is the serde enum name, e.g.
// 'ChangeRealm'; `scene` is the scene HASH — resolve its title via liveSceneInfo()), or
// `type: 'cancelled'` when the engine resolved an earlier request itself.
export type PermissionRequestRaw = PermissionRequestEvent
// Persist a permission at a level. `value` is the scene hash (Scene) or realm url (Realm),
// unused for Global. `allow: null` clears the stored value; 'Ask' stores an explicit prompt.
export type SetPermanentPermissionBody = {
  level: 'Scene' | 'Realm' | 'Global'
  value?: string
  ty: string
  allow: 'Allow' | 'Deny' | 'Ask' | null
}
// A scene used a permission (common::structs::PermissionUsed, camelCase; not a ts-rs type).
// `scene` is the scene HASH; `wasAllowed` false is a refused use.
export type PermissionUsedRaw = {
  ty: string
  additional: string | null
  scene: string
  wasAllowed: boolean
  /** Absent for a use. Present when what the permission allows starts (true) or stops (false)
   *  acting on the player; an engine that does not report it never sends it. */
  inForce?: boolean | null
}

export type BevyApiInterface = {
  getHomeScene: () => Promise<HomeScene>
  /** The self-preview launch lists, all empty outside a self-preview session. Older engines lack it. */
  getSelfPreview?: () => Promise<SelfPreviewOptions>
  /** Registers a builder collection's draft items, or with `items: null` moves them to a new file
   *  prefix. Rejects with the engine's refusal. Older engines lack it. */
  setPreviewCollection?: (collection: PreviewCollection) => Promise<void>
  /** A collection whose files answered 401 (`denied`), or a debug request to renew (`renew`). */
  getSelfPreviewEventStream?: () => Promise<AsyncIterable<SelfPreviewEvent>>
  /** null takes the lobby stage down. */
  setLobbyStage?: (stage: LobbyStage | null) => Promise<void>
  quit?: () => void
  /** Whether the local user may enter a world (`name.dcl.eth`), by the realm change's own check. */
  getWorldAccess?: (world: string) => Promise<WorldAccessVerdict>
  /** Pin the home scene the engine boots into and the HUD's home actions go to. */
  setHomeScene: (home: { realm: string; parcel: { x: number; y: number } }) => Promise<void>
  clearHomeScene: () => Promise<void>
  /** What the welcome page must show for the signed-in account (all false when the host shows none). */
  getWelcome?: () => Promise<WelcomeState>
  /** The welcome page's accept: records the terms for this install. A held new profile deploys with
   *  the setAvatar after it. */
  acceptTerms?: () => Promise<void>
  getSettings: () => Promise<Setting[]>
  setSetting: (name: string, value: number) => Promise<void>
  /** The settings list now, then again whenever a value or choice changes (a microphone plugged in
   *  or out). Optional: absent on runtimes whose SystemApi predates it. */
  getSettingsStream?: () => Promise<AsyncIterable<Setting[]>>
  /** Full binding table: [Action, InputIdentifier[]] pairs, e.g. [{System:'Map'}, ['KeyM','Tab']].
   *  Shapes pinned to crates/common/src/inputs.rs (see protocol.ts wire types). */
  getInputBindings: () => Promise<{ bindings: Array<[ActionWire, string[]]> }>
  /** Whole-table replace; persists engine-side. */
  setInputBindings: (data: { bindings: Array<[ActionWire, string[]]> }) => Promise<void>
  /** Resolves with the next physical input pressed (press-a-key capture). No cancel: a stale
   *  request resolves on the next input, so callers must discard outdated resolutions. */
  getNativeInput: () => Promise<string>
  /** Declare HUD focus: `ui` = a menu/popup is active (input reserved above scenes, the
   *  system-action stream keeps flowing); `text` = a HUD text field holds keyboard focus
   *  (keys are typing — no actions resolve at all); `scroll` = the cursor is over a
   *  scrollable HUD element (the Scroll ACTIONS are reserved, so every input bound to
   *  them drives the panel rather than world consumers like camera zoom); `covered` = a
   *  full-screen HUD surface (menu page, loading overlay) hides the world (scenes see
   *  EngineInfo.scene_hidden); `menu` = the open full-screen menu page, named by the SystemAction
   *  that toggles it ('Map', 'Backpack', ...) or 'Shop', which has none and is sent only to an
   *  engine with getShopRequestStream, else null (backs the scene-facing openExplorerUi action:
   *  its OPENED and WAS_ALREADY_OPEN verdicts and the page's opened/closed events). */
  setUiFocus: (focus: { ui: boolean; text: boolean; scroll: boolean; covered: boolean; menu: string | null }) => Promise<void>
  /** Insets (px from each window edge) of the area the HUD leaves free; scenes read it from
   *  UiCanvasInformation.interactable_area. */
  setInteractableArea: (area: { left: number; top: number; right: number; bottom: number }) => void
  sendChat: (message: string, channel: string) => void
  /** Replace the text of the chat bubble still showing `messageId` (its translation, or the
   *  original back); a message no bubble shows is ignored. */
  setChatBubbleText: (messageId: string, message: string) => void
  /** Puts the engine's own nametag on one of this scene's avatars (an AvatarShape entity), or takes it away (null).
   *  The tag goes with the avatar's shape. Optional: absent on runtimes that predate it. */
  setAvatarShapeNametag?: (entity: number, nametag: AvatarShapeNametag | null) => void
  getChatStream: () => Promise<AsyncIterable<ChatStreamMessage>>
  /** Add or remove the local user's reaction to a chat message; echoed on getChatReactionStream. */
  sendChatReaction: (channel: string, messageId: string, emoji: string, remove: boolean, participated?: boolean) => void
  /** Every reaction to a chat message, the local user's included. */
  getChatReactionStream: () => Promise<AsyncIterable<ChatReactionData>>
  /** React with an emoji, shown over the local user's avatar; an emoji the wire does not carry
   *  does nothing. Optional: absent on runtimes whose SystemApi predates it. */
  sendReaction?: (emoji: string) => void
  /** Situational reactions as they play, the local user's included; none while the "Chat
   *  Reactions" setting is off. Optional: absent on runtimes whose SystemApi predates it. */
  getReactionStream?: () => Promise<AsyncIterable<ReactionData>>
  getVoiceStream: () => Promise<AsyncIterable<VoiceMessage>>
  getSystemActionStream: () => Promise<AsyncIterable<SystemActionEvent>>
  getSceneLoadingUIStream: () => Promise<AsyncIterable<SceneLoadingState>>
  getAnalyticsEventStream: () => Promise<AsyncIterable<AnalyticsEvent>>
  /** The preview server's texture import status (preview mode only). Optional: absent on runtimes
   *  whose SystemApi predates it. */
  getTextureOptimizationStream?: () => Promise<AsyncIterable<TextureOptimizationStatus>>
  getHoverStream: () => Promise<AsyncIterable<SystemHoverEvent>>
  getProximityStream: () => Promise<AsyncIterable<SystemProximityEvent>>
  getConnectivityStream: () => Promise<AsyncIterable<ConnectivitySnapshot>>
  retryConnectivity: () => void
  /** Photo mode (the camera reel's in-world camera): its state whenever it changes. Optional:
   *  absent on runtimes whose SystemApi predates it. */
  getPhotoModeStream?: () => Promise<AsyncIterable<PhotoModeState>>
  /** Every profile the engine takes a new version of — a nearby player's, or the local player's own. */
  getProfileChangedStream: () => Promise<AsyncIterable<ProfileChangedEvent>>
  /** Run an engine console command (no leading slash) and await its reply; rejects with the failure
   *  message. Optional: absent on runtimes whose SystemApi predates it, so callers must degrade. */
  consoleCommand?: (cmd: string, args: string[]) => Promise<string>
  getMicState: () => Promise<MicState>
  setMicEnabled: (enabled: boolean) => void
  /** Saved per account by the engine. Optional: absent on runtimes whose SystemApi predates it. */
  setNearbyMuted?: (address: string, muted: boolean) => Promise<void>
  /** The wallets whose nearby voice is muted: the list now, then again on every change. */
  getNearbyMuteStream?: () => Promise<AsyncIterable<string[]>>
  getAvatarModifiers: () => Promise<AvatarModifierState[]>
  getPermissionRequestStream: () => Promise<AsyncIterable<PermissionRequestRaw>>
  setSinglePermission: (body: SetSinglePermission) => void
  /** Scene requests to open the item purchase confirmation. Optional: absent on runtimes whose
   *  SystemApi predates it. */
  getItemPurchaseRequestStream?: () => Promise<AsyncIterable<ItemPurchaseRequest>>
  setItemPurchaseState?: (body: SetItemPurchaseState) => void
  /** Scene requests to open the Shop on a section. Optional: absent on runtimes whose SystemApi
   *  predates it, which also do not know the Shop as a menu page (see the uiFocus relay). */
  getShopRequestStream?: () => Promise<AsyncIterable<ShopRequest>>
  setShopRequestRefused?: (body: SetShopRequestRefused) => void
  /** Password prompts for a world being entered (and their withdrawal). Optional: absent on
   *  runtimes whose SystemApi predates it. */
  getWorldAccessStream?: () => Promise<AsyncIterable<WorldAccessEvent>>
  /** The signed-in wallet's platform ban: now, then again on every change. Optional: absent on
   *  runtimes whose SystemApi predates it. */
  getPlatformBanStream?: () => Promise<AsyncIterable<PlatformBanNotice>>
  /** Checks the platform ban now; resolves with what is known once that check ends. Optional:
   *  absent on runtimes whose SystemApi predates it. */
  checkPlatformBan?: () => Promise<PlatformBanNotice>
  /** The local user's scene or world ban for the current scene: now, then again on every change.
   *  Optional: absent on runtimes whose SystemApi predates it. */
  getSceneBanStream?: () => Promise<AsyncIterable<SceneBanNotice>>
  /** Answer a password prompt; `password: null` = the player gave up. */
  setWorldPassword?: (body: { password: string | null }) => void
  setPermanentPermission: (body: SetPermanentPermissionBody) => void
  getPermissionUsedStream: () => Promise<AsyncIterable<PermissionUsedRaw>>
  /** The stored rules at one level: `value` is the scene hash (Scene) or realm url (Realm). */
  getPermanentPermissions: (body: { level: 'Scene' | 'Realm' | 'Global'; value?: string }) => Promise<PermanentPermissionItem[]>
  /** The portables the player can see and stop, tagged by kind: the whole list on subscribe and on
   *  every change (never the HUD's own scene or a startup portable). */
  getPortablesStream: () => Promise<AsyncIterable<PortableInfo[]>>
  /** The map pins of portable experiences: the whole list on subscribe and on every change. */
  getMapPinsStream: () => Promise<AsyncIterable<MapPinInfo[]>>
  /** Live scenes, for resolving a permission request's scene name (hash → title) and the current
   *  scene to reload — `/reload` uses `parcels`/`isSuper` to target the scene the player stands in,
   *  never the bridge. */
  liveSceneInfo: () => Promise<LiveSceneInfo[]>
  /** The current realm's satellite map tiles (`configurations.map.satelliteView` in its
   *  `/about`), null or undefined when it advertises none — only Genesis City realms do. */
  getSatelliteView: () => Promise<SatelliteView | null | undefined>
  /** One deep-zoom satellite detail tile, decoded by the engine from its Basis KTX2 file: base64
   *  JPEG bytes (no `data:` prefix). `path` is relative to the tile source. Rejects on failure;
   *  absent in builds without tile decoding. */
  getSatelliteTile?: (path: string) => Promise<string>
  setAvatar: (data: SetAvatarData) => Promise<number>
  /** Signs and deploys the player's catalyst `outfits` entity; rejects for a guest, when `address`
   *  is not the signed-in account, or when the catalyst refuses it. */
  deployOutfits: (address: string, outfits: OutfitsData) => Promise<void>
  /** Any user's full deployed profile as the engine holds it (own, nearby and remote players,
   *  guests included), resolved through its profile cache and fetch cascade. Rejects once the
   *  engine has concluded the address can't be resolved. */
  getUserProfile: (address: string) => Promise<SerializedProfile>
  /** The compact profiles (name, claimed-name flag, name colour, face) of a list of addresses in
   *  one call, through the engine's profile cache: what a list row shows. In request order; an
   *  address the engine can't resolve is left out. At most 200 addresses; more rejects. */
  getCompactProfiles: (addresses: string[]) => Promise<CompactProfile[]>
  kernelFetch: (req: KernelFetchRequest) => Promise<KernelFetchResponse>
  /** Each service's base url by its web param, as the engine resolves it: the service's
   *  override, else its composition from the base domain. */
  getServiceUrls: () => Promise<Record<string, string>>
  /** The official wallets the nametags mark (lowercase `0x` addresses). Older engines lack it. */
  getOfficialWallets?: () => Promise<string[]>
  /** The named feature flags after the `ff` overrides, in the order asked; a name the engine
   *  doesn't read is off. Resolves once the engine has read its flags. Older engines lack it. */
  getFeatureFlags?: (names: string[]) => Promise<FeatureFlag[]>
  getRealmProvider: () => Promise<string>
  getPreviousLogin: () => Promise<{ userId: string | null }>
  loginPrevious: () => Promise<{ success: boolean; error: string }>
  /** Remote-wallet fresh sign-in: the engine opens the auth site in the external browser.
   *  `code` resolves with the verification code to display (null = none issued); `success`
   *  resolves on approval and rejects on failure/cancel. */
  loginNew: () => { code: Promise<string | null>; success: Promise<void> }
  loginGuest: () => void
  loginCancel: () => void
  logout: () => void
  social: SocialApi
  /** Optional: absent on runtimes whose SystemApi predates voice chat. */
  voiceChat?: VoiceChatApi
}

const globalRequire = (globalThis as { require?: (module: string) => unknown }).require

// Fallback when there is no engine API (e.g. outside the super-user sandbox): calls reject
// rather than silently no-op. Typed via an identifier so it isn't an object-literal assertion.
const NO_API: Partial<BevyApiInterface> = {}

function load(): BevyApiInterface {
  try {
    if (globalRequire != null) return globalRequire('~system/BevyExplorerApi') as BevyApiInterface
  } catch (e) {
    console.error('[bevy-api] BevyExplorerApi not found', e)
  }
  return NO_API as BevyApiInterface
}

export const BevyApi: BevyApiInterface = load()
