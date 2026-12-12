import { useId, useState } from 'react'
import { CreditsCard, type CreditsCardProps } from '@dcl/one-ui'
import smallPack from '../../../apps/hud/assets/credits/pack-stack1.webp'
import largePack from '../../../apps/hud/assets/credits/pack-chest.webp'
import type { GalleryEntry } from '../registry'
import styles from './layout.module.css'

type Layout = Pick<CreditsCardProps, 'size' | 'viewport' | 'platform'>

function PackExample({ stepper = false, ...layout }: Layout & { stepper?: boolean }) {
  const name = useId()
  const [selected, setSelected] = useState('small')
  const [quantity, setQuantity] = useState(0)
  const [bought, setBought] = useState('')

  return (
    <div role="group" aria-label="Credit packs" className={styles.row}>
      {[
        { value: 'small', amount: '260', price: '$5.99', src: smallPack },
        { value: 'large', amount: '1,650', price: '$29.99', src: largePack }
      ].map(({ src, ...pack }) => (
        <CreditsCard
          key={pack.value}
          {...layout}
          {...pack}
          name={name}
          image={{ src }}
          creditsLabel="Credits"
          recommendedLabel={pack.value === 'large' ? 'Recommended' : undefined}
          selected={selected === pack.value}
          onSelect={setSelected}
          action={
            stepper && pack.value === 'small'
              ? {
                  kind: 'stepper',
                  stepper: {
                    label: 'Pack quantity',
                    value: quantity,
                    onChange: setQuantity,
                    min: 0,
                    max: 5,
                    decreaseLabel: 'Fewer packs',
                    increaseLabel: 'More packs'
                  }
                }
              : {
                  kind: 'button',
                  label: `Buy ${pack.amount} credits for ${pack.price}`,
                  onClick: () => setBought(pack.amount)
                }
          }
        />
      ))}
      {bought && <p role="status">Purchase action for {bought} credits</p>}
    </div>
  )
}

export const creditsCardEntry: GalleryEntry = {
  name: 'CreditsCard',
  group: 'Cards',
  summary: 'A selectable credit pack with a price button or a quantity stepper.',
  components: ['CreditsCard'],
  examples: [
    {
      id: 'web',
      title: 'Web packs with quantity and purchase actions',
      render: () => <PackExample stepper />
    },
    {
      id: 'explorer',
      title: 'Explorer packs',
      render: () => <PackExample platform="explorer" viewport="desktop" />
    },
    {
      id: 'page',
      title: 'Large web packs',
      render: () => <PackExample size="lg" viewport="desktop" />
    },
    {
      id: 'mobile',
      title: 'Mobile packs',
      render: () => <PackExample viewport="mobile" stepper />
    }
  ]
}
