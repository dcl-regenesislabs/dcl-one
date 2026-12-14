import { useState } from 'react'
import { textClasses } from '../../text-styles'
import { highlightRuns } from './highlight'
import styles from './ResultsBlogEntry.module.css'

export type ResultsBlogEntryProps = {
  title: string
  /** Up to two lines are shown; an empty summary is omitted. */
  summary?: string | undefined
  /** The search text: the words it starts are drawn bold in the title and the summary. */
  term?: string | undefined
  /** The article's picture; without one, or when it fails to load, the placeholder is painted. */
  image?: string | undefined
  /** `explorer` sits on a light background; `web` (also Creator Tools) on a dark one. */
  product?: 'explorer' | 'web'
  /** Paints the hover state for the option a keyboard has selected. */
  active?: boolean
  className?: string
}

/** Matched runs are drawn in the strong weight of the text around them, as the Shop's search suggestions draw theirs. */
function Highlighted({ text, term, strong }: { text: string; term: string; strong: string }) {
  return (
    <>
      {highlightRuns(text, term).map((run, i) =>
        run.match ? (
          <strong key={i} className={strong}>
            {run.text}
          </strong>
        ) : (
          run.text
        )
      )}
    </>
  )
}

function Picture({ image }: { image?: string | undefined }) {
  const [failed, setFailed] = useState(false)
  if (!image || failed) return null
  return (
    <img
      src={image}
      alt=""
      loading="lazy"
      referrerPolicy="no-referrer"
      onError={() => setFailed(true)}
    />
  )
}

/**
 * A blog search result: the article's picture, its title and summary with the words the search
 * term starts drawn bold. It is not interactive: the list option around it owns selection and navigation.
 */
export function ResultsBlogEntry({
  title,
  summary,
  term = '',
  image,
  product = 'explorer',
  active = false,
  className
}: ResultsBlogEntryProps) {
  return (
    <div
      className={[styles.root, className].filter(Boolean).join(' ')}
      data-product={product}
      data-active={active || undefined}
    >
      <span className={styles.thumbnail} aria-hidden="true">
        <Picture key={image} image={image} />
      </span>
      <span className={styles.text}>
        <span className={styles.title}>
          <Highlighted text={title} term={term} strong={textClasses.bodyMdStrong} />
        </span>
        {summary ? (
          <span className={styles.summary}>
            <Highlighted text={summary} term={term} strong={textClasses.bodySmStrong} />
          </span>
        ) : null}
      </span>
    </div>
  )
}
