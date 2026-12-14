// ShopConfirm — a question the in-world Shop asks before it acts (leaving for the web Shop, mostly), in the design
// system's Explorer modal (ShopModal; explorer-modal/no-title-bar/…/two-buttons/desktop): the title, the text, then the
// choices, the last one primary and the others dark, as the Shop's purchase steps draw theirs. Two share the CTA row, as
// the design draws them; more stand in a column, the primary on top and the first (CANCEL) last, since three labels
// don't fit one row of 472px. No close button, as the design's two-button modal has none: the host's scrim and Escape dismiss it.
// Presentational: the host opens it and settles the answer.

import { Button } from '@dcl/one-ui'
import { ShopModal, ShopModalHeader } from './ShopModal'
import styles from './ShopConfirm.module.css'

export interface ShopConfirmChoice {
  id: string
  label: string
}

export function ShopConfirm({ title, children, choices, onChoose }: { title: string; children?: React.ReactNode; choices: readonly ShopConfirmChoice[]; onChoose: (id: string) => void }): React.JSX.Element {
  const primary = choices[choices.length - 1]
  const rest = choices.slice(0, -1)
  const button = (choice: ShopConfirmChoice | undefined): React.ReactNode =>
    choice != null && (
      <Button key={choice.id} appearance="hud" variant={choice === primary ? 'primary' : 'dark'} size="dialog" onClick={() => onChoose(choice.id)}>
        {choice.label}
      </Button>
    )
  return (
    // A click inside the card stays in it: the host's scrim closes on a click that reaches it.
    <div className={styles.stop} onClick={(e) => e.stopPropagation()}>
      <ShopModal label={title} actions={choices.length > 2 ? <div className={styles.column}>{[primary, ...[...rest].reverse()].map(button)}</div> : choices.map(button)}>
        <ShopModalHeader>
          <h2 className={styles.title}>{title}</h2>
        </ShopModalHeader>
        {children != null && <div className={styles.text}>{children}</div>}
      </ShopModal>
    </div>
  )
}
