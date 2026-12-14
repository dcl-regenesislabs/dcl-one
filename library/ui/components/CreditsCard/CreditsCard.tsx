import { useId, type ComponentProps } from 'react'
import { ShopCredits } from '../../foundations/icons/shop'
import { Button } from '../Button/Button'
import { QuantityStepper, type QuantityStepperProps } from '../QuantityStepper/QuantityStepper'
import { Tag } from '../Tag/Tag'
import styles from './CreditsCard.module.css'

type BuyAction = {
  kind: 'button'
  label: string
  onClick: () => void
  disabled?: boolean
}

type QuantityAction = {
  kind: 'stepper'
  stepper: QuantityStepperProps
}

export type CreditsCardProps = {
  name: string
  value: string
  selected: boolean
  onSelect: (value: string) => void
  disabled?: boolean
  required?: boolean
  amount: string
  creditsLabel: string
  price: string
  recommendedLabel?: string
  image: Pick<ComponentProps<'img'>, 'src' | 'srcSet' | 'sizes'>
  platform?: 'web' | 'explorer'
  size?: 'md' | 'lg'
  viewport?: 'desktop' | 'mobile' | 'responsive'
  action: BuyAction | QuantityAction
}

export function CreditsCard({
  name,
  value,
  selected,
  onSelect,
  disabled = false,
  required = false,
  amount,
  creditsLabel,
  price,
  recommendedLabel,
  image,
  platform = 'web',
  size = 'md',
  viewport = 'responsive',
  action
}: CreditsCardProps) {
  const offerId = useId()
  const amountId = useId()
  const unitId = useId()
  const priceId = useId()
  const recommendationId = useId()

  return (
    <div className={styles.root} data-platform={platform} data-size={size} data-viewport={viewport}>
      <input
        id={offerId}
        type="radio"
        className={styles.input}
        name={name}
        value={value}
        checked={selected}
        disabled={disabled}
        required={required}
        aria-labelledby={`${amountId} ${unitId}`}
        aria-describedby={recommendedLabel ? `${priceId} ${recommendationId}` : priceId}
        onChange={(event) => onSelect(event.currentTarget.value)}
      />
      <label htmlFor={offerId} className={styles.selection}>
        {recommendedLabel && (
          <Tag variant="featured" id={recommendationId} className={styles.recommended}>
            {recommendedLabel}
          </Tag>
        )}
        <span className={styles.credits}>
          <span className={styles.amount} id={amountId}>
            <ShopCredits aria-hidden="true" />
            {amount}
          </span>
          <span className={styles.unit} id={unitId}>
            {creditsLabel}
          </span>
        </span>
        <span className={styles.art}>
          <img src={image.src} srcSet={image.srcSet} sizes={image.sizes} alt="" />
        </span>
        {action.kind === 'stepper' && (
          <span className={styles.price} id={priceId}>
            {price}
          </span>
        )}
      </label>
      <div className={styles.offer}>
        {action.kind === 'button' ? (
          <Button
            type="button"
            className={styles.actionButton}
            appearance="hud"
            variant="faint"
            size="bare"
            aria-label={`${action.label}, ${price}`}
            disabled={disabled || action.disabled}
            onClick={action.onClick}
          >
            <span id={priceId}>{price}</span>
          </Button>
        ) : (
          <QuantityStepper {...action.stepper} disabled={disabled || action.stepper.disabled} />
        )}
      </div>
    </div>
  )
}
