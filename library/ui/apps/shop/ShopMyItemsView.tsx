import type { ReactNode } from 'react'

import { Button } from '../../components/Button/Button'
import { EmptyState } from '../../components/EmptyState/EmptyState'

import styles from './ShopMyItemsView.module.css'

type ShopMyItemsViewProps =
  | { signedIn: true; children: ReactNode }
  | { signedIn: false; signInArt: string; onSignIn?: () => void }

export function ShopMyItemsView(props: ShopMyItemsViewProps) {
  return (
    <section className={styles.root} data-testid="my-items">
      <h1 className={styles.srOnly}>My items</h1>
      {props.signedIn ? (
        props.children
      ) : (
        <EmptyState
          className={styles.signInGate}
          appearance="shop"
          titleAs="h2"
          variant="screen"
          icon={<img className={styles.art} src={props.signInArt} alt="" />}
          title="Sign In to view your items"
          subtitle="Sign in to see the items you own and manage them."
          actions={
            props.onSignIn && (
              <Button size="md" onClick={() => props.onSignIn?.()}>
                Sign in
              </Button>
            )
          }
          data-testid="shop-signin-gate"
        />
      )}
    </section>
  )
}
