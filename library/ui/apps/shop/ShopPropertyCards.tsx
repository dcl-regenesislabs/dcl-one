import {
  ShopCard,
  ShopCardPrice,
  type ShopCardLinkComponent
} from '../../components/ShopCard/ShopCard'
import { GeneralMapPin } from '../../foundations/icons/general'
import { ShopLandAerial, type ShopLandAerialShot } from './ShopLandAerial'
import styles from './ShopPropertyCards.module.css'

/** The design system's shop/land icon (LAND: a road), drawn in the text colour. */
function LandGlyph() {
  return (
    <svg width={14} height={14} viewBox="0 0 24 24" fill="none" aria-hidden="true" focusable="false">
      <path fill="currentColor" d="M7.17143 2.01714C7.65714 2.11143 7.97143 2.58143 7.87571 3.06429L4.30429 21.2786C4.25207 21.5041 4.11429 21.7006 3.92 21.8265C3.72571 21.9524 3.49011 21.9979 3.2629 21.9534C3.0357 21.909 2.83465 21.778 2.70218 21.5881C2.56971 21.3982 2.51617 21.1643 2.55286 20.9357L6.12429 2.72143C6.16988 2.48924 6.30577 2.28465 6.50212 2.15259C6.69846 2.02054 6.93919 1.97182 7.17143 2.01714ZM12 2C12.69 2 13.25 2.56 13.25 3.25V5.57143C13.25 5.90295 13.1183 6.22089 12.8839 6.45531C12.6495 6.68973 12.3315 6.82143 12 6.82143C11.6685 6.82143 11.3505 6.68973 11.1161 6.45531C10.8817 6.22089 10.75 5.90295 10.75 5.57143V3.25C10.75 2.56 11.31 2 12 2ZM13.25 18.4286C13.25 18.097 13.1183 17.7791 12.8839 17.5447C12.6495 17.3103 12.3315 17.1786 12 17.1786C11.6685 17.1786 11.3505 17.3103 11.1161 17.5447C10.8817 17.7791 10.75 18.097 10.75 18.4286V20.75C10.75 21.0815 10.8817 21.3995 11.1161 21.6339C11.3505 21.8683 11.6685 22 12 22C12.3315 22 12.6495 21.8683 12.8839 21.6339C13.1183 21.3995 13.25 21.0815 13.25 20.75V18.4286ZM12 9.59C12.69 9.59 13.25 10.1486 13.25 10.84V13.1614C13.25 13.4929 13.1183 13.8109 12.8839 14.0453C12.6495 14.2797 12.3315 14.4114 12 14.4114C11.6685 14.4114 11.3505 14.2797 11.1161 14.0453C10.8817 13.8109 10.75 13.4929 10.75 13.1614V10.84C10.75 10.1486 11.31 9.59 12 9.59ZM17.8757 2.72143C17.8567 2.60312 17.8141 2.48985 17.7504 2.38836C17.6868 2.28686 17.6033 2.19923 17.505 2.13067C17.4068 2.06211 17.2957 2.01403 17.1785 1.98929C17.0612 1.96456 16.9402 1.96367 16.8226 1.98669C16.705 2.00971 16.5933 2.05616 16.494 2.12328C16.3948 2.1904 16.31 2.2768 16.2449 2.37735C16.1797 2.47791 16.1354 2.59055 16.1147 2.70856C16.094 2.82658 16.0973 2.94755 16.1243 3.06429L19.6957 21.2786C19.7147 21.3969 19.7573 21.5102 19.821 21.6116C19.8847 21.7131 19.9681 21.8008 20.0664 21.8693C20.1647 21.9379 20.2757 21.986 20.393 22.0107C20.5102 22.0354 20.6312 22.0363 20.7488 22.0133C20.8664 21.9903 20.9782 21.9438 21.0774 21.8767C21.1767 21.8096 21.2614 21.7232 21.3266 21.6226C21.3917 21.5221 21.436 21.4095 21.4567 21.2914C21.4774 21.1734 21.4742 21.0524 21.4471 20.9357L17.8757 2.72143Z" />
    </svg>
  )
}

/**
 * A LAND on the design system's shop-card (type=land): its map under the pin flap, the name, its network, the
 * coordinates (or the estate's size) and the LAND chip, and its price in MANA. Hovered or focused (state=hover), a LAND
 * on sale shows BUY in place of that row, and with `aerial` a drone shot of the LAND over the map (`ShopLandAerial`).
 */
export function ShopLandCard({
  name,
  href,
  linkLabel,
  linkComponent,
  image,
  position,
  network,
  sale,
  rent,
  location,
  kind = 'parcel',
  aerial
}: {
  name: string
  href: string
  linkLabel: string
  linkComponent?: ShopCardLinkComponent
  image?: string
  position?: number
  network: 'ethereum' | 'polygon'
  sale?: string
  rent?: string
  /** A parcel's coordinates (drawn with a pin) or an estate's size. */
  location?: string
  kind?: 'parcel' | 'estate'
  /** The drone shot shown on hover; the host plans it from the satellite tiles. */
  aerial?: ShopLandAerialShot
}) {
  const Anchor = linkComponent ?? 'a'
  const rentalPrice =
    rent === undefined ? undefined : (
      <span>
        <ShopCardPrice kind="mana" network={network} amount={rent} />
        <span>/day</span>
      </span>
    )
  return (
    <ShopCard
      variant="catalogue"
      name={name}
      headingLevel={3}
      href={href}
      linkComponent={linkComponent}
      linkLabel={linkLabel}
      data-testid="land-card"
      artwork={
        image ? (
          <>
            <img
              className={styles.map}
              src={image}
              alt=""
              loading={position !== undefined && position < 6 ? 'eager' : 'lazy'}
              decoding="async"
              fetchPriority={position !== undefined && position < 3 ? 'high' : undefined}
            />
            {aerial ? <ShopLandAerial shot={aerial} /> : null}
          </>
        ) : undefined
      }
      mediaBadges={rent !== undefined && <span className={styles.rental}>Listed for rent</span>}
      categoryIcon={<GeneralMapPin aria-hidden="true" />}
      subtitle={<span className={styles.network}>{network === 'polygon' ? 'Polygon' : 'Ethereum'}</span>}
      badges={
        <>
          {location ? (
            <span className={styles.tag} data-kind={kind}>
              {kind === 'parcel' ? <GeneralMapPin size={14} aria-hidden="true" /> : null}
              {location}
            </span>
          ) : null}
          <span className={styles.category} title="LAND">
            <LandGlyph />
          </span>
        </>
      }
      price={
        sale === undefined ? (
          rentalPrice
        ) : (
          <ShopCardPrice kind="mana" amount={sale} network={network} />
        )
      }
      footer={sale !== undefined ? rentalPrice : undefined}
      actions={
        sale !== undefined ? (
          // the design's primary md button, on a link to the LAND's page through the host's link component, as the
          // card's own link is (Button renders only a plain anchor); out of the tab order and the accessibility tree,
          // since the card's link is the one announced
          <Anchor href={href} className={styles.buy} tabIndex={-1} aria-hidden="true" data-testid="land-card-buy">
            BUY
          </Anchor>
        ) : undefined
      }
    />
  )
}
