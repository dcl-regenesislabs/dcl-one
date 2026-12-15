import { useRef, useState, type ReactNode } from 'react'
import { GeneralLive, GeneralPin } from '../../foundations/icons'
import { Button } from '../Button/Button'
import { MaskIcon } from '../MaskIcon/MaskIcon'
import { ScrollThumb } from '../ScrollThumb/ScrollThumb'
import { Tooltip } from '../Tooltip/Tooltip'
import { PLACE_CATEGORIES } from '../../apps/hud/features/places/placeCategories'
import catArt from '../../apps/hud/assets/map/categories/art.png'
import catBusiness from '../../apps/hud/assets/map/categories/business.png'
import catEducation from '../../apps/hud/assets/map/categories/education.png'
import catFashion from '../../apps/hud/assets/map/categories/fashion.png'
import catGame from '../../apps/hud/assets/map/categories/game.png'
import catMusic from '../../apps/hud/assets/map/categories/music.png'
import catShop from '../../apps/hud/assets/map/categories/shop.png'
import catSocial from '../../apps/hud/assets/map/categories/social.png'
import catSports from '../../apps/hud/assets/map/categories/sports.png'
import styles from './PlaceDetailPanel.module.css'
import closeIcon from '../../apps/hud/assets/events/close-icn-thin.png'
import defaultPlace from '../../apps/hud/assets/map/panel/default-place.png'
import parcelsIcon from '../../apps/hud/assets/map/panel/parcels.png'
import playersIcon from '../../apps/hud/assets/map/panel/players.png'
import featuredIcon from '../../apps/hud/assets/map/icons/layer-poi.png'
import likeRateIcon from '../../apps/hud/assets/places/like-rate.png'
import visitsIcon from '../../apps/hud/assets/places/visits.png'

const categoryIcons: Record<string, string> = {
  art: catArt,
  business: catBusiness,
  education: catEducation,
  fashion: catFashion,
  game: catGame,
  music: catMusic,
  shop: catShop,
  social: catSocial,
  sports: catSports
}

// Featured first, then the chips' order, whatever order the API returns them in.
const CATEGORIES: { id: string; name: string; icon?: string }[] = [
  { id: 'featured', name: 'Featured', icon: featuredIcon },
  ...PLACE_CATEGORIES.map((c) => ({ ...c, icon: categoryIcons[c.id] }))
]

export type PlaceDetailPanelProps = {
  title: string
  image?: string | null
  description?: string | null
  location?: ReactNode
  categoryIds?: readonly string[]
  online?: number
  live?: boolean
  liveName?: string | null
  visits?: string
  likeRate?: string
  favorites?: string
  updated?: string
  parcels?: number
  creator?: ReactNode
  friends?: ReactNode
  access?: ReactNode
  actions?: ReactNode
  travel?: ReactNode
  children?: ReactNode
  /** The HUD popup supplies the backdrop. The web host supplies a native dialog and its close control. */
  onClose?: () => void
}

export function PlaceDetailPanel({
  title,
  image,
  description,
  location,
  categoryIds,
  online = 0,
  live,
  liveName,
  visits,
  likeRate,
  favorites,
  updated,
  parcels,
  creator,
  friends,
  access,
  actions,
  travel,
  children,
  onClose
}: PlaceDetailPanelProps) {
  const hud = Boolean(onClose)
  const scroller = useRef<HTMLDivElement>(null)
  const [thumbFailed, setThumbFailed] = useState(false)
  const categories = CATEGORIES.filter((category) => categoryIds?.includes(category.id))
  return (
    <div
      className={styles.panel}
      role={hud ? 'dialog' : undefined}
      aria-modal={hud || undefined}
      aria-label={hud ? title : undefined}
      data-web={!hud || undefined}
      onClick={(e) => e.stopPropagation()}
    >
      <div className={styles.thumbnail}>
        <img
          src={thumbFailed || !image ? defaultPlace : image}
          alt=""
          draggable={false}
          onError={() => setThumbFailed(true)}
        />
        <span className={styles.badges}>
          {live && (
            <Tooltip
              surface="dark-bold"
              side="bottom"
              label={liveName || undefined}
              keepInViewport
              maxWidth={256}
              tipClassName={styles.liveTip}
            >
              <span
                className={styles.live}
                tabIndex={liveName ? 0 : undefined}
                aria-label={liveName ? `Live: ${liveName}` : 'Live'}
              >
                <GeneralLive size={16} aria-hidden="true" />
                LIVE
              </span>
            </Tooltip>
          )}
          {online > 0 && (
            <span className={styles.online} aria-label={`${online} online`}>
              <MaskIcon src={playersIcon} size={16} />
              {online}
            </span>
          )}
          {friends}
        </span>
      </div>

      <div className={styles.head}>
        {access}
        {/* The native web dialog already provides the accessible heading. */}
        <h2 className={styles.title} aria-hidden={!hud || undefined}>
          {title}
        </h2>
        {creator}
      </div>

      <div className={styles.actions}>
        <p className={styles.stats}>
          {visits != null && (
            <span aria-label="Visits">
              <MaskIcon src={visitsIcon} size={24} />
              {visits}
            </span>
          )}
          {likeRate != null && (
            <span aria-label="Like rate">
              <MaskIcon src={likeRateIcon} size={24} />
              {likeRate}
            </span>
          )}
        </p>
        <div className={styles.row}>{actions}</div>
        <div className={`${styles.row} ${styles.travel}`}>{travel}</div>
      </div>

      <div
        ref={scroller}
        className={styles.body}
        role="region"
        aria-label="Place details"
        tabIndex={0}
      >
        <section className={styles.section}>
          <h3 className={styles.label}>DESCRIPTION</h3>
          <p className={styles.description}>{description || 'No description.'}</p>
        </section>
        {categories.length > 0 && (
          <section className={styles.section}>
            <h3 className={styles.label}>CATEGORIES</h3>
            <ul className={styles.chips}>
              {categories.map((c) => (
                <li key={c.id} className={styles.chip}>
                  {c.icon != null && (
                    <img src={c.icon} alt="" width={24} height={24} draggable={false} />
                  )}
                  {c.name.toUpperCase()}
                </li>
              ))}
            </ul>
          </section>
        )}
        <div className={styles.location}>
          <section className={styles.section}>
            <h3 className={styles.label}>LOCATION</h3>
            <p className={styles.value}>
              <GeneralPin size={22} aria-hidden="true" />
              {location}
            </p>
          </section>
          {parcels != null && (
            <section className={styles.section}>
              <h3 className={styles.label}>PARCELS</h3>
              <p className={styles.value}>
                <MaskIcon src={parcelsIcon} size={14} />
                {parcels}
              </p>
            </section>
          )}
        </div>
        {(favorites != null || updated != null) && <hr className={styles.line} />}
        <div className={styles.facts}>
          {favorites != null && (
            <section className={styles.section}>
              <h3 className={styles.label}>FAVORITES</h3>
              <p className={styles.value}>{favorites}</p>
            </section>
          )}
          {updated != null && (
            <section className={styles.section}>
              <h3 className={styles.label}>UPDATED</h3>
              <p className={styles.value}>{updated}</p>
            </section>
          )}
        </div>
        {children}
      </div>

      <ScrollThumb target={scroller} tone="outline" className={styles.detailThumb} />
      {onClose && (
        <Button
          appearance="hud"
          size="bare"
          radius="md"
          variant="shade"
          className={styles.close}
          aria-label="Close place detail"
          onClick={onClose}
        >
          <MaskIcon src={closeIcon} size={14} />
        </Button>
      )}
    </div>
  )
}
