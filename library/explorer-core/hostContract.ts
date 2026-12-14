// What each HUD host supplies through the `@hud-host` alias: the behaviours that differ between the
// Explorer's own HUD (rendering/bevy-explorer/source/react-web) and the Sites /play host. Each host
// maps `@hud-host` to a module implementing this contract (react-web/src/host.ts,
// apps/bevy-explorer/src/play/host.ts), so the shared HUD code stays one copy.
import type { LoginDriver } from './engine/driver'
import type { LaunchOptions } from './lib/webParams'
import type { PendingRealmTrust } from './lib/trustedRealm'

/** A parameter an entry url may carry, as the entry-params dialog lists it. */
export interface AcceptedParam {
  name: string
  doc: string
  /** who consumes it: the engine (via the table) or this page */
  reader: 'engine' | 'page'
}

/** How this page boots, read from its entry url. */
export interface BootMode {
  /** explicit ?systemScene= override; null = the default bridge scene drives */
  systemScene: string | null
  /** render only the engine — no HUD chrome, no sign-in/loading overlays */
  hideHud: boolean
  /** skip the sign-in screen: auto guest-login, no React login at all (the ui scene owns it), or the
   *  host's unattended run (`unattendedRun`) */
  autoLogin: 'guest' | 'scene-owned' | 'unattended' | null
}

/** A run with no one at the page (react-web's benchmark autopilot): the session skips every step a
 *  person takes and leaves its sign-in, and that sign-in's failure, to the run. */
export interface UnattendedRun {
  /** Where the run goes, with no pre-flight: an unreachable realm fails in the engine. */
  destination: { kind: 'parcel'; x: number; y: number }
  /** Sign in with the run's own identity. */
  login(driver: LoginDriver): Promise<void>
  /** The sign-in failed: the run ends, and nothing returns to a sign-in screen. */
  loginFailed(driver: LoginDriver, reason: string): void
}

/** A parameter of the entry url that points the session at infrastructure the page does not trust
 *  (each host's lib/launchGate.ts decides which). */
export interface UntrustedParam {
  name: string
  value: string
  /** what the param would let the link do — the gate's copy */
  warning: string
  /** Whether the gate may offer to stop asking about this exact value (lib/launchAllowed.ts). Not
   *  for a row with no value of its own, which remembering would cover whole, nor for a value the
   *  Explorer ignores, which continuing allows nothing of, nor for the interface scene, which
   *  takes the session over. The store adds its own rule for cleartext addresses. */
  canRemember?: boolean
}

/** How this host launches the web engine in its page. */
export interface EngineLaunch {
  /** The engine's launch options (src/web_options.rs, keyed by the web param table). */
  options: LaunchOptions
  /** Where the engine's pkg/ files are fetched from. */
  engineDir: string
  /** Page switches the host hands boot.js besides the launch options, set before it loads. */
  pageSwitches?(): void
}

/** A place to tip: a Genesis City parcel (any of the place's), or a World by its name, with the parcel of the scene when one is known. */
export type DonatePlace = { parcel: { x: number; y: number } } | { world: string; parcel?: { x: number; y: number } }

/** Tipping a place's creator in MANA, where the host's page holds a wallet that can sign (Sites /play). */
export interface HostDonations {
  /** Whether this session may tip here at all (the feature on, a web3 wallet sign-in); false on any failure. */
  available(): Promise<boolean>
  /** Whether `place`'s scene names a creator to tip, other than the player; false on any failure. */
  tippable(place: DonatePlace): Promise<boolean>
  /** Opens the host's Donate panel for `place`; the host resolves the creator and takes the amount itself. */
  open(place: DonatePlace, input?: 'pointer' | 'keyboard'): Promise<void>
  /** Calls `fn` each time a tip is sent; returns the unsubscribe. */
  onSent(fn: () => void): () => void
}

/** One token to gift: the HUD names it and its recipient; the host checks both, reads the recipient's profile itself
 *  and signs the transfer. */
export interface GiftRequest {
  /** The recipient's address. */
  recipient: string
  /** The token's full urn (the item urn and its token id). */
  urn: string
  tokenId: string
}

/** A token the host sent as a gift and the owned catalog may still list: hidden while its `transferredAt` is
 *  the one it had when it was sent. */
export interface PendingGift {
  urn: string
  /** Seconds since the epoch, as the owned catalog reported it when it was sent. */
  transferredAt: number
}

/**
 * How a transfer the player confirmed in the host moves on: `started` as they confirm it (again on each retry),
 * then `sent`, `failed`, or `cancelled` when they closed it before the wallet signed.
 */
export type GiftTransferState = 'started' | 'sent' | 'failed' | 'cancelled'

/** Sending a wearable or emote as a gift, where the host's page holds a wallet that can sign (Sites /play). */
export interface HostGifting {
  /** Whether this session may gift here at all (the feature on, a web3 or managed sign-in, not a guest); false
   *  on any failure. */
  available(): Promise<boolean>
  /** The tokens sent as gifts that may not have left the account yet. */
  pending(): Promise<PendingGift[]>
  /** Starts the host's transfer of the token, which shows its own progress, success and error. */
  open(gift: GiftRequest & { transferredAt: number }): Promise<void>
  /** Calls `fn` with each token the host sent; returns the unsubscribe. */
  onSent(fn: (gift: PendingGift) => void): () => void
  /** Calls `fn` with a token's urn as its transfer starts and as it ends; returns the unsubscribe. */
  onTransfer(fn: (urn: string, state: GiftTransferState) => void): () => void
}

/** The player's Credits balance, where the host's page can read it as the signed-in account (Sites /play). */
export interface HostCredits {
  /** The signed-in account's whole Credits; null where there is none to show (nobody signed in, a guest) and on any failure. */
  balance(): Promise<number | null>
  /** Calls `fn` when the balance may have changed; returns the unsubscribe. */
  onChange(fn: () => void): () => void
}

/** The player's Credits balance, where the host's page can read it as the signed-in account (Sites /play). */
export interface HostCredits {
  /** The signed-in account's whole Credits; null where there is none to show (nobody signed in, a guest) and on any failure. */
  balance(): Promise<number | null>
  /** Calls `fn` when the balance may have changed; returns the unsubscribe. */
  onChange(fn: () => void): () => void
  /** Whether this session can buy Credits in the host's own dialog; false on any failure. */
  canBuy(): Promise<boolean>
  /** Opens the host's Buy Credits dialog, which lists the packs, opens the payment page and watches the order. */
  buy(input?: 'pointer' | 'keyboard'): Promise<void>
}

export interface HudHost {
  /** The URL this host loads a profile image from: the native HUD routes profile images through its
   *  own proxy, the web hosts load them as given. */
  nativeProfileImage(raw: string | undefined): string | undefined
  /** A page of the Decentraland site (`/terms/`, `/marketplace`, ...) for the deployment this HUD
   *  runs against. */
  siteUrl(path: string): string
  /** A page that funds the in-world Shop's checkout (BUY CREDITS): the site whose node holds the balance the
   *  checkout reads, which may not be the deployment `siteUrl` follows. */
  checkoutSiteUrl(path: string): string
  /** Where the untrusted-link gate's Exit sends the player: an address no entry url can change, never
   *  one built from `?baseDomain=`. */
  exitUrl(): string
  /** Where this host's deployment serves the service named in the service table. */
  serviceUrl(name: string): string
  /** The selected deployment exposes the classic KTX2 map through the engine. */
  classicSatelliteMap: boolean
  /** The path to sign for a request to `url` through the entry url's gateway
   *  (`lib/gateway.ts` gatewaySignedPath); null signs the url's own path. */
  gatewaySignedPath(url: string): string | null
  /** The domain this HUD's deployment runs on. */
  BASE_DOMAIN: string
  /** The build the sign-in screens name in their corner (the commit the page was built from), or null
   *  when the build recorded none. */
  BUILD_VERSION: string | null
  /** The realm a session joins when the entry url names none. */
  DEFAULT_REALM: string
  /** Whether this page is the native (CEF) HUD. */
  isNativeHud(): boolean
  /** The directory the HUD's page is served from. */
  PAGE_DIR: string
  /** A public-dir asset of this host, resolved for runtime use. */
  publicUrl(path: string): string
  /** The entry parameters this host's page advertises. */
  acceptedEntryParams(): AcceptedParam[]
  /** The entry url's params that point at infrastructure this host does not trust, shown before
   *  anything boots. */
  untrustedLaunchParams(options: { native: boolean }): UntrustedParam[]
  /** The entry url's start-up realm, when it is not one this deployment or Decentraland runs as far
   *  as the page can tell without asking (lib/trustedRealm.ts): the gate's row for it and the
   *  catalyst server list's answer, which the gate waits for. Null when the realm raises no
   *  question. On native, only for a realm the engine held the world over. */
  untrustedLaunchRealm(options: { native: boolean }): PendingRealmTrust | null
  /** The entry url's params nothing reads, besides `hostParams` the page acts on. */
  unrecognisedEntryParams(q: URLSearchParams, hostParams?: string[]): string[]
  /** Params this host's page acts on beyond the shared ones (react-web's benchmark switches, where
   *  it honours them). */
  hostEntryParams(): string[]
  /** The realm the entry url asks for, or null. */
  entryRealm(q: URLSearchParams): string | null
  /** This deployment's own Shop page for a collection item, or null when the marketplace shows it. */
  ownShopItemUrl(contract: string, item: string): string | null
  /** Whether this host runs the in-world Shop page (otherwise the Shop opens the web Shop). */
  IN_WORLD_SHOP: boolean
  /** Whether this host's page can ask before the browser leaves it during a session (Settings offers
   *  the question only there). */
  CAN_ASK_BEFORE_LEAVING: boolean
  /** Donate, where this host can sign a tip; null where it can't (the Explorer's own HUD). */
  donations: HostDonations | null
  /** Gifting, where this host can sign a transfer; null where it can't (the Explorer's own HUD). */
  gifting: HostGifting | null
  /** The Credits balance, where this host can read it; null where it can't (the Explorer's own HUD). */
  credits: HostCredits | null
  /** The Sites build revision serving this page ('' when Sites reports none), or null where no Sites serves the HUD. */
  siteRevision(): string | null
  /** Whether the engine ended its own run (react-web's benchmark autopilot): the bridge scene went
   *  with it, so its silence is no fault. */
  engineExited(): boolean
  /** Set the bridge session id the engine forwards to the scene sandbox, before it boots; a no-op where the host has none. */
  seedBridgeSession(): void
  /** The web engine's launch for this entry url. */
  engineLaunch(params: URLSearchParams): EngineLaunch
  /** How this page boots. */
  bootMode(): BootMode
  /** This boot's unattended run, when it is one (`bootMode().autoLogin === 'unattended'`), else null. */
  unattendedRun(): UnattendedRun | null
}
