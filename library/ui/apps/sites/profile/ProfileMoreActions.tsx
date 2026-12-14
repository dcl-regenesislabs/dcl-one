import { useCallback, type ReactNode, type Ref, type RefObject } from 'react'

import { Button } from '../../../components/Button/Button'
import { KebabMenu, type MenuTriggerProps } from '../../../components/ContextMenu/KebabMenu'
import { EditorKebabSmall, MenusShare } from '../../../foundations/icons'

export type MoreAction = {
  label: string
  icon: ReactNode
  disabled?: boolean
  onSelect: () => void
}

/**
 * The three-dot button of another member's header, or the labelled Share button of the referrals
 * invite, and the shared menu it opens below it.
 */
export function ProfileMoreActions({
  actions,
  label,
  triggerRef
}: {
  actions: readonly MoreAction[]
  label?: string
  triggerRef?: RefObject<HTMLButtonElement | null>
}) {
  return (
    <KebabMenu
      label={label ?? 'More actions'}
      items={(close) =>
        actions.map((action) => ({
          label: action.label,
          icon: action.icon,
          disabled: action.disabled,
          onClick: () => {
            close()
            action.onSelect()
          }
        }))
      }
      trigger={(props) => <Trigger {...props} label={label} extraRef={triggerRef} />}
    />
  )
}

function Trigger({
  ref,
  label,
  extraRef,
  ...props
}: MenuTriggerProps & { label?: string; extraRef?: RefObject<HTMLButtonElement | null> }) {
  // Both refs get the button: the menu's own, and the one the caller focuses after a notice.
  const merged = useCallback(
    (node: HTMLButtonElement | null) => {
      setRef(ref, node)
      if (extraRef != null) extraRef.current = node
    },
    [ref, extraRef]
  )
  return label ? (
    <Button
      {...props}
      ref={merged}
      size="md"
      variant="primary"
      label={label}
      trailingIcon={<MenusShare size={18} aria-hidden="true" />}
    />
  ) : (
    <Button {...props} ref={merged} size="md" variant="iconOnly">
      <EditorKebabSmall size={30} aria-hidden="true" />
    </Button>
  )
}

function setRef(ref: Ref<HTMLButtonElement>, node: HTMLButtonElement | null): void {
  if (typeof ref === 'function') ref(node)
  else if (ref != null) ref.current = node
}
