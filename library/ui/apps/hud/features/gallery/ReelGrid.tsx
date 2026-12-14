// Rows have fixed heights, so only the ones near the viewport are mounted.

import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'
import { AnchoredMenu, type ContextMenuItem } from '../../design'
import { photoTime } from '../session/useEngineSession'
import { useOptionalSession } from '../session/SessionContext'
import type { GalleryPhoto } from '@explorer-core/engine/protocol'
import { copyReelLink, downloadReel, shareReelToX } from './reelActions'
import { track } from '@explorer-core/lib/analytics'
import { pressedWith, releasePointerFocus, type PressedWith } from '../../lib/pressedWith'
import shareIcon from '../../assets/camera-reel/share-x.png'
import linkIcon from '../../assets/camera-reel/copy-link.png'
import downloadIcon from '../../assets/camera-reel/download.png'
import deleteIcon from '../../assets/camera-reel/delete.png'
import styles from './ReelGrid.module.css'
import { Button, Checkbox, MaskIcon, Photo, ScrollThumb } from '@dcl/one-ui'

export interface ReelGridLayout {
  columns: number
  /** Thumbnail size in canvas px. With `fitWidth` the width follows the grid's width and the height
   *  keeps this aspect. */
  tileWidth: number
  tileHeight: number
  fitWidth?: boolean
  groupByMonth: boolean
  paddingTop: number
  paddingBottom: number
  paddingLeft: number
  monthSpacing: number
  /** The scroller fades out over this many px at its top and bottom. */
  edgeFade?: number
  /** Draw the scroll handle down the right edge, in place of the browser's scrollbar: the white pill, or
   *  with `outline` the rimmed one, which `thumbClassName` places. */
  scrollThumb?: boolean | 'outline'
  thumbClassName?: string
}

export interface ReelGridMenu {
  showDelete: boolean
  /** Resolves whether the service took the change. */
  onSetPublic: (photo: GalleryPhoto, isPublic: boolean) => Promise<boolean>
  onDelete?: (photo: GalleryPhoto) => void
}

// The header is one 18 px line.
const GAP = 4
const HEADER_SPACING = 20
const HEADER_HEIGHT = 22
const OVERSCAN = 600
const MENU_WIDTH = 186
const MENU_ICON = 20

type Row =
  | { kind: 'padding'; top: number; height: number }
  | { kind: 'header'; top: number; height: number; label: string }
  | { kind: 'thumbs'; top: number; height: number; start: number; count: number }

function reelMonthLabel(dateTime: string): string {
  return new Date(photoTime(dateTime)).toLocaleDateString('en-US', { month: 'long', year: 'numeric' })
}

// Made once: every tile's label goes through it on each render.
const PICK_TIME = new Intl.DateTimeFormat('en-US', { day: 'numeric', month: 'long', year: 'numeric', hour: 'numeric', minute: '2-digit' })

/** The tile's checkbox names the photo by when it was taken, so a screen reader can tell them apart. */
export function reelPickLabel(dateTime: string): string {
  const time = photoTime(dateTime)
  return time ? `Select photo from ${PICK_TIME.format(time)}` : 'Select photo'
}

type RowInit = Row extends infer R ? (R extends Row ? Omit<R, 'top'> : never) : never

export function buildReelRows(photos: GalleryPhoto[], layout: ReelGridLayout, tileHeight: number): { rows: Row[]; height: number } {
  const rows: Row[] = []
  let top = 0
  const push = (row: RowInit): void => {
    rows.push({ ...row, top } as Row)
    top += row.height
  }
  push({ kind: 'padding', height: layout.paddingTop })
  let start = 0
  while (start < photos.length) {
    const label = reelMonthLabel(photos[start].dateTime)
    let end = photos.length
    if (layout.groupByMonth) {
      end = start + 1
      while (end < photos.length && reelMonthLabel(photos[end].dateTime) === label) end++
      push({ kind: 'header', height: HEADER_HEIGHT + HEADER_SPACING, label })
    }
    for (let at = start; at < end; at += layout.columns) {
      const count = Math.min(layout.columns, end - at)
      const last = at + count >= end
      const after = !last ? GAP : end >= photos.length ? 0 : layout.monthSpacing
      push({ kind: 'thumbs', height: tileHeight + after, start: at, count })
    }
    start = end
  }
  push({ kind: 'padding', height: layout.paddingBottom })
  return { rows, height: top }
}

export function ReelGrid({
  photos,
  layout,
  menu,
  onOpen,
  onVisibleIndex,
  onRetry,
  selection,
  'aria-label': ariaLabel
}: {
  photos: GalleryPhoto[]
  layout: ReelGridLayout
  /** The photo options; null where the reel isn't yours. */
  menu: ReelGridMenu | null
  onOpen: (index: number) => void
  onVisibleIndex: (index: number) => void
  /** Set when the next page failed: the grid ends with a row that asks for it again. */
  onRetry?: () => void
  /** Selection mode (the player's own gallery): each thumbnail is a checkbox, and neither opens nor
   *  offers its menu. */
  selection?: { picked: ReadonlySet<string>; onToggle: (photo: GalleryPhoto) => void }
  'aria-label'?: string
}): React.JSX.Element {
  const scrollRef = useRef<HTMLDivElement>(null)
  // `measured` is false until the viewport has been read once: the first render can't know what is
  // on screen, and reporting every row as visible then would read pages nobody scrolled to.
  const [view, setView] = useState({ top: 0, height: 0, width: 0, measured: false })

  useLayoutEffect(() => {
    const el = scrollRef.current
    if (el == null) return
    const measure = (): void => setView({ top: el.scrollTop, height: el.clientHeight, width: el.clientWidth, measured: true })
    measure()
    if (typeof ResizeObserver === 'undefined') return
    const ro = new ResizeObserver(measure)
    ro.observe(el)
    return () => ro.disconnect()
  }, [])

  const tileWidth = layout.fitWidth && view.width > 0 ? (view.width - layout.paddingLeft - GAP * (layout.columns - 1)) / layout.columns : layout.tileWidth
  const tileHeight = layout.fitWidth && view.width > 0 ? (tileWidth * layout.tileHeight) / layout.tileWidth : layout.tileHeight
  const { rows, height } = useMemo(() => buildReelRows(photos, layout, tileHeight), [photos, layout, tileHeight])

  // A viewport with no height (no layout, as in a test DOM): mount every row rather than none.
  const all = view.height === 0
  const visible = rows.filter((r) => all || (r.top + r.height >= view.top - OVERSCAN && r.top <= view.top + view.height + OVERSCAN))

  let lastOnScreen = -1
  for (const r of rows) {
    if (r.kind === 'thumbs' && (all || r.top <= view.top + view.height)) lastOnScreen = r.start + r.count - 1
  }
  useEffect(() => {
    if (view.measured) onVisibleIndex(lastOnScreen)
  }, [view.measured, lastOnScreen, photos.length, onVisibleIndex])

  const [menuFor, setMenuFor] = useState<{ photo: GalleryPhoto; anchor: { x: number; y: number }; trigger: HTMLElement; openedWith: PressedWith } | null>(null)
  const openPhoto = menuFor != null ? photos.find((p) => p.id === menuFor.photo.id) : undefined
  const selecting = selection != null
  useEffect(() => {
    if (menuFor != null && (openPhoto == null || selecting)) setMenuFor(null)
  }, [menuFor, openPhoto, selecting])

  return (
    <div className={styles.grid}>
      <div
        ref={scrollRef}
        className={[styles.scroll, layout.edgeFade != null && styles.fade, layout.scrollThumb && styles.bare].filter(Boolean).join(' ')}
        style={layout.edgeFade != null ? ({ '--edge-fade': `${layout.edgeFade}px` } as React.CSSProperties) : undefined}
        aria-label={ariaLabel}
        onScroll={(e) => {
          const el = e.currentTarget
          setView((v) => (v.top === el.scrollTop ? v : { ...v, top: el.scrollTop }))
          // The menu is placed once, at its ⋮: a scroll would leave it floating over another photo, or
          // over none once the row unmounts.
          if (menuFor != null) setMenuFor(null)
        }}
      >
        <div className={styles.canvas} style={{ height }}>
          {visible.map((r) => {
            if (r.kind === 'padding') return null
            if (r.kind === 'header') {
              return (
                <h2 key={`h${r.top}`} className={styles.month} style={{ top: r.top, left: layout.paddingLeft }}>
                  {r.label}
                </h2>
              )
            }
            return (
              <div key={photos[r.start].id} className={styles.row} style={{ top: r.top, left: layout.paddingLeft, gap: GAP }}>
                {photos.slice(r.start, r.start + r.count).map((photo, i) => (
                  <Thumbnail
                    key={photo.id}
                    photo={photo}
                    width={tileWidth}
                    height={tileHeight}
                    hasMenu={menu != null && !selecting}
                    selected={selection?.picked.has(photo.id)}
                    onToggle={selection != null ? () => selection.onToggle(photo) : undefined}
                    menuOpen={menuFor?.photo.id === photo.id}
                    onOpen={() => onOpen(r.start + i)}
                    onMenu={(trigger, openedWith) => {
                      if (menuFor?.photo.id === photo.id) {
                        setMenuFor(null)
                        return
                      }
                      const box = trigger.getBoundingClientRect()
                      setMenuFor({ photo, trigger, openedWith, anchor: { x: box.left + box.width / 2, y: box.top + box.height / 2 } })
                    }}
                  />
                ))}
              </div>
            )
          })}
        </div>
        {onRetry != null && (
          <div className={styles.retry} role="status" style={{ paddingLeft: layout.paddingLeft }}>
            <span>Couldn't load more photos.</span>
            <Button appearance="hud" variant="secondary" size="sm" onClick={onRetry}>
              RETRY
            </Button>
          </div>
        )}
        {menu != null && !selecting && menuFor != null && openPhoto != null && (
          <ReelMenu key={openPhoto.id} photo={openPhoto} anchor={menuFor.anchor} trigger={menuFor.trigger} openedWith={menuFor.openedWith} menu={menu} onClose={() => setMenuFor(null)} />
        )}
      </div>
      {layout.scrollThumb === 'outline' ? (
        <ScrollThumb target={scrollRef} className={layout.thumbClassName} />
      ) : (
        layout.scrollThumb && <ScrollThumb target={scrollRef} tone="solid" className={styles.thumb} />
      )}
    </div>
  )
}

function Thumbnail({
  photo,
  width,
  height,
  hasMenu,
  selected,
  onToggle,
  menuOpen,
  onOpen,
  onMenu
}: {
  photo: GalleryPhoto
  width: number
  height: number
  hasMenu: boolean
  /** Whether the photo is picked, in selection mode (`onToggle` is set). */
  selected?: boolean
  onToggle?: () => void
  menuOpen: boolean
  onOpen: () => void
  onMenu: (trigger: HTMLElement, openedWith: PressedWith) => void
}): React.JSX.Element {
  const src = photo.thumbnailUrl ?? photo.url
  if (onToggle != null) {
    // Selection mode: the tile is the checkbox's target, so the photo opens nothing and has no menu. A
    // photo whose thumbnail failed can still be picked: it is the full image that is downloaded, and
    // the photo that is deleted.
    return (
      <label className={`${styles.pickTile} ${selected ? styles.picked : ''}`.trim()} style={{ width, height }}>
        <Photo appearance="hud" src={src} label="Photo" style={{ width, height }} />
        <Checkbox appearance="hud" className={styles.pick} aria-label={reelPickLabel(photo.dateTime)} checked={selected === true} onCheckedChange={onToggle} />
      </label>
    )
  }
  return (
    <Photo
      appearance="hud"
      src={src}
      label="Open photo"
      style={{ width, height }}
      waitForImage
      onOpen={onOpen}
      menu={
        hasMenu
          ? {
              label: 'Photo options',
              expanded: menuOpen,
              onClick: (event) => {
                const trigger = event.currentTarget
                releasePointerFocus(event)
                onMenu(trigger, pressedWith(event))
              }
            }
          : undefined
      }
    />
  )
}

function ReelMenu({
  photo,
  anchor,
  trigger,
  openedWith,
  menu,
  onClose
}: {
  photo: GalleryPhoto
  anchor: { x: number; y: number }
  trigger: HTMLElement
  openedWith: PressedWith
  menu: ReelGridMenu
  onClose: () => void
}): React.JSX.Element {
  const [choice, setChoice] = useState<{ isPublic: boolean; turn: number } | null>(null)
  const choiceTurn = useRef(0)
  const openExternalUrl = useOptionalSession()?.openExternalUrl
  const icon = (src: string): React.JSX.Element => <MaskIcon src={src} size={MENU_ICON} />
  const items: ContextMenuItem[] = [
    {
      kind: 'toggle',
      label: 'Set as Public',
      checked: choice?.isPublic ?? photo.isPublic === true,
      onChange: (next) => {
        const turn = ++choiceTurn.current
        setChoice({ isPublic: next, turn })
        void menu.onSetPublic(photo, next).then(() => setChoice((cur) => (cur?.turn === turn ? null : cur)))
      }
    },
    { kind: 'separator' },
    {
      label: 'Share on X',
      icon: icon(shareIcon),
      onClick: () => {
        shareReelToX(photo.id, openExternalUrl)
        track('share_photo')
      }
    },
    { label: 'Copy Link', icon: icon(linkIcon), onClick: () => copyReelLink(photo.id) },
    {
      label: 'Download',
      icon: icon(downloadIcon),
      onClick: () => void downloadReel(photo.url).then((saved) => {
        if (saved) track('download_photo')
      })
    }
  ]
  if (menu.showDelete && menu.onDelete != null) {
    const onDelete = menu.onDelete
    items.push({ label: 'Delete', icon: icon(deleteIcon), onClick: () => onDelete(photo) })
  }
  return <AnchoredMenu anchor={anchor} items={items} onClose={onClose} ignore={trigger} openedWith={openedWith} width={MENU_WIDTH} aria-label="Photo options" />
}
