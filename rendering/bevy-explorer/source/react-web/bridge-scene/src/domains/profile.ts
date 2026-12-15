// Profile: the local player's profile card + any user's passport (View Profile).
//   from: @dcl/sdk getPlayer() (address/name/isGuest)
//       + the ENGINE's profile cache: BevyApi.getUserProfile (the full deployed profile — face +
//         body snapshots, name, links, about-me) and BevyApi.getCompactProfiles (display
//         identity for a list)
//       + catalyst lambda  GET /lambdas/users/:id/names  (owned NFT names)
//       + badges service   GET <badges>/users/:id/badges
//       + camera-reel       GET <cameraReel>/api/users/:id/images
import { getPlayer } from '@dcl/sdk/players'
import { catalystBase, getJson, serviceBase } from '../http'
import { resolveEquippedSet, resolveWearables } from './wearables'
import { resolveEquippedEmotes } from './emotes'
import { equippedSlots } from './emoteSlots'
import { officialWallets } from './gallery'
import type { Badge, BadgeTextures3d, Profile, ProfileInfo, SaveProfileRequest } from '@explorer-core/engine/protocol'
import type { SetAvatarData } from '@explorer-core/engine/generated'
import type { AvatarLook } from '@explorer-core/engine/avatarEquip'
// Not via the generated barrel: it only re-exports the top-level files, not serde_json/.
import type { JsonValue } from '@explorer-core/engine/generated/serde_json/JsonValue'
import { BevyApi } from '../bevy-api'
import { relay } from '../system-helpers'
import { identity } from '../identity'
import type { Ctx } from '../bridge'

/** A deployed profile as the engine holds it (`common::profile::SerializedProfile`, serde JSON).
 *  Only the keys the passport reads are typed here; anything else rides along untyped. */
export type SerializedProfile = {
  ethAddress?: string
  version?: number
  name?: string
  hasClaimedName?: boolean
  /** Profile-set custom name colour (claimed names only), 0–1 floats. */
  nameColor?: { r: number; g: number; b: number }
  description?: string
  links?: Array<{ title: string; url: string }>
  // --- about-me fields. The renderer doesn't model these, so they ride the profile as free-form
  // extra keys (SerializedProfile::extra_fields) and reach us flattened onto the avatar. Names are
  // the ones unity-explorer and the old system scene write — matching them is what makes a profile
  // edited in either client read back correctly in the other.
  country?: string
  language?: string
  gender?: string
  pronouns?: string
  relationshipStatus?: string
  sexualOrientation?: string
  employmentStatus?: string
  profession?: string
  hobbies?: string
  realName?: string
  /** Epoch SECONDS, not the ISO string the passport shows. unity-explorer writes this key;
   *  @dcl/schemas declares the all-lowercase `birthdate` instead, and the entity allows additional
   *  properties, so both can exist — but unity is what actually writes profiles, so its spelling is
   *  the one that counts. `birthdate` is read too, to pick up anything an earlier build of this
   *  HUD wrote. */
  birthDate?: number
  birthdate?: number
  avatar?: {
    snapshots?: { face256?: string; body?: string }
    /** What the avatar is drawn from (`common::profile::AvatarWireFormat`). */
    bodyShape?: string
    eyes?: { color?: { r: number; g: number; b: number } }
    hair?: { color?: { r: number; g: number; b: number } }
    skin?: { color?: { r: number; g: number; b: number } }
    forceRender?: string[]
    /** Deployed equipped-wearables urns — resolved into the passport's Equipped Wearables section. */
    wearables?: string[]
    /** Deployed equipped-emotes wheel slots — resolved into the passport's Equipped Emotes section. */
    emotes?: Array<{ slot: number; urn: string }>
  }
}

/** Addresses are always lowercased — the same wallet reaches us in either case, and the engine
 *  matches its cache on the lowercase form. */
export const profileKey = (address: string): string => address.toLowerCase()

/** A user's deployed profile as the ENGINE holds it — the same cache and fetch cascade (catalyst,
 *  then peers) that nametags read, so a guest resolves too (their profile only exists on the
 *  wire), and a save made through `setAvatar` is visible on the next read without a cache of our
 *  own to keep in step. `undefined` when the engine can't resolve the address. */
export async function fetchProfile(address: string): Promise<SerializedProfile | undefined> {
  return await BevyApi.getUserProfile(profileKey(address)).catch(() => undefined)
}

/** What a list row needs to show a person: their name, face, claimed-name seal, and the colour
 *  they chose for a claimed name. */
export type ProfileIdentity = { name: string; picture?: string; hasClaimedName: boolean; nameColor?: { r: number; g: number; b: number } }

/** A profile's compact tier as the engine returns it (`common::profile::CompactProfile`). */
export type CompactProfile = {
  pointer: string
  name: string
  hasClaimedName: boolean
  /** The claimed name's colour, 0–1 floats, when one is set. */
  nameColor: { r: number; g: number; b: number } | null
  /** The face snapshot's url; empty when the profile has none. */
  thumbnailUrl: string
}

/** The most addresses one `getCompactProfiles` call takes (the engine rejects more). */
const MAX_IDENTITIES = 200

/**
 * Resolve display identity for a list of addresses through the ENGINE's profile cache —
 * the one the nametags, chat and passport UI already read — in one call: the engine asks the
 * catalyst for the compact profiles of every address it doesn't already hold, in batches, and
 * anyone already on screen costs nothing. Returns a lookup that always answers: an address
 * with no (or an unresolvable) profile falls back to its shortened form, as does every address
 * past the first `MAX_IDENTITIES`.
 */
export async function fetchIdentities(addresses: string[]): Promise<(address: string) => ProfileIdentity> {
  const unique = [...new Set(addresses.filter((a) => a !== '').map(profileKey))]
  if (unique.length > MAX_IDENTITIES) console.error(`[profile] ${unique.length} addresses asked for, resolving the first ${MAX_IDENTITIES}`)
  const found = await BevyApi.getCompactProfiles(unique.slice(0, MAX_IDENTITIES)).catch((): CompactProfile[] => [])
  const resolved = new Map(found.map((profile) => [profileKey(profile.pointer), profile]))
  return (address) => identityOf(resolved.get(profileKey(address)), address)
}

function identityOf(data: CompactProfile | undefined, address: string): ProfileIdentity {
  return {
    name: data != null && data.name !== '' ? data.name : shortAddress(address),
    picture: httpOrUndef(data?.thumbnailUrl),
    hasClaimedName: data?.hasClaimedName ?? false,
    ...(data?.nameColor != null ? { nameColor: { r: data.nameColor.r, g: data.nameColor.g, b: data.nameColor.b } } : {})
  }
}

const shortAddress = (a: string): string => (a.length > 12 ? `${a.slice(0, 6)}…${a.slice(-4)}` : a)

export const httpOrUndef = (s?: string | null): string | undefined => (typeof s === 'string' && s.startsWith('http') ? s : undefined)

/** The profile stores a non-claimed name bare; every explorer shows it with four hex digits of
 *  the address appended (the engine builds nametags the same way — `crates/avatar`), so the
 *  passport must too, or a name saved here would read back without the tag the world shows. */
const withAddressTag = (name: string, address: string, claimed: boolean): string =>
  claimed || name.includes('#') ? name : `${name}#${address.slice(-4)}`

/** What a profile's avatar wears, as the passport's avatar is drawn from it; none without a body shape. */
export function lookOf(av: SerializedProfile | undefined): AvatarLook | undefined {
  const avatar = av?.avatar
  if (avatar?.bodyShape == null || avatar.bodyShape === '') return undefined
  return {
    bodyShape: avatar.bodyShape,
    eyes: avatar.eyes?.color ?? null,
    hair: avatar.hair?.color ?? null,
    skin: avatar.skin?.color ?? null,
    wearables: avatar.wearables ?? [],
    emotes: (avatar.emotes ?? []).map(({ urn }) => urn),
    forceRender: avatar.forceRender ?? []
  }
}

function toProfile(av: SerializedProfile | undefined, address: string, isGuest: boolean, fallbackName: string): Profile {
  const snaps = av?.avatar?.snapshots
  const claimed = av?.hasClaimedName ?? !fallbackName.includes('#')
  return {
    address,
    name: withAddressTag(av?.name != null && av.name !== '' ? av.name : fallbackName, address, claimed),
    picture: httpOrUndef(snaps?.face256),
    bodyImage: httpOrUndef(snaps?.body),
    look: lookOf(av),
    hasClaimedName: claimed,
    nameColor: claimed ? av?.nameColor : undefined,
    isGuest,
    version: av?.version,
    description: av?.description != null && av.description !== '' ? av.description : undefined,
    links: av?.links ?? undefined,
    info: toInfo(av)
  }
}

// --- about-me fields ------------------------------------------------------------
// The wire (`ProfileInfo`) names the fields as the passport labels them; the profile stores them
// under the names unity-explorer chose. One table drives both directions so a rename can't leave
// the read and the write disagreeing — which would look like an edit that silently didn't save.
const INFO_KEYS = {
  country: 'country',
  language: 'language',
  gender: 'gender',
  pronouns: 'pronouns',
  relationship: 'relationshipStatus',
  sexualOrientation: 'sexualOrientation',
  employment: 'employmentStatus',
  profession: 'profession',
  hobby: 'hobbies',
  realName: 'realName'
} as const satisfies Partial<Record<keyof ProfileInfo, keyof SerializedProfile>>

/** Epoch seconds (how the profile stores a birthdate) → the `YYYY-MM-DD` the passport edits.
 *  UTC on both sides: a birthday is a date, and shifting it by the viewer's timezone would let a
 *  profile read back a day out from the one that was saved. */
const toIsoDate = (seconds: number | undefined): string | undefined => {
  if (typeof seconds !== 'number' || !Number.isFinite(seconds) || seconds === 0) return undefined
  const date = new Date(seconds * 1000)
  // A profile is user-supplied data: an out-of-range timestamp makes toISOString THROW rather than
  // return anything, so the date has to be checked before it's formatted.
  if (Number.isNaN(date.getTime())) return undefined
  return date.toISOString().slice(0, 10)
}

const fromIsoDate = (iso: string | undefined): number | undefined => {
  if (iso == null || iso === '') return undefined
  const ms = Date.parse(`${iso}T00:00:00Z`)
  return Number.isNaN(ms) ? undefined : Math.floor(ms / 1000)
}

/** `undefined` when the profile carries no about-me fields at all, so the passport can tell an
 *  empty section from a missing one. */
function toInfo(av: SerializedProfile | undefined): ProfileInfo | undefined {
  if (av == null) return undefined
  const info: ProfileInfo = {}
  for (const [wireKey, profileKey] of Object.entries(INFO_KEYS) as Array<[keyof ProfileInfo, keyof SerializedProfile]>) {
    const value = av[profileKey]
    if (typeof value === 'string' && value !== '') info[wireKey] = value
  }
  const birthdate = toIsoDate(av.birthDate ?? av.birthdate)
  if (birthdate != null) info.birthdate = birthdate
  return Object.keys(info).length > 0 ? info : undefined
}

// --- badges --------------------------------------------------------------------
type BadgeAssets = { '2d'?: Partial<Record<string, string>>; '3d'?: Partial<Record<string, string>> }
type ApiBadge = {
  id: string
  name: string
  description?: string
  category?: string
  isTier?: boolean
  assets?: BadgeAssets
  /** Unix millis as a string; null until complete (the top tier, for tiered badges). */
  completedAt?: string | null
  progress?: {
    stepsDone?: number
    nextStepsTarget?: number | null
    totalStepsTarget?: number
    achievedTiers?: Array<{ tierId: string; completedAt?: number | string | null }>
    lastCompletedTierName?: string | null
    lastCompletedTierImage?: string | null
    /** Unix millis (a number, unlike `completedAt`). */
    lastCompletedTierAt?: number | string | null
  }
}
type BadgesResponse = { data?: { achieved?: ApiBadge[]; notAchieved?: ApiBadge[] } }
type ApiTier = { tierId: string; tierName: string; description?: string; assets?: BadgeAssets }
type TiersResponse = { data?: { tiers?: ApiTier[] } }

function millis(raw: number | string | null | undefined): number | undefined {
  const ms = raw == null ? NaN : Number(raw)
  return Number.isFinite(ms) && ms > 0 ? ms : undefined
}

// A badge's tier definitions never change, so one fetch per badge id serves every passport.
const tierCache = new Map<string, Promise<ApiTier[] | undefined>>()
async function fetchTiers(badgeId: string): Promise<ApiTier[] | undefined> {
  let tiers = tierCache.get(badgeId)
  if (tiers == null) {
    tiers = serviceBase('badges')
      .then(async (badges) => await getJson<TiersResponse>(`${badges}/badges/${badgeId}/tiers`))
      .then((r) => r?.data?.tiers)
    tiers.catch(() => tierCache.delete(badgeId))
    tierCache.set(badgeId, tiers)
  }
  return await tiers
}

// The 3D picture needs all three textures; the service spells the first `basecolor`.
function textures3d(assets: BadgeAssets | undefined): BadgeTextures3d | undefined {
  const t = assets?.['3d']
  const baseColor = httpOrUndef(t?.basecolor ?? t?.baseColor)
  const normal = httpOrUndef(t?.normal)
  const hrm = httpOrUndef(t?.hrm)
  return baseColor != null && normal != null && hrm != null ? { baseColor, normal, hrm } : undefined
}

function toBadge(b: ApiBadge, locked: boolean): Badge {
  const p = b.progress
  const done = p?.stepsDone ?? 0
  const progress =
    b.completedAt != null
      ? undefined
      : b.isTier && p?.nextStepsTarget != null
        ? { done, target: p.nextStepsTarget }
        : !b.isTier && p?.totalStepsTarget != null && p.totalStepsTarget > 1
          ? { done, target: p.totalStepsTarget }
          : undefined
  return {
    id: b.id,
    name: b.name,
    description: b.description,
    category: b.category?.trim() || undefined,
    tier: p?.lastCompletedTierName ?? undefined,
    image: httpOrUndef(p?.lastCompletedTierImage) ?? httpOrUndef(b.assets?.['2d']?.normal),
    textures3d: b.isTier ? undefined : textures3d(b.assets),
    // Unity shows the latest tier's date where there is one, else the badge's own.
    unlockedAt: millis(p?.lastCompletedTierAt ?? b.completedAt),
    locked: locked || undefined,
    progress,
    tiersPending: b.isTier === true || undefined
  }
}

async function withTiers(badge: Badge, b: ApiBadge): Promise<Badge> {
  const tierDefs = b.isTier ? await fetchTiers(b.id).catch(() => undefined) : undefined
  // Settled either way: a badge whose tiers failed shows what it has.
  const settled: Badge = { ...badge, tiersPending: undefined }
  if (tierDefs == null) return settled
  const reached = new Map((b.progress?.achievedTiers ?? []).map((t) => [t.tierId, millis(t.completedAt)]))
  const tiers = tierDefs.map((t) => ({
    id: t.tierId,
    name: t.tierName,
    description: t.description ?? '',
    image: httpOrUndef(t.assets?.['2d']?.normal),
    textures3d: textures3d(t.assets),
    unlockedAt: reached.get(t.tierId)
  }))
  return { ...settled, tiers }
}

type BadgesFetch = {
  /** The list, from one request. */
  badges: Badge[]
  /** Whether any of them is tiered, i.e. whether `withTiers` has anything to fetch. */
  tiered: boolean
  /** The same list with each tiered badge's tiers filled in: one more request per tiered badge
   *  (cached per badge id), so it is awaited separately and never holds the passport up. */
  withTiers: () => Promise<Badge[]>
}

// `includeLocked` (your own passport) adds the badges not earned yet; the service only lists them
// on request, and unity-explorer only asks for its own user.
async function fetchBadges(address: string, includeLocked: boolean): Promise<BadgesFetch | undefined> {
  const r = await serviceBase('badges')
    .then(async (badges) => await getJson<BadgesResponse>(`${badges}/users/${address}/badges?includeNotAchieved=${includeLocked}`))
    .catch(() => undefined)
  const achieved = r?.data?.achieved
  if (achieved == null) return undefined
  // The service's order, its badge catalogue, is the order of a category's cards: the earned ones, then
  // the locked. A reader that wants the latest ones sorts them itself.
  const unlocked = achieved.map((b): [Badge, ApiBadge] => [toBadge(b, false), b])
  const all = [...unlocked, ...(r?.data?.notAchieved ?? []).map((b): [Badge, ApiBadge] => [toBadge(b, true), b])]
  return {
    badges: all.map(([badge]) => badge),
    tiered: all.some(([, b]) => b.isTier === true),
    withTiers: async () => await Promise.all(all.map(async ([badge, b]) => await withTiers(badge, b)))
  }
}

// --- claimed names -------------------------------------------------------------
// The NFT names this wallet owns. Only one of them can be worn without the `#1234` suffix, so the
// picker offers exactly these; anything else is an unclaimed name.
type NamesResponse = { elements?: Array<{ name?: string }> }

// Keyed by account: a lookup that settles after a sign-in change must not answer for the new one.
let ownedNames: { address: string; names: string[] } | undefined
identity.onChange(() => {
  ownedNames = undefined
})
/** The names `address` owns now, or undefined when the lookup failed. */
export async function readOwnedNames(address: string): Promise<string[] | undefined> {
  const base = await catalystBase()
  const r = await getJson<NamesResponse>(`${base}/lambdas/users/${address}/names`).catch(() => undefined)
  if (r == null) return undefined
  const names = (r.elements ?? []).map((e) => e.name).filter((n): n is string => typeof n === 'string' && n !== '')
  ownedNames = { address: address.toLowerCase(), names }
  return names
}
/** This session's list for `address`, else a fresh one, or undefined when the lookup failed. */
async function knownOwnedNames(address: string): Promise<string[] | undefined> {
  if (ownedNames?.address === address.toLowerCase()) return ownedNames.names
  return await readOwnedNames(address)
}
/** As `knownOwnedNames`, with a failed lookup as [] (not kept). */
export async function fetchOwnedNames(address: string): Promise<string[]> {
  return (await knownOwnedNames(address)) ?? []
}

/**
 * A save turns the passport's edits into the profile keys the deployed profile actually holds.
 * Everything here is a PARTIAL update — the engine merges `profileExtras` per key and treats an
 * empty `bodyShapeUrn`/absent colors as "unchanged" — so we send only what the user edited and
 * never have to restate (and risk clobbering) the rest of their profile. Clearing a field sends
 * `null`, which removes the key outright rather than leaving an empty string behind.
 */
function toProfileExtras(msg: SaveProfileRequest): Record<string, JsonValue> {
  const extras: Record<string, JsonValue> = {}
  const set = (key: string, value: string | number | undefined): void => {
    extras[key] = value == null || value === '' ? null : value
  }
  // `description` is REQUIRED by the profile schema (@dcl/schemas Avatar), so clearing it means
  // sending an empty string: a null here removes the key, and the catalyst rejects the deploy with
  // "failed to deploy to server." Every other field below is nullable/optional, so for those a
  // null — which the engine applies by removing the key — is the right way to clear.
  if (msg.description !== undefined) extras.description = msg.description.trim()
  if (msg.links !== undefined) {
    const links = msg.links.filter((l) => l.url !== '')
    extras.links = links.length > 0 ? links : null
  }
  const info = msg.infoPatch ?? msg.info
  if (info !== undefined) {
    for (const [wireKey, profileKey] of Object.entries(INFO_KEYS) as Array<[keyof ProfileInfo, string]>) {
      if (msg.infoPatch === undefined || info[wireKey] !== undefined) set(profileKey, info[wireKey]?.trim())
    }
    if (msg.infoPatch === undefined || info.birthdate !== undefined) {
      set('birthDate', fromIsoDate(info.birthdate))
      extras.birthdate = null // Also clear the legacy spelling when editing the birthday.
    }
  }
  return extras
}

export function registerProfile(ctx: Ctx): void {
  ctx.on('getOwnedNames', async () => {
    const player = getPlayer()
    const names = player == null ? [] : await knownOwnedNames(player.userId).catch(() => undefined)
    ctx.send(names != null ? { kind: 'ownedNames', names } : { kind: 'ownedNames', names: [], failed: true })
  })

  ctx.on('saveProfile', async (msg) => {
    const accountChanged = (): void => ctx.send({
      kind: 'profileSaved', requestId: msg.requestId, ok: false, accountChanged: true, error: 'The active account changed.'
    })
    const player = getPlayer()
    if (player == null) {
      if (msg.address !== undefined) return accountChanged()
      ctx.send({ kind: 'profileSaved', requestId: msg.requestId, ok: false, error: 'Not signed in yet.' })
      return
    }

    if (msg.address !== undefined && profileKey(msg.address) !== profileKey(player.userId)) {
      return accountChanged()
    }
    // the account can change while this waits; the edit and its answers belong to this one only
    const isCurrent = identity.session(() => getPlayer()?.userId ?? null)
    const data: SetAvatarData = {}
    if (msg.name) {
      const owned = await fetchOwnedNames(player.userId).catch(() => [])
      if (!isCurrent()) return accountChanged()
      // An empty bodyShapeUrn and null colors mean "leave the avatar alone" — the name is the only
      // thing this edit touches, and the Backpack owns the rest.
      data.base = { skinColor: null, eyesColor: null, hairColor: null, bodyShapeUrn: '', name: msg.name, talking: null }
      data.hasClaimedName = owned.some((n) => n.toLowerCase() === msg.name?.toLowerCase())
    }
    const extras = toProfileExtras(msg)
    if (Object.keys(extras).length > 0) data.profileExtras = extras
    if (msg.nameColor !== undefined) data.nameColor = { ...msg.nameColor, clear: false }
    if (data.base == null && data.profileExtras == null && data.nameColor == null) {
      ctx.send({ kind: 'profileSaved', requestId: msg.requestId, ok: true })
      return
    }

    try {
      await BevyApi.setAvatar(data)
    } catch (e) {
      if (!isCurrent() || (e != null && typeof e === 'object' && 'accountChanged' in e && e.accountChanged === true)) return accountChanged()
      console.error('[profile] save failed', e)
      const snapshot = e != null && typeof e === 'object' && 'profile' in e ? e.profile : undefined
      const matchesOwner = (profile: unknown): profile is SerializedProfile =>
        profile != null && typeof profile === 'object' && 'ethAddress' in profile &&
        typeof profile.ethAddress === 'string' && profileKey(profile.ethAddress) === profileKey(player.userId)
      const committed = snapshot === null || matchesOwner(snapshot) ? snapshot : await fetchProfile(player.userId)
      if (!isCurrent()) return accountChanged()
      ctx.send({
        kind: 'profileSaved', requestId: msg.requestId, ok: false, error: e instanceof Error ? e.message : String(e),
        profile: committed && toProfile(committed, player.userId, player.isGuest, player.name)
      })
      return
    }

    if (!isCurrent()) return accountChanged()
    const av = await fetchProfile(player.userId)
    if (!isCurrent()) return accountChanged()
    ctx.send({
      kind: 'profileSaved', requestId: msg.requestId, ok: true, profile: av && toProfile(av, player.userId, player.isGuest, player.name)
    })
  })

  // The page marks its world-entry profile fetch done as soon as it ASKS, so an answer of `null`
  // costs it the profile for the whole session. `getPlayer()` is the scene's view of the player
  // CRDT, which lags world entry by a good few hundred frames, so a request that arrives in that
  // window is held rather than answered — the page only ever hears a profile it can use.
  const playerAddress = (): string | null => getPlayer()?.userId ?? null
  let wanted: (() => boolean) | undefined
  // A read invalidated by logout can serve a different player. Reading the same wallet again
  // requires an explicit request from its new login, because the scene can still see it on logout.
  let retryAfter: string | undefined
  let inFlight = false
  const answerProfile = async (): Promise<void> => {
    const player = getPlayer()
    if (player == null || inFlight) return
    if (!wanted?.() && (retryAfter === undefined || retryAfter === profileKey(player.userId))) return
    wanted = undefined
    retryAfter = undefined
    inFlight = true
    try {
      const isCurrent = identity.session(playerAddress)
      const av = await fetchProfile(player.userId)
      if (isCurrent()) ctx.send({ kind: 'profile', profile: toProfile(av, player.userId, player.isGuest, player.name) })
      else retryAfter = profileKey(player.userId)
    } finally {
      inFlight = false
    }
  }
  ctx.on('getProfile', () => {
    wanted = identity.session(playerAddress)
    return answerProfile()
  })
  ctx.push(() => {
    if (wanted || retryAfter !== undefined) void answerProfile()
  })

  // The engine tells us when any profile it holds moves to a new version; the page decides what
  // it is still showing and re-reads only that.
  relay('profile', async () => await BevyApi.getProfileChangedStream(), (ev) => {
    ctx.send({ kind: 'profileChanged', address: ev.address, version: ev.version })
  })

  // A user's profile by address: the engine's copy alone for a name and a face (chat lines, the
  // profile card), plus badges + equipped items when the passport asks (`extras`).
  ctx.on('getUserProfile', async (msg) => {
    const reply = (profile: Profile | null): void => {
      ctx.send({ kind: 'userProfile', address: msg.address, requestId: msg.requestId, profile })
    }
    if (msg.extras !== true) {
      const av = await fetchProfile(msg.address)
      reply(av == null ? null : toProfile(av, msg.address, false, av.name ?? msg.address))
      return
    }
    const me = getPlayer()
    const isSelf = me != null && me.userId.toLowerCase() === msg.address.toLowerCase()
    const [av, badges, official] = await Promise.all([
      fetchProfile(msg.address),
      fetchBadges(msg.address, isSelf).catch(() => undefined),
      officialWallets()
    ])
    if (av == null && badges == null) {
      reply(null)
      return
    }
    const wearableUrns = av?.avatar?.wearables ?? []
    // A fresh player's empty wheel shows the base emotes. Use the committed slots even while
    // the live avatar previews an equipment change.
    const slots = av?.avatar?.emotes ?? []
    const emoteEntries = isSelf && !slots.some(({ urn }) => urn !== '')
      ? equippedSlots([]).map((urn, slot) => ({ slot, urn }))
      : slots
    const [equippedWearables, equippedEmotes] = await Promise.all([
      // Only our OWN urns go through resolveEquippedSet (it indexes tokens for the equip handler);
      // shopUrls because the passport is the only surface that renders a SHOP action.
      (isSelf ? resolveEquippedSet : resolveWearables)(wearableUrns, { shopUrls: true, dropFailed: true }).catch(() => undefined),
      resolveEquippedEmotes(emoteEntries).catch(() => undefined)
    ])
    const profile: Profile = {
      ...toProfile(av, msg.address, false, av?.name ?? msg.address),
      official: official.has(msg.address.toLowerCase()),
      badges: badges?.badges,
      equippedWearables,
      equippedEmotes
    }
    reply(profile)
    // The tiers arrive in a second copy of the same profile, so the passport shows its badges at
    // once and the tier rows (and NEXT TIER names) fill in when they land.
    if (badges?.tiered === true) {
      reply({ ...profile, badges: await badges.withTiers() })
    }
  })
}
