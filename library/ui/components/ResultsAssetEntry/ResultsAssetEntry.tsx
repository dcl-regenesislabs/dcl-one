import { textClasses } from '../../text-styles'
import { ItemThumb } from '../ItemThumb/ItemThumb'
import type { RarityTagRarity } from '../RarityTag/RarityTag'
import styles from './ResultsAssetEntry.module.css'

export type ResultsAssetEntryProps = {
  /** The item or collection name, its accessible text and tooltip. */
  name: string
  /**
   * The name split where it matches the query, matched runs drawn in body/md-strong. The host splits it with its
   * own matching rule (the Shop's `highlightMatches`); without it, or when the runs do not spell `name` (compared in
   * NFC), the name is drawn plain. Rendered as text, never as HTML.
   */
  match?: ReadonlyArray<{ text: string; match: boolean }>
  /** The localized creator line, such as "By OHDE". Omitted when empty. */
  creator?: string
  /** The real item image. A missing or failing image shows the shared image icon. */
  image?: string | null
  /** Its rarity: the thumbnail draws the image on that rarity's ItemCard glow and shine (gray for base or none). */
  rarity?: RarityTagRarity
  /** Figma's `product`: `white` on a light panel (the Explorer's), `semiTransparent` on the web's dark overlay. */
  product?: 'white' | 'semiTransparent'
  className?: string
}

/**
 * One asset row of a search suggestion list (Figma results-asset-entry). It is not interactive: the host's option or
 * link around it handles selection. The row draws its hover; its direct parent draws the same state with
 * `data-active` (present, or absent, never "false") or `aria-selected="true"`, and draws no background of its own.
 */
export function ResultsAssetEntry({
  name,
  match,
  creator,
  image,
  rarity,
  product = 'white',
  className
}: ResultsAssetEntryProps) {
  const creatorLine = creator?.trim()
  // Compared composed: a matcher such as the Shop's `highlightMatches` returns NFC runs for a name that may arrive decomposed.
  const spellsName = match && match.map((run) => run.text).join('').normalize('NFC') === name.normalize('NFC')
  const runs = spellsName ? match : [{ text: name, match: false }]
  return (
    <span
      className={[styles.root, className].filter(Boolean).join(' ')}
      data-product={product}
    >
      <ItemThumb image={image} rarity={rarity} />
      <span className={styles.text}>
        <span className={`${styles.name} ${textClasses.bodyMd}`} title={name}>
          {runs.map((segment, i) =>
            segment.match ? (
              <strong key={i} className={`${styles.match} ${textClasses.bodyMdStrong}`}>
                {segment.text}
              </strong>
            ) : (
              segment.text
            )
          )}
        </span>
        {creatorLine ? (
          <span className={`${styles.creator} ${textClasses.bodySm}`}>{creatorLine}</span>
        ) : null}
      </span>
    </span>
  )
}
