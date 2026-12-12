import type { AnchorHTMLAttributes, ButtonHTMLAttributes, ComponentType, ReactNode } from 'react'
import styles from './Tabs.module.css'
import { secureRel } from '../../link.helpers'

/** The props a link tab hands its link component: the anchor's attributes, `href` included. */
export type TabsLinkProps = AnchorHTMLAttributes<HTMLAnchorElement> & { href: string }
/** The app's router link, so choosing a link tab is a client navigation instead of a page load. */
export type TabsLinkComponent = ComponentType<TabsLinkProps>

type TabsBaseProps = {
  label: ReactNode
  /** The current tab: `aria-selected`, and the only one in the tab order (TabsBar moves focus with the arrows). */
  selected?: boolean
  /**
   * `compact` uses a shorter desktop underline; `pill` is the rounded filter tab. `pillIcon` is the design system's
   * pill-icon-text (product=web, md): a 40px pill with `icon` before an upper-case label, white while selected.
   * `plain` is tab-horizontal as the Shop's item page draws it: the label keeps its type when selected (16px
   * semibold capitals), text/secondary turning text/primary over the bar, space/4 at its sides.
   */
  variant?: 'underline' | 'compact' | 'pill' | 'pillIcon' | 'plain'
  /** A glyph before the label, in the label's colour (Pale Black on a selected `pillIcon`). */
  icon?: ReactNode
  /** Fixes the Figma device size; without it the tab follows the viewport. */
  device?: 'mobile' | 'desktop'
  /**
   * `hud` is a tab of the Explorer HUD's strip: the TabsBar it sits in (also `appearance="hud"`) gives it
   * its look, so `variant` and `device` do not apply.
   */
  appearance?: 'default' | 'hud'
}

type TabsLinkTabProps = TabsBaseProps & {
  href: string
  /** Renders the link tab; a plain anchor without it. */
  linkComponent?: TabsLinkComponent
} & Omit<AnchorHTMLAttributes<HTMLAnchorElement>, 'children' | 'href' | 'role'>

type TabsButtonProps = TabsBaseProps & { href?: undefined; linkComponent?: undefined } & Omit<
    ButtonHTMLAttributes<HTMLButtonElement>,
    'children' | 'type' | 'role'
  >

type PanelTabsProps = TabsLinkTabProps | TabsButtonProps

/** One tab of a TabsBar: a link when it has `href` (works without script), otherwise a button. */
function PanelTabs(props: PanelTabsProps) {
  const {
    label,
    icon,
    selected = false,
    variant = 'underline',
    device,
    appearance = 'default',
    className,
    tabIndex,
    linkComponent: LinkComponent,
    ...rest
  } = props
  const classes = (
    appearance === 'hud' ? [styles.hud, className] : [styles.root, styles[variant], device && styles[device], className]
  )
    .filter(Boolean)
    .join(' ')
  const content =
    icon != null ? (
      <>
        <span className={styles.icon} aria-hidden="true">
          {icon}
        </span>
        {label}
      </>
    ) : (
      label
    )
  const shared = {
    role: 'tab',
    'aria-selected': selected,
    tabIndex: tabIndex ?? (selected ? 0 : -1),
    className: classes
  } as const
  if (rest.href !== undefined) {
    const anchor = { ...(rest as TabsLinkProps), ...shared }
    return LinkComponent ? <LinkComponent {...anchor}>{content}</LinkComponent> : <a {...anchor}>{content}</a>
  }
  return (
    <button type="button" {...(rest as ButtonHTMLAttributes<HTMLButtonElement>)} {...shared}>
      {content}
    </button>
  )
}

export type TabsNavigationProps = Omit<
  AnchorHTMLAttributes<HTMLAnchorElement>,
  'children' | 'aria-current' | 'dangerouslySetInnerHTML' | 'role'
> & {
  mode: 'navigation'
  href: string
  label: string
  selected?: boolean
  /** The active link can name the current category from a page inside that category. */
  current?: 'page' | 'true'
  variant?: never
  device?: never
}
/** Panel tabs remain the default; route navigation must declare its distinct intent. */
export type TabsProps = PanelTabsProps
export function Tabs(props: (TabsProps & { mode?: 'panel' }) | TabsNavigationProps) {
  if (props.mode === 'navigation') {
    const { mode, label, selected = false, current = 'page', className, target, rel, ...anchor } = props
    return (
      <a
        {...anchor}
        target={target}
        rel={secureRel(target, rel)}
        dangerouslySetInnerHTML={undefined}
        role={undefined}
        data-mode={mode}
        className={[styles.routeRoot, className].filter(Boolean).join(' ')}
        aria-current={selected ? current : undefined}
        data-label={label}
      >
        <span className={styles.routeLabel}>{label}</span>
      </a>
    )
  }
  const { mode, ...panel } = props
  return <PanelTabs {...panel} data-mode={mode} />
}
