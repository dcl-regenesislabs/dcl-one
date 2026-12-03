import { useRef, useState, type ReactNode } from 'react'
import { Button } from '../../components/Button/Button'
import { InputWebCreatorTools } from '../../components/InputWebCreatorTools/InputWebCreatorTools'
import { Modal } from '../../components/Modal/Modal'
import { ShopManaMark } from './ShopManaMark'
import styles from './ShopSellForm.module.css'

type SellFormProps = {
  name: string
  network: 'polygon' | 'ethereum'
  price: string
  amount: string | null
  formattedAmount: string
  expiresAt: string
  minDate: string
  invalidDate: boolean
  currentListing?: ReactNode
  busy: boolean
  progress?: { labels: readonly string[]; active: number }
  networkNotice?: ReactNode
  status?: ReactNode
  onPrice: (value: string) => void
  onExpiration: (value: string) => void
  matchesPrice: (value: string) => boolean
  onCancel: () => void
  onList: () => void
}

function priceInput(value: string) {
  return value.replace(/[^\d.]/g, '')
}

export function ShopSellForm(props: SellFormProps) {
  const [confirmation, setConfirmation] = useState<string | null>(null)
  const price = useRef<HTMLInputElement>(null)
  const opener = useRef<HTMLButtonElement>(null)
  const disabled = !props.amount || props.invalidDate || props.busy
  const { progress } = props
  const close = () => setConfirmation(null)
  return (
    <>
      <form
        onSubmit={(event) => {
          event.preventDefault()
          if (!disabled) setConfirmation('')
        }}
      >
        {props.networkNotice}
        {props.currentListing !== undefined && (
          <p role="note" className={styles.notice}>
            Currently listed for {props.currentListing}. A new price removes that listing first,
            then lists the item again.
          </p>
        )}
        <div className={styles.fields}>
          <InputWebCreatorTools
            label="Price"
            inputMode="decimal"
            placeholder="1000"
            autoFocus
            disabled={props.busy}
            leadingIcon={<ShopManaMark size={16} network={props.network} />}
            value={props.price}
            onChange={(e) => props.onPrice(priceInput(e.target.value))}
            error={props.price && !props.amount ? 'Enter a positive MANA amount.' : undefined}
            description="Resales are paid in MANA, and the MANA goes to your wallet. Buyers cannot pay for a resale with Credits."
          />
          <InputWebCreatorTools
            label="Expiration date"
            type="date"
            value={props.expiresAt}
            min={props.minDate}
            onChange={(e) => props.onExpiration(e.target.value)}
            disabled={props.busy}
            error={props.invalidDate ? 'This date has already passed' : undefined}
          />
        </div>
        {progress && (
          <ol aria-label="Steps" className={styles.steps}>
            {progress.labels.map((label, i) => (
              <li
                key={label}
                data-state={
                  i < progress.active ? 'done' : i === progress.active ? 'active' : 'todo'
                }
              >
                {label}
              </li>
            ))}
          </ol>
        )}
        <div className={styles.actions}>
          <Button variant="secondaryLight" disabled={props.busy} onClick={props.onCancel}>
            Cancel
          </Button>
          <Button ref={opener} type="submit" disabled={disabled}>
            {props.busy
              ? 'Listing…'
              : props.currentListing !== undefined
                ? 'Update'
                : 'List for sale'}
          </Button>
        </div>
        {props.status}
      </form>
      {confirmation !== null && props.amount && (
        <Modal
          title="Please confirm"
          onClose={close}
          initialFocusRef={price}
          returnFocusRef={opener}
          description={
            <>
              You are about to list <b>{props.name}</b> on sale for{' '}
              <ShopManaMark size={14} network={props.network} /> {props.formattedAmount}.
            </>
          }
          actions={
            <>
              <Button variant="secondaryLight" onClick={close}>
                Cancel
              </Button>
              <Button
                disabled={!props.matchesPrice(confirmation)}
                onClick={() => {
                  close()
                  props.onList()
                }}
              >
                Proceed
              </Button>
            </>
          }
        >
          <InputWebCreatorTools
            ref={price}
            label="Price"
            aria-label="Confirm the price"
            description="Please re-enter the price to confirm:"
            leadingIcon={<ShopManaMark size={16} network={props.network} />}
            inputMode="decimal"
            value={confirmation}
            placeholder={props.amount}
            onChange={(e) => setConfirmation(priceInput(e.target.value))}
          />
        </Modal>
      )}
    </>
  )
}

export function ShopRemoveListingActions({
  busy = false,
  onBack,
  onConfirm
}: {
  busy?: boolean
  onBack: () => void
  onConfirm?: () => void
}) {
  return (
    <div className={styles.actions}>
      <Button size="md" variant="secondaryLight" disabled={busy} onClick={onBack}>
        Cancel
      </Button>
      <Button size="md" tone="danger" disabled={busy || !onConfirm} onClick={onConfirm}>
        {busy ? 'Removing…' : 'Confirm'}
      </Button>
    </div>
  )
}
