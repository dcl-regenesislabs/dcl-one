import {
  useEffect,
  useId,
  useRef,
  useState,
  type AnchorHTMLAttributes,
  type ComponentType,
  type CSSProperties,
  type MouseEventHandler,
  type ReactNode
} from 'react'
import {
  GeneralMana,
  GeneralPolygonMana
} from '../../foundations/icons/general'
import { NavbarCredits } from '../../foundations/icons/navbar'
import { ShopCredits } from '../../foundations/icons/shop'
import { imageSource } from '../../link.helpers'
import { CurrencyTips } from '../CurrencyTip/CurrencyTip'
import { FavoriteCounter } from '../FavoriteCounter/FavoriteCounter'
import { RarityTag, rarityTagPalette } from '../RarityTag/RarityTag'
import thumbShadow from '../../assets/thumb-shadow.svg'
import styles from './ShopCard.module.css'

/** The router's link, passed in so the card opens its item under any router. */
export type ShopCardLinkProps = AnchorHTMLAttributes<HTMLAnchorElement> & { href: string }
export type ShopCardLinkComponent = ComponentType<ShopCardLinkProps>

const TINTED = [
  'common',
  'uncommon',
  'rare',
  'epic',
  'legendary',
  'exotic',
  'mythic',
  'unique'
] as const

/** The rarities the foundations colour; anything else is drawn as `base`. */
export type ShopCardRarity = 'base' | (typeof TINTED)[number]

export type ShopCardCreator = {
  name: string
  /** The creator's face; a blank disc without it. */
  picture?: string
  /** The name's colour, e.g. the creator's name colour. */
  color?: string
}

export type ShopCardProps = {
  name: string
  'data-testid'?: string
  'aria-label'?: string
  [attribute: `data-${string}`]: string | number | boolean | undefined
  /** Responsive or recoverable artwork supplied by the web catalogue. */
  artwork?: ReactNode
  /** Labels anchored to the image, such as resale and quantity. */
  mediaBadges?: ReactNode
  /** Independently focusable favorite control in the top right corner. */
  favorite?: ReactNode
  /** Issued number or a creator row supplied by the host. */
  subtitle?: ReactNode
  /** Additional stock detail below the main rows. */
  footer?: ReactNode
  /**
   * Why the card is shown (a suggestion's reason), one line under the creator. Where the card can be hovered it
   * shows with the actions, on hover or keyboard focus, and the card grows by its line; elsewhere it always shows.
   */
  note?: ReactNode
  /** Compact action rendered alongside the price in narrow catalogue grids. */
  compactAction?: ReactNode
  image?: string
  /** A decorative glyph shown when there is no image or it fails to load, e.g. a NAME's. */
  placeholder?: ReactNode
  /**
   * Tints the thumbnail, the flap and the label. Without it the card is drawn as `base` and shows no
   * label; another value (a feed's own rarity) is drawn as `base` and shown as given.
   */
  rarity?: ShopCardRarity | (string & {})
  rarityLabel?: string
  rarityDescription?: string
  /** The glyph in the rarity's corner flap, e.g. the wearable category's. */
  categoryIcon?: ReactNode
  /**
   * The corner flap's size. `large` is the design's size=large CategoryFlap, as the in-world Shop's grid draws its
   * explorer-shop-card: about 74px, its glyph 26px (give it a glyph that size). `regular` (45px, a 16px glyph) by
   * default; the catalogue variant picks its own by the viewport.
   */
  flapSize?: 'regular' | 'large'
  /** A sale's tag over the thumbnail, e.g. "-20%", drawn as the design system's discount-badge. */
  discount?: string
  /** A corner ribbon over the thumbnail's bottom right, e.g. "On sale": a word to a line along the diagonal. */
  ribbon?: string
  creator?: ShopCardCreator
  /** Glyphs after the rarity label, e.g. body shape or smart wearable badges. */
  badges?: ReactNode
  /** The price as the caller decided it: a `ShopCardPrice`, or the caller's own price line. */
  price?: ReactNode
  /** `start` puts the price at the start of its row, as the NAMEs card (no tags beside it) draws it. `end` by default. */
  priceAlign?: 'start' | 'end'
  /**
   * The price is a status (Not for sale, Sold out) rather than an amount: a smaller grey label that keeps to the tags'
   * row, wrapping inside its own box when they leave it little room, rather than dropping under them.
   */
  priceStatus?: boolean
  /** Shown in place of the creator, the label and the price while the card is hovered or holds focus. */
  actions?: ReactNode
  /** The item's page: the whole card links to it. */
  href?: string
  /** Accessible name of the item link when it includes identifying metadata. */
  linkLabel?: string
  /** Renders `href` (a router link); a plain anchor without it. */
  linkComponent?: ShopCardLinkComponent
  /** Without `href`, the whole card is a toggle button that calls this. */
  onSelect?: () => void
  /**
   * The select control's name when picking the card does something of its own (the passport's emote card plays
   * it: "Play Disco"), which makes it a plain button rather than a toggle; the item's name without it.
   */
  selectLabel?: string
  /** Disables both targets of a selectable card when the selection limit is reached. */
  selectDisabled?: boolean
  selectTestId?: string
  selected?: boolean
  /**
   * `shop` is the in-world Shop's card, its actions on hover or focus. `catalogue` is a web grid's, whose
   * actions a touch screen always shows. In both, a price too long to share the meta row wraps under the label.
   * `tile` is a profile grid's card, the design's explorer-shop-card at size=md: under the thumbnail the name, the
   * rarity as a `RarityTag` and the price below it. Hover or focus swaps the tag and the price for its 32px actions;
   * a tile without actions does not answer the pointer.
   */
  variant?: 'shop' | 'catalogue' | 'tile'
  /** Renders the name as a heading of this level, so a grid of cards can be navigated by heading. */
  headingLevel?: 2 | 3 | 4 | 5 | 6
}

const RARITIES = new Set<string>(TINTED)
/** Narrows a rarity to the ones the card tints, so what it hands to `RarityTag` is checked by the compiler. */
const isTinted = (rarity: string): rarity is (typeof TINTED)[number] => RARITIES.has(rarity)

/**
 * Whether the image failed. A server-rendered page can fail it before React attaches `onError`, so
 * the mounted element is checked too.
 */
function useFailedImage(src: string | undefined) {
  const [failed, setFailed] = useState(false)
  const ref = useRef<HTMLImageElement>(null)
  useEffect(() => {
    const img = ref.current
    setFailed(Boolean(src && img && img.complete && img.naturalWidth === 0))
  }, [src])
  return { failed, ref, onError: () => setFailed(true) }
}

/**
 * A catalogue item (a wearable, emote, NAME or LAND) in a grid: the thumbnail on its rarity's glow with
 * the category flap, then the name, the creator and a row with the rarity label, badges and price.
 * Hover or keyboard focus swaps the creator and that row for the actions and draws the ring, as does
 * `selected`. Presentational: the caller decides the price, the actions and where the card goes. Its currency marks name
 * no currency on hover (CurrencyTips off): a card's price stays as it is drawn.
 */
export function ShopCard(props: ShopCardProps) {
  return (
    <CurrencyTips on={false}>
      <ShopCardBody {...props} />
    </CurrencyTips>
  )
}

function ShopCardBody({
  name,
  'data-testid': testId,
  'aria-label': label,
  artwork,
  mediaBadges,
  favorite,
  subtitle,
  footer,
  note,
  compactAction,
  image,
  placeholder,
  rarity,
  rarityLabel,
  rarityDescription,
  categoryIcon,
  flapSize = 'regular',
  discount,
  ribbon,
  creator,
  badges,
  price,
  priceAlign = 'end',
  priceStatus = false,
  actions,
  href,
  linkLabel,
  linkComponent: LinkComponent,
  onSelect,
  selectLabel,
  selectDisabled = false,
  selectTestId,
  selected = false,
  variant = 'shop',
  headingLevel,
  ...articleAttributes
}: ShopCardProps) {
  const priceId = useId()
  const thumbnail = imageSource(image)
  const face = imageSource(creator?.picture)
  const { failed, ref, onError } = useFailedImage(thumbnail)
  const faceImage = useFailedImage(face)
  const normalizedRarity = rarity?.toLowerCase()
  const tint: ShopCardRarity = normalizedRarity && isTinted(normalizedRarity) ? normalizedRarity : 'base'
  // A tile's corner, glow and rim take the colours its RarityTag draws, as the design binds both to one variable;
  // the base tile has its own ground (see the stylesheet).
  const tilePalette = variant === 'tile' && tint !== 'base' ? rarityTagPalette(tint) : undefined
  const classes = [
    styles.card,
    variant === 'catalogue' && styles.catalogue,
    variant === 'tile' && styles.tile,
    selected && styles.selected,
    actions != null && styles.hasActions
  ]
    .filter(Boolean)
    .join(' ')
  // The name is the card's control, so a heading leads to it. The full-card target behind the info is
  // the same link or toggle for the pointer only: out of the tab order and the accessibility tree.
  const Anchor = LinkComponent ?? 'a'
  const nameId = testId && `${testId}-name`
  const control = href ? (
    <Anchor href={href} className={styles.control} aria-label={linkLabel}>
      {name}
    </Anchor>
  ) : onSelect ? (
    <button
      type="button"
      className={styles.control}
      data-testid={selectTestId}
      aria-label={selectLabel}
      aria-pressed={selectLabel != null ? undefined : selected}
      aria-describedby={price != null ? priceId : undefined}
      disabled={selectDisabled}
      onClick={onSelect}
    >
      {name}
    </button>
  ) : (
    name
  )
  const hit = href ? (
    <Anchor href={href} className={styles.hit} tabIndex={-1} aria-hidden="true" />
  ) : onSelect ? (
    <button
      type="button"
      className={styles.hit}
      tabIndex={-1}
      aria-hidden="true"
      disabled={selectDisabled}
      onClick={onSelect}
    />
  ) : null
  const priceLine = (
    <span className={styles.price} id={onSelect ? priceId : undefined}>
      {price}
    </span>
  )
  return (
    <article
      {...articleAttributes}
      {...(tilePalette && {
        style: { '--shop-card-rarity': tilePalette[0], '--shop-card-rarity-light': tilePalette[1] } as CSSProperties
      })}
      className={classes}
      aria-label={label}
      data-testid={testId}
      data-disabled={onSelect && selectDisabled || undefined}
      data-rarity={tint}
      data-flap={flapSize === 'large' ? 'large' : undefined}
      data-compact={compactAction != null || undefined}
      data-note={note != null || undefined}
    >
      {hit}
      {favorite != null && <span className={styles.favoriteSlot}>{favorite}</span>}
      {variant === 'catalogue' && (
        <span
          className={styles.thumbShadow}
          style={{ backgroundImage: `url("${thumbShadow}")` }}
          aria-hidden="true"
        />
      )}
      <span className={styles.thumb} data-testid={testId && `${testId}-media`}>
        {artwork ??
          (thumbnail && !failed ? (
            <img
              ref={ref}
              className={styles.image}
              src={thumbnail}
              alt=""
              loading="lazy"
              onError={onError}
            />
          ) : placeholder != null ? (
            <span className={styles.placeholder} aria-hidden="true">
              {placeholder}
            </span>
          ) : null)}
        {mediaBadges}
        {categoryIcon != null && (
          <span className={styles.flap}>
            <FlapGlyph />
            <span className={styles.flapIcon}>{categoryIcon}</span>
          </span>
        )}
        {discount != null && <ShopDiscountBadge label={discount} className={styles.discount} />}
        {ribbon != null && (
          <span className={styles.ribbon}>
            <FlapGlyph />
            <span className={styles.ribbonText}>{ribbon}</span>
          </span>
        )}
      </span>
      <div className={styles.info}>
        {headingLevel ? (
          <Heading level={headingLevel} className={styles.name} title={name} data-testid={nameId}>
            {control}
          </Heading>
        ) : (
          <span className={styles.name} title={name} data-testid={nameId}>
            {control}
          </span>
        )}
        {subtitle != null && <span className={styles.creator}>{subtitle}</span>}
        {subtitle == null && creator != null && (
          <span className={styles.creator}>
            {face && !faceImage.failed ? (
              <img
                ref={faceImage.ref}
                className={styles.face}
                src={face}
                alt=""
                onError={faceImage.onError}
              />
            ) : (
              <span className={styles.face} aria-hidden="true" />
            )}
            <span
              className={styles.creatorName}
              style={
                creator.color ? ({ '--creator-color': creator.color } as CSSProperties) : undefined
              }
            >
              {creator.name}
            </span>
          </span>
        )}
        {note != null && (
          <span className={styles.note} data-testid="card-note">
            {note}
          </span>
        )}
        <span
          className={styles.meta}
          data-chips={actions != null || undefined}
          data-price-align={priceAlign === 'start' ? 'start' : undefined}
          data-price-status={priceStatus || undefined}
        >
          <span className={styles.tags}>
            {rarity != null &&
              (variant === 'tile' ? (
                <span className={styles.rarityTag} title={rarityDescription}>
                  <RarityTag
                    rarity={tint}
                    label={rarityLabel ?? rarity}
                    appearance="semi-transparent"
                  />
                </span>
              ) : (
                <span className={styles.rarity} title={rarityDescription}>
                  {rarityLabel ?? rarity}
                </span>
              ))}
            {badges != null && <span className={styles.badges}>{badges}</span>}
          </span>
          {price != null && priceLine}
        </span>
        {actions != null && <span className={styles.actions}>{actions}</span>}
        {compactAction != null && <span className={styles.compactAction}>{compactAction}</span>}
        {footer}
      </div>
    </article>
  )
}

function Heading({
  level,
  ...props
}: {
  level: 2 | 3 | 4 | 5 | 6
  className: string | undefined
  title: string
  children: ReactNode
}) {
  const Tag = `h${level}` as const
  return <Tag {...props} />
}

/** The rarity's corner (its diagonal rounded at both ends) and its 20% shadow along that edge. */
function FlapGlyph() {
  return (
    <svg
      className={styles.flapShape}
      viewBox="0 0 45.283 45.1207"
      aria-hidden="true"
      focusable="false"
    >
      <path
        className={styles.flapSolid}
        d="M45.283 0C42.3351 0 39.5085 1.16715 37.428 3.24349L3.23252 37.3411C1.16235 39.4071 0 42.2045 0 45.1207V0C0 0 35.1599 0 45.283 0Z"
      />
      <path
        className={styles.flapShadow}
        d="M0 36.3979V44.4899C0.0196031 41.6005 1.17997 38.8328 3.23252 36.7844L29.7931 10.2773C29.8292 10.2412 29.8655 10.2055 29.9021 10.17L0 36.3979Z"
      />
    </svg>
  )
}

/**
 * The design system's discount-badge: a flame and a sale's cut, e.g. "-20%". `ShopCard` lays it over its
 * thumbnail; `className` places it elsewhere, and `size="lg"` draws it 32px high, beside an item panel's rarity.
 */
export type ShopDiscountBadgeProps = {
  /** The sale's cut, e.g. "-20%". */
  label: string
  /** `sm` (18px, a card's) or `lg` (32px, an item panel's). */
  size?: 'sm' | 'lg'
  className?: string
  testId?: string
}

export function ShopDiscountBadge({ label, size = 'sm', className, testId }: ShopDiscountBadgeProps) {
  return (
    <span
      className={className ? `${styles.discountBadge} ${className}` : styles.discountBadge}
      data-size={size}
      data-testid={testId}
    >
      <span className={styles.discountFlame} aria-hidden="true">
        🔥
      </span>
      <span>{label}</span>
    </span>
  )
}

/**
 * A separately focusable save action overlay for a catalogue or favorites card: Figma's favorite-counter light/sm
 * (FavoriteCounter), hidden until the card is hovered or focused on a pointer that hovers, unless it is saved. `label`
 * names the heart and the count it shows.
 */
export function ShopCardFavorite({
  saved,
  label,
  count,
  onClick,
  testId
}: {
  saved: boolean
  label: string
  count?: number
  onClick: MouseEventHandler<HTMLButtonElement>
  testId?: string
}) {
  return (
    <span className={styles.favorite} data-on={saved || undefined} data-testid={testId}>
      <FavoriteCounter
        theme="light"
        size="sm"
        selected={saved}
        aria-label={label}
        onToggle={onClick}
        count={
          count === undefined
            ? undefined
            : { text: count.toLocaleString('en-US'), 'data-testid': testId && `${testId}-count` }
        }
      />
    </span>
  )
}

export type ShopCardPriceProps =
  | {
      kind: 'credits'
      amount: string
      title?: string
      /** The coloured Credits coin (the navigation bar's) in place of the outline mark. */
      coin?: boolean
    }
  | { kind: 'mana'; amount: string; network?: 'ethereum' | 'polygon'; title?: string }
  /** No price: why, e.g. "Not for sale" or "Credits price unavailable". */
  | { kind: 'none'; label: string }

/**
 * A price as the caller decided it, for `ShopCard`'s `price`: credits with their coin, MANA with its
 * network's glyph, or the reason there is none. The currency is named for assistive technology.
 */
export function ShopCardPrice(props: ShopCardPriceProps) {
  if (props.kind === 'none') return <span className={styles.unavailablePrice}>{props.label}</span>
  const Mark =
    props.kind === 'credits'
      ? props.coin
        ? NavbarCredits
        : ShopCredits
      : props.network === 'ethereum'
        ? GeneralMana
        : GeneralPolygonMana
  return (
    <span title={props.title}>
      <Mark size={16} aria-hidden="true" />
      <span className={styles.visuallyHidden}>Price: </span>
      {props.amount}
      <span className={styles.visuallyHidden}>
        {props.kind === 'credits' ? ' credits' : ' MANA'}
      </span>
    </span>
  )
}

/** A ShopCard's place while the grid loads: the thumbnail and two bars under the purple sweep. */
export function ShopCardSkeleton({
  variant = 'shop',
  note = false,
  'data-testid': testId
}: {
  variant?: 'shop' | 'catalogue'
  /** The cards it stands for carry a note (a suggestion's reason): it keeps the note's room where the note shows. */
  note?: boolean
  'data-testid'?: string
} = {}) {
  return (
    <span
      className={
        variant === 'catalogue' ? `${styles.skeleton} ${styles.skeletonCatalogue}` : styles.skeleton
      }
      aria-hidden="true"
      data-note={note || undefined}
      data-testid={testId}
    >
      <span className={`${styles.sheen} ${styles.skeletonTile}`} />
      <span className={styles.skeletonInfo}>
        <span className={`${styles.sheen} ${styles.skeletonBar}`} />
        <span className={`${styles.sheen} ${styles.skeletonBar} ${styles.skeletonBarShort}`} />
      </span>
    </span>
  )
}
