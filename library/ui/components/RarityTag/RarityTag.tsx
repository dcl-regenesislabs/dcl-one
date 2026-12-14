import type { CSSProperties } from 'react'
import { theme } from '../../foundations/theme'
import { textClasses } from '../../text-styles'
import styles from './RarityTag.module.css'

const { neutrals, rarities } = theme.palette

// The Tags page draws these rarities in colours that differ from the shared rarity tokens; the tag follows Figma.
const figmaColors: Partial<Record<RarityTagRarity, readonly [fill: string, light: string]>> = {
  common: ['#5cc7c7', '#b8ffff'],
  uncommon: ['#f66e4a', '#ffc3a3'],
  exotic: ['#8bc510', '#dbf0ad'],
  unique: ['#f69809', '#fff280']
}

export type RarityTagRarity = 'base' | Exclude<keyof typeof rarities, `${string}Light`>

export type RarityTagProps = {
  rarity: RarityTagRarity
  /** The localized name of the rarity. */
  label: string
  appearance?: 'solid' | 'semi-transparent'
  /** Figma's viewport: `desktop` 26px, `mobile` 24px; `responsive` is the mobile tag below 768px or on a coarse pointer. */
  viewport?: 'desktop' | 'mobile' | 'responsive'
  /** Supply counts as whole numbers. Invalid or incomplete counts are omitted. */
  count?: Readonly<{ minted: number; total: number; accessibleLabel?: string }>
}

export function RarityTag({
  rarity,
  label,
  appearance = 'solid',
  viewport = 'desktop',
  count
}: RarityTagProps) {
  // Base and Base Light use the same colors as Silver and Pearl in Figma.
  const [fill, light] =
    rarity === 'base'
      ? [neutrals.silver, neutrals.pearl]
      : (figmaColors[rarity] ?? [rarities[rarity], rarities[`${rarity}Light`]])
  const palette = { '--rarity-fill': fill, '--rarity-light': light } as CSSProperties
  const validCount =
    count &&
    Number.isSafeInteger(count.minted) &&
    Number.isSafeInteger(count.total) &&
    count.minted >= 0 &&
    count.total > 0 &&
    count.minted <= count.total
  const accessibleCount = count?.accessibleLabel?.trim()

  return (
    <span
      className={`${styles.root} ${viewport === 'mobile' ? textClasses.labelXsCaps : textClasses.labelSmCaps}`}
      data-appearance={appearance}
      data-viewport={viewport}
      data-rarity={rarity}
      style={palette}
    >
      <span>{label}</span>
      {validCount && (
        <>
          {' '}
          <bdi dir="ltr" aria-hidden={accessibleCount ? true : undefined}>
            {count.minted}/{count.total}
          </bdi>
          {accessibleCount && <span className={styles.visuallyHidden}>{accessibleCount}</span>}
        </>
      )}
    </span>
  )
}
