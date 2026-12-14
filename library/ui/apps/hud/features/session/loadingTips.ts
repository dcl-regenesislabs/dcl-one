// Loading-screen tips: which ones new and returning players see, and each tip's text, art and
// action pill. The `alfa-audience-loading-screen-tips` rollout flag can choose the tips for each
// audience; these lists are what shows when it lists none this client has.

import { flagJsonPayload } from '@explorer-core/engine/featureFlags'
import type { FeatureFlag } from '@explorer-core/engine/protocol'
import type { IconName } from '../../design'
import addFriends from '../../assets/loading-tips/add-friends.webp'
import earnBadges from '../../assets/loading-tips/earn-badges.webp'
import hangOutPlaza from '../../assets/loading-tips/hang-out-plaza.webp'
import liveNow from '../../assets/loading-tips/live-now.webp'
import makeMove from '../../assets/loading-tips/make-move.webp'
import sayHi from '../../assets/loading-tips/say-hi.webp'
import yourPeople from '../../assets/loading-tips/your-people.webp'
import addFriendIcon from '../../assets/loading/icon-add-friend.webp'
import favPlaceIcon from '../../assets/loading/icon-fav-place.webp'

/** Plain text, a highlighted word (a key: `binding` names the system action whose live key
 *  replaces it), or an inline icon. */
export type TipActionPart = string | { accent: string; binding?: string } | { icon: string }

export interface LoadingTip {
  key: string
  title: string
  body: string
  image: string
  action?: { icon?: IconName | { src: string }; iconSize?: number; parts: TipActionPart[] }
}

export const TIP_ROTATE_MS = 10_000
export const LOADING_TIPS_FLAG = 'alfa-audience-loading-screen-tips'
const TIPS_VARIANT = 'tips'

/** The tips the flag lists for each audience, by tip key. An audience it leaves out is empty. */
export interface LoadingTipAudiences {
  newUsers: string[]
  returningUsers: string[]
}

/** The flag's tips, read as the engine reads a payload (`FeatureFlags::payload`): the enabled
 *  `tips` variant with a JSON payload. Anything else, or a payload that isn't
 *  `{ newUsers?: { displayed?: string[] }, returningUsers?: … }`, lists none. As in unity-explorer,
 *  the payload is read whole: one malformed audience drops both. */
export function flaggedTips(flag: FeatureFlag | undefined): LoadingTipAudiences | null {
  const parsed = flagJsonPayload(flag, TIPS_VARIANT)
  if (!isRecord(parsed)) return null
  const newUsers = displayed(parsed.newUsers)
  const returningUsers = displayed(parsed.returningUsers)
  return newUsers == null || returningUsers == null ? null : { newUsers, returningUsers }
}

function isRecord(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v)
}

/** An audience's keys: [] when left out, null when malformed. */
function displayed(audience: unknown): string[] | null {
  if (audience == null) return []
  if (!isRecord(audience)) return null
  const keys = audience.displayed
  if (keys == null) return []
  return Array.isArray(keys) && keys.every((k) => typeof k === 'string') ? keys : null
}
const RETURNING_AFTER_LAUNCHES = 3

// `take_shot` is left out: it points at an in-world camera we don't have.
const CATALOG: Record<string, LoadingTip> = {
  say_hi: {
    key: 'say_hi',
    title: 'Say Hi!',
    body: 'Open the chatbox and start a conversation\nwith people nearby.',
    image: sayHi,
    action: { icon: 'chat', parts: ['Press ', { accent: 'Enter', binding: 'Chat' }, ' to chat'] }
  },
  live_now: {
    key: 'live_now',
    title: 'Live Now',
    body: 'Find events, games, parties, and meetups happening right now.',
    image: liveNow,
    action: { icon: 'events', parts: ['Open ', { accent: 'Events' }, ' to see what’s on'] }
  },
  add_friends: {
    key: 'add_friends',
    title: 'Add Friends',
    body: 'Met someone cool? Add them so you can find each other again.',
    image: addFriends,
    action: { icon: { src: addFriendIcon }, parts: ['Open profile ', { accent: '→' }, ' Add friend'] }
  },
  make_move: {
    key: 'make_move',
    title: 'Make a Move',
    body: 'Emotes let you wave, react, or show off your moves without saying a word.',
    image: makeMove,
    action: { icon: 'emotes', parts: ['Press ', { accent: 'B', binding: 'Emote' }, ' to open Emotes Wheel'] }
  },
  hang_out: {
    key: 'hang_out',
    title: 'Hang Out',
    body: 'Genesis Plaza is where people hang out: by the fire, chatting, or crossing paths. Come by and see who’s around!',
    image: hangOutPlaza,
    action: { icon: 'map', iconSize: 50, parts: ['Open Map ', { accent: '→' }, { icon: favPlaceIcon }, 'Genesis Plaza'] }
  },
  your_people: {
    key: 'your_people',
    title: 'Your People',
    body: 'Find events, games, parties, and meetups happening right now.',
    image: yourPeople,
    action: { icon: 'communities', iconSize: 50, parts: ['Press ', { accent: 'O', binding: 'Communities' }, ' to search communities'] }
  },
  earn_badges: {
    key: 'earn_badges',
    title: 'Earn Badges',
    body: 'Badges show how you’ve spent your time: socializing, creating, or exploring. They appear on your profile for others to see.',
    image: earnBadges,
    action: { parts: ['Open profile ', { accent: '→' }, ' See Badges'] }
  }
}

type Audiences = { newUsers?: { displayed?: string[] }; returningUsers?: { displayed?: string[] } }

// Which tips new and returning players see (the reference's audience-loading-screen-tips rollout).
const AUDIENCES: Audiences = {
  newUsers: { displayed: ['say_hi', 'live_now', 'add_friends', 'make_move'] },
  returningUsers: { displayed: ['take_shot', 'hang_out', 'your_people', 'earn_badges', 'live_now'] }
}

/** The tips a list of keys names, in its order, leaving out the keys this client has no tip for.
 *  Keys match in any case. */
function known(keys: string[] | undefined): LoadingTip[] {
  return (keys ?? [])
    .map((k) => k.toLowerCase())
    .filter((k) => Object.hasOwn(CATALOG, k))
    .map((k) => CATALOG[k])
}

/** The tips for new or returning players: the flag's list for that audience, else the built-in
 *  one when the flag lists none this client has. */
export function tipsFor(launches: number, flagged: LoadingTipAudiences | null = null): LoadingTip[] {
  const returning = launches >= RETURNING_AFTER_LAUNCHES
  const fromFlag = known(returning ? flagged?.returningUsers : flagged?.newUsers)
  if (fromFlag.length > 0) return fromFlag
  return known((returning ? AUDIENCES.returningUsers : AUDIENCES.newUsers)?.displayed)
}
