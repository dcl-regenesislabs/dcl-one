// Pager — the HUD's pager, drawn by the shared Pager with the HUD's arrow glyph.
import { MaskIcon, Pager as SharedPager, type PagerProps } from '@dcl/one-ui'
import arrowLeftIcon from '../assets/backpack/icon-arrow-left.webp'

export function Pager(
  props: Omit<Extract<PagerProps, { variant?: 'backpack' | 'shop' }>, 'arrowIcon'>
): React.JSX.Element | null {
  return <SharedPager {...props} arrowIcon={<MaskIcon src={arrowLeftIcon} size={12} />} />
}
