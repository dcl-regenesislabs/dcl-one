import {
  ShopCard,
  ShopCardPrice,
  type ShopCardLinkComponent
} from '../../components/ShopCard/ShopCard'
import styles from './ShopPropertyCards.module.css'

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
  location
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
  location?: string
}) {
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
          <img
            className={styles.map}
            src={image}
            alt=""
            loading={position !== undefined && position < 6 ? 'eager' : 'lazy'}
            decoding="async"
            fetchPriority={position !== undefined && position < 3 ? 'high' : undefined}
          />
        ) : undefined
      }
      mediaBadges={rent !== undefined && <span className={styles.rental}>Listed for rent</span>}
      subtitle={network === 'polygon' ? 'Polygon' : 'Ethereum'}
      badges={location}
      price={
        sale === undefined ? (
          rentalPrice
        ) : (
          <ShopCardPrice kind="mana" amount={sale} network={network} />
        )
      }
      footer={sale !== undefined ? rentalPrice : undefined}
    />
  )
}
