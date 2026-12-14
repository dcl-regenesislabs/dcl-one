// The confirmations before a chat link changes the realm, leaves the HUD or moves the player. Their texts and
// fields are unity-explorer's ChangeRealmPrompt, ExternalUrlPrompt and TeleportPrompt; their look is the design
// system's Explorer modal. The popup layer draws the scrim, scales the card with the HUD, traps the focus and
// cancels on Escape.

import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react'
import { DEFAULT_REALM, isNativeHud } from '@hud-host'
import { fetchPlaceAt, isEmptyPlace } from '@explorer-core/features/map/mapApi'
import { Button, CheckboxLabel, JumpInCTA, Skeleton } from '@dcl/one-ui'
import { Modal, openPopup, showToast } from '../../design'
import type { OpenExternalUrl } from '../gallery/reelActions'
import defaultPlace from '../../assets/map/panel/default-place.png'
import styles from './chatLinkPrompts.module.css'

/** Opens `render` as a prompt; resolves true when it confirms, false when it is cancelled or dismissed. */
function ask(render: (answer: (ok: boolean) => void) => ReactNode): Promise<boolean> {
  return new Promise((resolve) => {
    let settled = false
    const settle = (ok: boolean): void => {
      if (settled) return
      settled = true
      resolve(ok)
    }
    const close = openPopup(
      () =>
        render((ok) => {
          settle(ok)
          close()
        }),
      // Unity's scrim blocks the world without being a button: only the buttons and Escape answer.
      { className: styles.backdrop, backdropClickCloses: false, onClose: () => settle(false) }
    )
  })
}

/** TextMeshPro's auto size: the largest whole size from the element's `--autosize-max` down to its
 *  `--autosize-min` (type tokens, set in its stylesheet) at which the text fits its box. Text that overflows
 *  even at the minimum is marked `data-overflow`, for its ellipsis. */
function useAutoSize<T extends HTMLElement>(text: string) {
  const ref = useRef<T>(null)
  useLayoutEffect(() => {
    const el = ref.current
    if (el == null) return
    const style = getComputedStyle(el)
    const min = parseFloat(style.getPropertyValue('--autosize-min'))
    const max = parseFloat(style.getPropertyValue('--autosize-max'))
    const overflows = (): boolean => el.scrollHeight > el.clientHeight || el.scrollWidth > el.clientWidth
    delete el.dataset.overflow
    el.style.removeProperty('font-size')
    if (Number.isNaN(min) || Number.isNaN(max)) return
    let size = max
    el.style.fontSize = `${size}px`
    while (size > min && overflows()) {
      size -= 1
      el.style.fontSize = `${size}px`
    }
    if (overflows()) el.dataset.overflow = ''
  }, [text])
  return ref
}

/** The two actions, 48px and of one width: the design system's dark secondary Cancel and, beside it, the
 *  primary `Continue`, or the `confirm` button given in its place. */
function Actions({ confirm, onCancel, onConfirm }: { confirm?: ReactNode; onCancel: () => void; onConfirm?: () => void }): React.JSX.Element {
  return (
    <div className={styles.actions}>
      <Button variant="secondaryDark" size="lg" className={styles.cancel} onClick={onCancel}>
        Cancel
      </Button>
      {confirm ?? (
        <Button variant="primary" size="lg" className={styles.confirm} onClick={onConfirm}>
          Continue
        </Button>
      )}
    </div>
  )
}

// ---- ChangeRealmPrompt ----

const REALM_TITLE = 'Are you sure you want to enter this World?'

/** The destination shown: a URL realm's authority, past any userinfo and without its path; a world name or
 *  realm alias unchanged (unity-explorer's `DestinationHostFor`). */
export function destinationHostFor(realm: string): string {
  const schemeIdx = realm.indexOf('://')
  if (schemeIdx < 0) return realm
  let start = schemeIdx + 3
  let end = start
  while (end < realm.length && !'/?#'.includes(realm[end])) {
    if (realm[end] === '@') start = end + 1
    end++
  }
  return end > start ? realm.slice(start, end) : realm
}

function ChangeRealmPrompt({ realm, answer }: { realm: string; answer: (ok: boolean) => void }): React.JSX.Element {
  const destination = destinationHostFor(realm)
  const realmRef = useAutoSize<HTMLParagraphElement>(destination)
  return (
    <Modal width={600} className={styles.card} ariaLabel={REALM_TITLE}>
      <h2 className={styles.title}>{REALM_TITLE}</h2>
      <p ref={realmRef} className={styles.realm}>
        {destination}
      </p>
      <Actions onCancel={() => answer(false)} onConfirm={() => answer(true)} />
    </Modal>
  )
}

/** Asks before changing the realm to `realm` (a world name or a realm URL). */
export async function confirmChangeRealm(realm: string, onConfirm: () => void): Promise<void> {
  if (await ask((answer) => <ChangeRealmPrompt realm={realm} answer={answer} />)) onConfirm()
}

// ---- ExternalUrlPrompt ----

/** The hosts the player chose to always allow this session, by scheme and host (Unity's trust cache). A URL
 *  without a host is never trusted. Signing out forgets them (`resetTrustedLinks`). */
const trustedLinks = new Set<string>()
const trustKey = (url: URL): string | null => (url.hostname === '' ? null : `${url.protocol}|${url.host}`)

/** Forgets the hosts trusted this session: the session's sign-out calls it. */
export function resetTrustedLinks(): void {
  trustedLinks.clear()
}

const LINK_TITLE = 'Are you sure you want to follow this link?'

/** The link as shown and opened: the parsed URL without any userinfo, so the host follows the scheme (a
 *  `decentraland.org@evil.example` link shows and opens `evil.example`). The host is in punycode, and the path
 *  and query percent-encode bidi controls. */
const linkOrigin = (url: URL): string => `${url.protocol}//${url.host}`
const linkTarget = (url: URL): string => `${linkOrigin(url)}${url.pathname}${url.search}${url.hash}`

/** How much of the path, query and fragment the prompt shows before an ellipsis; the scheme and host are never cut. */
const MAX_LINK_REST = 120

function ExternalUrlPrompt({ url, answer }: { url: URL; answer: (ok: boolean, trust: boolean) => void }): React.JSX.Element {
  const [trust, setTrust] = useState(false)
  const rest = linkTarget(url).slice(linkOrigin(url).length)
  return (
    <Modal width={600} className={styles.card} ariaLabel={LINK_TITLE}>
      <div className={styles.header}>
        <h2 className={styles.title}>{LINK_TITLE}</h2>
        {/* The link the player is sent to. It wraps, and only its end is cut: the scheme and host always show whole,
            since a lookalike host's registrable domain is at its end. */}
        <p className={styles.url} dir="ltr">
          <span>{linkOrigin(url)}</span>
          {rest.length > MAX_LINK_REST ? `${rest.slice(0, MAX_LINK_REST)}…` : rest}
        </p>
      </div>
      <div className={styles.body}>
        <p className={styles.description}>Continuing will open the link in your browser. Make sure it&apos;s a website you trust before proceeding.</p>
        {url.protocol !== 'https:' && <p className={styles.insecure}>Not a secure (https) link</p>}
      </div>
      <Actions onCancel={() => answer(false, false)} onConfirm={() => answer(true, trust)} />
      <CheckboxLabel size="sm" variant="filled" label="Always allow links from this domain" checked={trust} onCheckedChange={setTrust} />
    </Modal>
  )
}

/** Asks before opening `url`, then opens the link that was shown (`linkTarget`). The native HUD has no tabs, so the
 *  engine opens it there, and only `https:`; the web opens `http:` and `https:`. A host the player chose to
 *  always allow opens without asking again this session; the scheme checks still run first. */
export async function confirmOpenLink(url: string, openExternal: OpenExternalUrl): Promise<void> {
  let parsed: URL
  try {
    parsed = new URL(url)
  } catch {
    showToast("This link can't be opened", { tone: 'error' })
    return
  }
  const native = isNativeHud()
  if (parsed.protocol !== 'https:' && (native || parsed.protocol !== 'http:')) {
    showToast(native ? 'Only https links can be opened' : 'Only http and https links can be opened', { tone: 'error' })
    return
  }
  const key = trustKey(parsed)
  if (key == null || !trustedLinks.has(key)) {
    let trust = false
    const ok = await ask((answer) => (
      <ExternalUrlPrompt
        url={parsed}
        answer={(yes, always) => {
          trust = always
          answer(yes)
        }}
      />
    ))
    if (!ok) return
    if (trust && key != null) trustedLinks.add(key)
  }
  const target = linkTarget(parsed)
  if (!native) {
    window.open(target, '_blank', 'noopener,noreferrer')
    return
  }
  const opened = await openExternal(target).catch(() => false)
  if (!opened) showToast("Couldn't open this link", { tone: 'error' })
}

// ---- TeleportPrompt ----

/** What the card shows of the parcel's place: its name, creator and picture, or Unity's empty parcel. */
interface PlaceInfo {
  name: string
  creator: string
  image: string
}

const UNKNOWN_CREATOR = 'Unknown'
const EMPTY_PARCEL: PlaceInfo = { name: 'Empty parcel', creator: UNKNOWN_CREATOR, image: '' }
/** Without a place to show (no realm to ask, or the lookup failed or timed out), the card names the parcel. */
const parcelOnly = (x: number, y: number): PlaceInfo => ({ name: `${x},${y}`, creator: UNKNOWN_CREATOR, image: '' })

/** Unity waits this long, the card loading, before it asks the places API. */
const PLACE_LOOKUP_DELAY_MS = 300

function TeleportPrompt({ x, y, realm, answer }: { x: number; y: number; realm: string | null; answer: (ok: boolean) => void }): React.JSX.Element {
  const [info, setInfo] = useState<PlaceInfo | null>(null)
  const [imageFailed, setImageFailed] = useState(false)
  useEffect(() => {
    let live = true
    const timer = setTimeout(() => {
      if (realm == null) {
        setInfo(parcelOnly(x, y))
        return
      }
      fetchPlaceAt({ x, y }, realm === DEFAULT_REALM ? undefined : realm).then(
        (place) => {
          if (!live) return
          // A lookup that answered with no scene there is an empty parcel.
          setInfo(
            place == null || isEmptyPlace(place)
              ? EMPTY_PARCEL
              : { name: place.title || `${x},${y}`, creator: place.contact_name || UNKNOWN_CREATOR, image: place.image ?? '' }
          )
        },
        () => {
          if (live) setInfo(parcelOnly(x, y))
        }
      )
    }, PLACE_LOOKUP_DELAY_MS)
    return () => {
      live = false
      clearTimeout(timer)
    }
  }, [x, y, realm])
  const image = info == null || info.image === '' || imageFailed ? defaultPlace : info.image
  return (
    <Modal width={410} className={`${styles.card} ${styles.teleportCard}`} ariaLabel="Jump to this location?">
      <div className={styles.teleportPlace} aria-busy={info == null || undefined}>
        {/* While the place loads, the design system's skeletons stand in for its picture, name and creator. */}
        {info == null ? (
          <Skeleton className={styles.teleportImage} />
        ) : (
          <img className={styles.teleportImage} src={image} alt="" draggable={false} onError={() => setImageFailed(true)} />
        )}
        <div className={styles.teleportInfo}>
          {info == null ? (
            <>
              <Skeleton className={styles.teleportNameSkeleton} />
              <Skeleton className={styles.teleportCreatorSkeleton} />
            </>
          ) : (
            <>
              <h2 className={styles.teleportName}>{info.name}</h2>
              <p className={styles.teleportCreator}>
                created by <b>{info.creator}</b>
              </p>
            </>
          )}
        </div>
      </div>
      <div className={styles.teleportBody}>
        {/* Cancel answers while the place loads too; Jump in waits for it. */}
        <Actions
          onCancel={() => answer(false)}
          confirm={<JumpInCTA size="lg" className={styles.confirm} disabled={info == null} onClick={() => answer(true)} />}
        />
      </div>
    </Modal>
  )
}

/** Asks before teleporting to parcel `x,y` of the current realm (`realm`, null when it has no name). */
export async function confirmTeleport(x: number, y: number, realm: string | null, teleport: (x: number, y: number) => void): Promise<void> {
  if (await ask((answer) => <TeleportPrompt x={x} y={y} realm={realm} answer={answer} />)) teleport(x, y)
}
