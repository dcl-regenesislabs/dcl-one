// from: shop@053885fd:app/src/pages/MyStore.tsx (StoreSkeleton)
// The page while it loads, drawn in its own containers: every box is where its figure will be, so nothing moves when
// the data lands.

import type { CSSProperties } from 'react'
import { Skeleton } from '../../../components/Skeleton/Skeleton'
import styles from './MyStore.module.css'

function Bar({ style }: { style?: CSSProperties }) {
  return <Skeleton tone="neutral" className={styles.bar} style={style} />
}

function FeedBones({ rows, columns }: { rows: number; columns: number }) {
  return (
    <>
      <div className={styles.boneRow} style={{ background: 'var(--dcl-transparencies-black-60)', height: 44 }}>
        {Array.from({ length: columns }, (_, i) => (
          <Bar key={i} style={{ width: 46, height: 9 }} />
        ))}
      </div>
      {Array.from({ length: rows }, (_, i) => (
        <div key={i} className={styles.boneRow}>
          <Bar style={{ width: '38%' }} />
          <Bar style={{ width: '24%' }} />
          <Bar style={{ width: 56 }} />
          <Bar style={{ width: 64 }} />
          {columns > 4 ? <Bar style={{ width: 54 }} /> : null}
        </div>
      ))}
    </>
  )
}

export function StoreSkeleton() {
  return (
    <div className={styles.root} data-testid="store-skeleton" aria-hidden>
      <section className={styles.tiles}>
        {[0, 1, 2, 3].map(i => (
          <div key={i} className={styles.tile}>
            <Bar style={{ width: '46%' }} />
            <Bar style={{ width: '32%', height: 38 }} />
            <Bar style={{ width: '64%', height: 15 }} />
          </div>
        ))}
      </section>
      <section className={styles.panel}>
        <div className={styles.panelHead}>
          <Bar style={{ width: 110, height: 14 }} />
          <Bar style={{ width: 160 }} />
        </div>
        <Skeleton tone="neutral" style={{ width: '100%', height: 280, borderRadius: 8 }} />
      </section>
      <div className={styles.duo}>
        {[0, 1].map(panel => (
          <section key={panel} className={styles.panel}>
            <div className={styles.panelHead}>
              <Bar style={{ width: 110, height: 14 }} />
              <Bar style={{ width: 80 }} />
            </div>
            <FeedBones rows={5} columns={panel === 0 ? 4 : 5} />
          </section>
        ))}
      </div>
    </div>
  )
}
