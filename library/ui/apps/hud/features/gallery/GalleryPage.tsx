import { Button, EmptyState, MaskIcon, ProgressBar, Spinner, Tooltip } from '@dcl/one-ui'
import { useEffect, useRef, useState } from 'react'
import { track } from '@explorer-core/lib/analytics'
import type { GalleryPhoto } from '@explorer-core/engine/protocol'
import { showConfirm } from '../../design'
import emptyPicture from '../../assets/camera-reel/empty.png'
import warningIcon from '../../assets/startup/warning.png'
import { MainMenuShell } from '../menu/MainMenuShell'
import { MenuBackdrop } from '../menu/MenuBackdrop'
import { usePhotoViewer, type PhotoViewerProps } from './usePhotoViewer'
import { ReelGrid, type ReelGridLayout, type ReelGridMenu } from './ReelGrid'
import { useReelList } from './useReelList'
import { useOwnReelActions } from './useOwnReelActions'
import { ZIP_WARN_OVER, deleteReels, dismissDeleteRetry, downloadOneReel, followReelBatches, downloadReels, useReelBatchBusy } from './reelBatch'
import type { GalleryState, ProfileState, TravelOutcome } from '../session/useEngineSession'
import { GALLERY_TOAST_PLACE, REEL_MESSAGES, confirmReelDelete, placeReelToasts, reelToast, type PhotoPlace } from './reelActions'
import type { ChatUser } from '../chat/ProfileCardPresentation'
import styles from './GalleryPage.module.css'

// Six columns of 306x230 fill the 1920 canvas with its 30 px padding.
const GALLERY_LAYOUT: ReelGridLayout = {
  columns: 6,
  tileWidth: 306,
  tileHeight: 230,
  groupByMonth: true,
  paddingTop: 30,
  paddingBottom: 30,
  paddingLeft: 30,
  monthSpacing: 20,
  edgeFade: 50,
  scrollThumb: true
}
const COMPACT_GALLERY_LAYOUT: ReelGridLayout = { ...GALLERY_LAYOUT, columns: 5, tileWidth: 292, tileHeight: 219 }

const storageFullText = (total: number, max: number): string => `Your Gallery is full: ${total}/${max}. Please download/delete some photos to restore Camera access.`

export function GalleryPage({
  gallery,
  profile,
  onNavigate,
  onJumpIn,
  onViewProfile,
  compact
}: {
  gallery: GalleryState
  profile: ProfileState
  onNavigate: (page: string) => void
  /** Travel to where a photo was taken (closes the gallery). */
  onJumpIn: (place: PhotoPlace) => TravelOutcome
  /** Open a captured person's passport. */
  onViewProfile?: (user: ChatUser) => void
  /** Hosted in the lobby's section modal. */
  compact?: { onTravel: () => void }
}): React.JSX.Element | null {
  const active = gallery.open || compact != null
  const reportedOpen = useRef(false)
  useEffect(() => {
    if (active && !reportedOpen.current) track('open_camera_reel')
    reportedOpen.current = active
  }, [active])
  // The full page's notices show on its header band; the lobby's compact one leaves them at the top of the screen.
  const ownsToasts = gallery.open && compact == null
  useEffect(() => (ownsToasts ? placeReelToasts(GALLERY_TOAST_PLACE) : undefined), [ownsToasts])
  const [index, setIndex] = useState<number | null>(null)
  // The page stays mounted while closed, so each open resets it and reads the reel from the top:
  // photos taken since the last open show up.
  const [opened, setOpened] = useState(0)
  const [wasOpen, setWasOpen] = useState(active)
  // null: not selecting. Ids, so the selection survives scrolling (rows unmount) and new pages.
  const [picked, setPicked] = useState<ReadonlySet<string> | null>(null)
  const [selectingAll, setSelectingAll] = useState(false)
  const busy = useReelBatchBusy()
  // A batch outlives a visit: it only touches the selection while it is still the visit that began it.
  const openedRef = useRef(opened)
  openedRef.current = opened
  // Whether this page is on screen: not closed, not unmounted. A Try again toast outlives a visit, so
  // leaving takes it down.
  const onScreen = useRef(false)
  useEffect(() => {
    if (!active) return
    onScreen.current = true
    return () => {
      onScreen.current = false
      dismissDeleteRetry()
    }
  }, [active])
  if (active !== wasOpen) {
    setWasOpen(active)
    setPicked(null)
    setSelectingAll(false)
    if (active) {
      setOpened((n) => n + 1)
      setIndex(null)
    }
  }
  const list = useReelList(active ? `own:${opened}` : null, gallery.fetchPage)
  // A batch still deleting from another visit (the lobby's Gallery mounts a new list) keeps its photos
  // out of this one too, and settles it when it ends.
  const { removeMany, settleOne, settleRemoved, setStorage } = list
  useEffect(() => {
    if (active) followReelBatches({ removeMany, settleOne, settleRemoved, setStorage })
  }, [active, opened, removeMany, settleOne, settleRemoved, setStorage])
  const actions = useOwnReelActions(gallery, list)
  const menu: ReelGridMenu = { showDelete: true, onSetPublic: actions.setPublic, onDelete: (photo) => void actions.remove(photo) }

  const toggle = (photo: GalleryPhoto): void =>
    setPicked((cur) => {
      if (cur == null) return cur
      const next = new Set(cur)
      if (!next.delete(photo.id)) next.add(photo.id)
      return next
    })

  const selectAll = async (): Promise<void> => {
    const at = openedRef.current
    setSelectingAll(true)
    try {
      const result = await list.loadAll()
      // A reset is the Gallery being left or read again, not a failure: nothing to say.
      if (result === 'reset' || openedRef.current !== at || !onScreen.current) return
      if (result === 'failed') reelToast(REEL_MESSAGES.loadAllFailed, 'error')
      else setPicked((cur) => (cur == null ? null : new Set(result.ids)))
    } finally {
      setSelectingAll(false)
    }
  }

  const chosen = (): GalleryPhoto[] => (picked == null ? [] : list.photos.filter((p) => picked.has(p.id)))

  // Every photo the reel holds is picked and none is left to load: the button then undoes the pick.
  const allPicked = picked != null && list.done && list.photos.length > 0 && list.photos.every((p) => picked.has(p.id))

  // Also the toast's Try again, with no second question.
  const runDelete = async (photos: GalleryPhoto[]): Promise<void> => {
    const at = openedRef.current
    setPicked((cur) => {
      if (cur == null) return cur
      const next = new Set(cur)
      for (const p of photos) next.delete(p.id)
      return next
    })
    const failed = await deleteReels(photos, {
      del: gallery.remove,
      list,
      retry: (again) => void runDelete(again),
      current: () => onScreen.current && openedRef.current === at
    })
    if (openedRef.current !== at) return
    // The photos that stayed come back selected. Selecting ends once everything is gone, unless
    // something else was picked meanwhile; a Cancel pressed during the batch stays cancelled.
    setPicked((cur) => {
      if (cur == null) return null
      if (failed.length > 0) return new Set([...cur, ...failed.map((p) => p.id)])
      return cur.size === 0 ? null : cur
    })
  }

  const deleteChosen = async (): Promise<void> => {
    const photos = chosen()
    if (photos.length === 0 || !(await confirmReelDelete(photos.length))) return
    await runDelete(photos)
  }

  const downloadChosen = async (): Promise<void> => {
    const photos = chosen()
    if (photos.length === 0) return
    if (photos.length === 1) {
      await downloadOneReel(photos[0])
      return
    }
    if (
      photos.length > ZIP_WARN_OVER &&
      !(await showConfirm({
        title: REEL_MESSAGES.confirmLargeZip(photos.length),
        body: REEL_MESSAGES.largeZipBody,
        cancelLabel: 'CANCEL',
        confirmLabel: 'DOWNLOAD'
      }))
    )
      return
    await downloadReels(photos)
  }

  const selected = active && index != null ? (list.photos[index] ?? null) : null
  const detail: PhotoViewerProps | null =
    selected != null && index != null
      ? {
          photos: list.photos,
          index,
          meta: gallery.metas[selected.id],
          canEdit: true,
          onIndex: (i) => {
            setIndex(i)
            list.loadMore(i)
          },
          onLoadMeta: gallery.loadPhoto,
          loadWearables: gallery.loadWearables,
          onClose: () => setIndex(null),
          onSetPublic: actions.setPublic,
          onJumpIn: (place) => {
            const outcome = onJumpIn(place)
            if (outcome === 'refused') return
            setIndex(null)
            if (compact != null) compact.onTravel()
            // over the startup lobby the pick has closed the gallery already
            else if (outcome === 'sent') gallery.toggle()
          },
          onDelete: (photo) =>
            void actions.remove(photo).then((removed) => {
              if (removed) setIndex(null)
            }),
          onViewPerson: onViewProfile
        }
      : null

  usePhotoViewer(detail)

  if (!active) return null

  const p = profile.data
  // Until the service has answered with a limit, the meter reads -/- over an empty bar.
  const counted = list.loaded && list.max > 0

  const body = (
    <>
      <div className={styles.head}>
        <h1 className={styles.title}>Gallery</h1>
        <div className={styles.storage}>
          <span className={styles.storageText}>
            Storage {counted ? list.total : '-'}/{counted ? list.max : '-'} photos taken
          </span>
          <ProgressBar
            className={styles.storageBar}
            aria-label="Storage"
            aria-valuetext={counted ? `${list.total} of ${list.max} photos` : 'Unknown'}
            value={counted ? list.total : 0}
            max={counted ? list.max : 1}
          />
        </div>
        {counted && list.total >= list.max && (
          // The mark's name is the sentence; the tip repeats it for the eye only.
          <Tooltip
            appearance="hud"
            side="right"
            multiline
            content={<span aria-hidden="true">{storageFullText(list.total, list.max)}</span>}
            className={styles.full}
            tipClassName={styles.fullTip}
          >
            <span className={styles.fullMark} role="img" aria-label={storageFullText(list.total, list.max)}>
              <MaskIcon src={warningIcon} size={18} />
            </span>
          </Tooltip>
        )}
        {((list.loaded && list.photos.length > 0) || picked != null) && (
          <div className={styles.actions}>
            {picked == null ? (
              <Button appearance="hud" variant="secondary" size="sm" onClick={() => setPicked(new Set())}>
                SELECT
              </Button>
            ) : (
              <>
                <span className={styles.selected} role="status">
                  {picked.size} selected
                </span>
                <Button appearance="hud" variant="secondary" size="sm" disabled={selectingAll || (busy && !allPicked)} onClick={() => (allPicked ? setPicked(new Set()) : void selectAll())}>
                  {allPicked ? 'DESELECT ALL' : 'SELECT ALL'}
                </Button>
                <Button appearance="hud" variant="secondary" size="sm" disabled={picked.size === 0 || busy} onClick={() => void downloadChosen()}>
                  DOWNLOAD
                </Button>
                <Button appearance="hud" variant="primary" size="sm" disabled={picked.size === 0 || busy} onClick={() => void deleteChosen()}>
                  DELETE
                </Button>
                <Button appearance="hud" variant="ghost" size="sm" onClick={() => setPicked(null)}>
                  CANCEL
                </Button>
              </>
            )}
          </div>
        )}
      </div>

      {!list.loaded ? (
        <div className={styles.center}>
          <Spinner variant="chase" size={60} />
        </div>
      ) : list.error && list.photos.length === 0 ? (
        <EmptyState
          variant="screen"
          tone="error"
          title="Your photos couldn't be loaded"
          subtitle="Check your connection and try again."
          actions={[{ label: 'RETRY', onClick: list.retry }]}
        />
      ) : list.photos.length === 0 ? (
        <EmptyState
          variant="screen"
          className={styles.empty}
          icon={<img src={emptyPicture} alt="" width={100} height={100} />}
          title="There are no photos yet"
          subtitle={
            <span className={styles.emptyBody}>
              Use the <span className={styles.emptyCamera}>camera</span> to save incredible memories with your friends!
            </span>
          }
        />
      ) : (
        <ReelGrid
          photos={list.photos}
          layout={compact != null ? COMPACT_GALLERY_LAYOUT : GALLERY_LAYOUT}
          menu={menu}
          onOpen={setIndex}
          onVisibleIndex={list.loadMore}
          onRetry={list.error ? list.retry : undefined}
          selection={picked != null ? { picked, onToggle: toggle } : undefined}
          aria-label="Photos"
        />
      )}
    </>
  )
  if (compact != null) return <div className={styles.compact}>{body}</div>
  return (
    <MainMenuShell
      active="gallery"
      profileName={p?.name}
      profilePicture={p?.picture}
      profileAddress={p?.address}
      profileClaimed={p?.hasClaimedName}
      onNavigate={onNavigate}
      onClose={gallery.toggle}
      transparentBody
    >
      <div className={styles.page}>
        <MenuBackdrop />
        {body}
      </div>
    </MainMenuShell>
  )
}
