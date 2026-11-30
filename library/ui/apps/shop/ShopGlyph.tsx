import type { ComponentPropsWithoutRef, CSSProperties } from 'react'
import type { IconName } from '../../../shop/discovery/lib/iconName'
import { MaskIcon } from '../../components/MaskIcon/MaskIcon'
import { ShopCategoryGlyph } from './ShopCategoryGlyph'
import playLoop from './assets/play-loop.svg?url'
import playOnce from './assets/play-once.svg?url'
import carouselArrow from './assets/carousel-arrow.svg?url'
import styles from './ShopGlyph.module.css'

const masks: Partial<Record<IconName, string>> = {
  'carousel-arrow': carouselArrow,
  'play-loop': playLoop,
  'play-once': playOnce
}

type ShopGlyphProps = ComponentPropsWithoutRef<'span'> & { name: IconName; size?: number; color?: string }

export function ShopGlyph({ name, size, color, className, style, ...rest }: ShopGlyphProps) {
  const mask = masks[name]
  const dimensions: CSSProperties = { width: size, height: size, color, ...style }
  const decorative = !rest['aria-label'] && !rest['aria-labelledby'] && !rest.role
  return (
    <span aria-hidden={decorative || undefined} {...rest} className={['shop-ico', styles.glyph, className].filter(Boolean).join(' ')} style={dimensions}>
      {mask ? <MaskIcon src={mask} width="100%" height="100%" /> : <ShopCategoryGlyph name={name} size="100%" />}
    </span>
  )
}
