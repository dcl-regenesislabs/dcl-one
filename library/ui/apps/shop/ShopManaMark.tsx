import { useCurrencyTip } from '../../components/CurrencyTip/CurrencyTip'
import { GeneralMana, GeneralPolygonMana } from '../../foundations/icons/general'

type ShopManaMarkProps = {
  network?: 'ethereum' | 'polygon' | 'matic'
  /** The amount's chain, when known: its tip names it (Sepolia and Polygon Amoy too), where the art shows only the network. */
  chainId?: number | null
  size?: number
  className?: string
  /** `false` for an illustration (an empty state's or a notice's large mark): it names nothing on hover. */
  tip?: boolean
}

/**
 * A MANA amount's mark for its network. `data-network` names the one drawn (`polygon`, Matic's too, else `ethereum`).
 * Under CurrencyTips it names its MANA on hover ("MANA on Polygon"), unless `tip` is false.
 */
export function ShopManaMark({ network = 'ethereum', chainId, size = 16, className, tip: tipped = true }: ShopManaMarkProps) {
  const polygon = network === 'polygon' || network === 'matic'
  const Icon = polygon ? GeneralPolygonMana : GeneralMana
  const { ref, tip } = useCurrencyTip(tipped ? { network, chainId } : null)
  return (
    <>
      <Icon ref={ref} size={size} className={className} aria-hidden="true" data-network={polygon ? 'polygon' : 'ethereum'} />
      {tip}
    </>
  )
}
