import { parcelAtlasUrl } from '../../../shop/land/atlas'
import styles from './ParcelAtlas.module.css'

export function ParcelMapGrid() {
  return <div className={styles.grid} aria-hidden="true" />
}

export function ParcelAtlasImage({
  mapBase,
  onSale,
  className
}: {
  mapBase: string
  onSale: boolean
  className?: string
}) {
  return (
    <img
      className={className}
      src={parcelAtlasUrl(mapBase, onSale)}
      alt=""
      draggable={false}
      decoding="async"
    />
  )
}
