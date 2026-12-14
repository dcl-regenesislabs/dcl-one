// from: shop@94584a5c:app/src/components/Icons/CreditMarkIcon.tsx, app/src/components/CurrencyIcon/CurrencyIcon.tsx
// The credit mark (the octagon and C), filled with the brand ramp; `useId` keeps each gradient unique.

import { useId } from 'react'
import { useCurrencyTip } from '../../components/CurrencyTip/CurrencyTip'

/** The Credits mark. Under CurrencyTips it says "Credits" on hover. */
export function ShopCreditMark({ size = 16, className }: { size?: number; className?: string }) {
  const id = `shop-credit-mark-${useId()}`
  const { ref, tip } = useCurrencyTip('credits')
  return (
    <>
    <svg
      ref={ref}
      className={className}
      viewBox="0 0 16.9985 16.9985"
      width={size}
      height={size}
      fill="none"
      aria-hidden="true"
      focusable="false"
    >
      <defs>
        <linearGradient
          id={id}
          x1="-0.51"
          y1="8.51"
          x2="29.43"
          y2="5.69"
          gradientUnits="userSpaceOnUse"
        >
          <stop stopColor="var(--dcl-brand-ruby, #ff2d55)" />
          <stop offset="1" stopColor="var(--dcl-brand-yellow, #ffc95b)" />
        </linearGradient>
      </defs>
      <path
        d="M11.866 0.605075L16.4734 5.29355L16.4148 11.8658L11.7253 16.4742L5.15405 16.4156L0.545653 11.7271L0.604247 5.1539L5.29175 0.546481L11.866 0.605075Z"
        fill={`url(#${id})`}
        stroke={`url(#${id})`}
        strokeWidth="1.04738"
      />
      <path
        d="M9.14405 10.9365C9.51965 10.9365 9.87384 10.8794 10.2067 10.7653C10.5395 10.6512 10.7938 10.5371 10.9697 10.423L12.0252 12.5268C11.8017 12.717 11.4166 12.9095 10.8699 13.1045C10.3279 13.2994 9.68605 13.3969 8.94437 13.3969C8.25023 13.3969 7.59651 13.2756 6.98319 13.0332C6.36988 12.7907 5.82551 12.4507 5.35007 12.0133C4.87939 11.5759 4.51093 11.0625 4.24468 10.4729C3.97844 9.87864 3.84532 9.23205 3.84532 8.53316C3.84532 7.83427 3.97844 7.18767 4.24468 6.59338C4.51093 5.99433 4.87939 5.4761 5.35007 5.0387C5.82075 4.59655 6.36275 4.25423 6.97606 4.01176C7.59413 3.76453 8.25023 3.64092 8.94437 3.64092C9.68605 3.64092 10.3279 3.73838 10.8699 3.93331C11.4166 4.12824 11.8017 4.32079 12.0252 4.51097L10.9697 6.61477C10.7938 6.50067 10.5395 6.38656 10.2067 6.27246C9.87384 6.15835 9.51965 6.1013 9.14405 6.1013C8.67812 6.1013 8.27876 6.17024 7.94595 6.30812C7.6179 6.44599 7.34928 6.63141 7.14009 6.86438C6.9309 7.09734 6.77638 7.35645 6.67654 7.64171C6.58145 7.92698 6.53391 8.21699 6.53391 8.51176C6.53391 8.81129 6.58145 9.10606 6.67654 9.39607C6.77638 9.68133 6.9309 9.94045 7.14009 10.1734C7.34928 10.4064 7.6179 10.5918 7.94595 10.7297C8.27876 10.8675 8.67812 10.9365 9.14405 10.9365Z"
        fill="var(--dcl-neutrals-white, #fff)"
      />
    </svg>
    {tip}
    </>
  )
}
