import { createRoot } from 'react-dom/client'
import { ShopCatalogueCreditsAmount } from '@dcl/one-ui'
import '@dcl/one-ui/foundations.css'

export type AmountStyle = {
  color: string
  fontSize: string
  fontWeight: string
  decoration: string
}

function amountStyle(id: string): AmountStyle {
  const style = getComputedStyle(document.querySelector(`[data-testid="${id}"]`)!)
  return {
    color: style.color,
    fontSize: style.fontSize,
    fontWeight: style.fontWeight,
    decoration: style.textDecorationLine
  }
}

declare global {
  interface Window {
    shopPriceProbe: { amountStyle: typeof amountStyle }
  }
}
window.shopPriceProbe = { amountStyle }

const sizes = ['sm', 'md', 'lg'] as const

createRoot(document.getElementById('root')!).render(
  <div style={{ display: 'grid', gap: 8, padding: 16 }}>
    <ShopCatalogueCreditsAmount credits={1200} strike testId="was" />
    {sizes.map((size) => (
      <ShopCatalogueCreditsAmount
        key={`was-${size}`}
        credits={1200}
        strike
        size={size}
        testId={`was-${size}`}
      />
    ))}
    {sizes.map((size) => (
      <ShopCatalogueCreditsAmount key={size} credits={1200} size={size} testId={`now-${size}`} />
    ))}
  </div>
)
