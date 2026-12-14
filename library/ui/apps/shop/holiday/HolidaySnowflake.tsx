import type { SVGProps } from 'react'

/** A snowflake for the holiday decorations' switch; `off` strikes it through. */
export function HolidaySnowflake({ size = 24, off = false, ...props }: SVGProps<SVGSVGElement> & { size?: number; off?: boolean }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.6} strokeLinecap="round" strokeLinejoin="round" {...props}>
      <g opacity={off ? 0.55 : 1}>
        <path d="M12 3v18M4.2 7.5l15.6 9M4.2 16.5l15.6-9" />
        <path d="M9.5 4.5 12 6.5l2.5-2M9.5 19.5 12 17.5l2.5 2" />
        <path d="M4.6 10.2 7.6 9 7.1 5.9M19.4 13.8 16.4 15l.5 3.1" />
        <path d="M4.6 13.8 7.6 15l-.5 3.1M19.4 10.2 16.4 9l.5-3.1" />
      </g>
      {off ? <path d="M4 4l16 16" strokeWidth={2} /> : null}
    </svg>
  )
}
