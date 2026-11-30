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
      src={`${mapBase}/v1/map.png?width=2040&height=2040&size=6&center=-1,0&on-sale=${onSale}`}
      alt=""
      draggable={false}
      decoding="async"
    />
  )
}
