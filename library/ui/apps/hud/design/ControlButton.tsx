// ControlButton — the small icon control used across the HUD (close, back, menu, emoji toggle, count
// pills…), drawn by the shared Button.

import { Button } from '@dcl/one-ui'

type Shape = 'square' | 'circle' | 'pill'

type SharedProps = Extract<React.ComponentProps<typeof Button>, { appearance: 'hud'; control: Shape; href?: undefined }>

interface ControlButtonProps extends React.ButtonHTMLAttributes<HTMLButtonElement> {
  /** ghost = transparent→white-10 hover (default); solid = dark fill; dark / faint = black / clear with a faint wash on hover (chat). */
  variant?: SharedProps['variant']
  /** square (default), circle, or pill (for label + value like a count). */
  shape?: Shape
  /** md = 30px (default), xs = 20px (a clear or remove mark inside a row), sm = 26px, lg = 32px. */
  size?: SharedProps['size']
  /** Selected/pressed state. */
  active?: SharedProps['active']
  /** The button element, for a caller that hands the keyboard back to it. */
  ref?: React.Ref<HTMLButtonElement>
}

export function ControlButton({ shape = 'square', ...rest }: ControlButtonProps): React.JSX.Element {
  return <Button {...({ ...rest, appearance: 'hud', control: shape } as SharedProps)} />
}
