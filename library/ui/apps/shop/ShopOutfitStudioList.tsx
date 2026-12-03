import { Button } from '../../components/Button/Button'
import type { ShopCardLinkComponent } from '../../components/ShopCard/ShopCard'
import { GeneralDelete } from '../../foundations/icons/general'
import styles from './ShopOutfitStudioList.module.css'

type Entry = {
  id: string
  name: string
  image?: string | null
  gradient: string
  published: boolean
  count: number
  viewHref: string
  editHref: string
}
export function ShopOutfitStudioList({
  entries,
  newHref,
  linkComponent,
  busyId,
  status,
  error,
  onRetry,
  onRemove
}: {
  entries: readonly Entry[]
  newHref: string
  linkComponent?: ShopCardLinkComponent
  busyId?: string | null
  status?: string | null
  error?: string
  onRetry: () => void
  onRemove: (id: string) => void
}) {
  const Link = linkComponent ?? 'a'
  return (
    <>
      <header className={styles.head}>
        <h1>My outfits</h1>
        <Link className={styles.link} href={newHref} data-testid="outfit-studio-new">
          New outfit
        </Link>
      </header>
      {status && <p role="status">{status}</p>}
      {entries.length === 0 ? (
        error ? (
          <div>
            <p role="alert">{error}</p>
            <Button variant="secondaryLight" onClick={onRetry}>
              Try again
            </Button>
          </div>
        ) : (
          <p>No outfits yet, create the first one.</p>
        )
      ) : (
        <ul className={styles.list}>
          {entries.map((o) => (
            <li
              key={o.id}
              className={styles.row}
              data-testid="outfit-studio-row"
              data-published={o.published || undefined}
            >
              <span
                className={styles.thumb}
                style={o.image ? { background: o.gradient } : undefined}
              >
                {o.image && <img src={o.image} alt="" loading="lazy" />}
              </span>
              <span className={styles.info}>
                <strong>{o.name || 'Untitled outfit'}</strong>
                <span>
                  {o.published ? 'Published' : 'Draft'} · {o.count}{' '}
                  {o.count === 1 ? 'item' : 'items'}
                </span>
              </span>
              <span className={styles.actions}>
                {o.published && (
                  <Link className={styles.link} href={o.viewHref}>
                    View
                  </Link>
                )}
                <Link className={styles.link} data-testid="outfit-studio-edit" href={o.editHref}>
                  Edit
                </Link>
                <Button
                  size="sm"
                  variant="iconOnly"
                  aria-label="Delete"
                  data-testid="outfit-studio-delete"
                  disabled={busyId === o.id}
                  onClick={() => onRemove(o.id)}
                >
                  <GeneralDelete size={18} />
                </Button>
              </span>
            </li>
          ))}
        </ul>
      )}
    </>
  )
}
