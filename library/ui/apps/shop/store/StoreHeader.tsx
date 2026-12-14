// from: shop@053885fd:app/src/pages/MyStore.tsx (the masthead, the tabs, the currency switch and the period trigger)
// The top of the store dashboard: whose store it is with the way to its public page and its settings, then the
// tabs and the controls every figure under them reads.

import type { MouseEventHandler, ReactNode } from 'react'
import { Button } from '../../../components/Button/Button'
import { ProfilePic } from '../../../components/ProfilePic/ProfilePic'
import { Tabs } from '../../../components/Tabs/Tabs'
import { TabsBar } from '../../../components/TabsBar/TabsBar'
import {
  GeneralCalendar,
  GeneralDownArrow,
  GeneralEdit,
  GeneralExternalLink
} from '../../../foundations/icons/general'
import { SocialDiscord, SocialFacebook, SocialLink, SocialX } from '../../../foundations/icons/social'
import { t } from '../../../../shop/discovery/intl'
import type { StoreCurrency } from '../../../../shop/market/manaUsd'
import { ShopManaMark } from '../ShopManaMark'
import styles from './MyStore.module.css'

export type StoreTab = 'overview' | 'collections' | 'discounts' | 'audience'
export const STORE_TABS: readonly StoreTab[] = ['overview', 'collections', 'discounts', 'audience']

export type StoreLinkType = 'website' | 'twitter' | 'discord' | 'facebook'

const LINK_ICON: Record<StoreLinkType, typeof SocialLink> = {
  website: SocialLink,
  twitter: SocialX,
  discord: SocialDiscord,
  facebook: SocialFacebook
}

export function StoreMasthead({
  creatorName,
  face,
  summary,
  links,
  publicHref,
  editHref,
  onTrack = () => {},
  onEdit
}: {
  creatorName: string | null
  face: string | null
  /** The counts under the title; null while they load, which holds the line's place. */
  summary: { collections: number; items: number } | null
  /** Only the links the creator filled in, in the order the public page shows them. */
  links: { type: StoreLinkType; href: string }[]
  /** The creator's public page, opened in a new tab; omitted while there is no address. */
  publicHref: string | null
  editHref: string
  onTrack?: (event: string, props?: Record<string, unknown>) => void
  /** The host's in-app navigation to `editHref`, for a click that should not reload the page. */
  onEdit?: MouseEventHandler<HTMLAnchorElement>
}) {
  return (
    <header className={styles.masthead}>
      <div className={styles.identity}>
        <ProfilePic
          className={styles.avatar}
          name={creatorName ?? ''}
          alt=""
          src={face ?? undefined}
          size={76}
          compactOnMobile
          data-testid="store-avatar"
          aria-hidden
        />
        <div className={styles.identityText}>
          {creatorName ? <p className={styles.eyebrow}>{creatorName}</p> : null}
          <div className={styles.titleBlock}>
            <h1 className={styles.title}>{t('myStore.title')}</h1>
            <p className={styles.sub}>
              {summary ? (
                <>
                  {t('myStore.summary', summary)}
                  {links.length > 0 ? (
                    <span className={styles.socials} data-testid="store-socials">
                      {links.map(link => {
                        const Icon = LINK_ICON[link.type]
                        return (
                          <a
                            key={link.type}
                            className={styles.social}
                            href={link.href}
                            target="_blank"
                            rel="noopener noreferrer"
                            title={t(`creator.link.${link.type}`)}
                            aria-label={t(`creator.link.${link.type}`)}
                            onClick={() =>
                              onTrack('Shop Clicked Store Action', { action: 'social_link', link_type: link.type })
                            }
                          >
                            <Icon size={15} aria-hidden />
                          </a>
                        )
                      })}
                    </span>
                  ) : null}
                </>
              ) : (
                <span className={styles.subBar} aria-hidden />
              )}
            </p>
          </div>
        </div>
      </div>
      <div className={styles.storeActions}>
        {publicHref ? (
          <Button
            variant="text"
            size="lg"
            href={publicHref}
            target="_blank"
            rel="noopener noreferrer"
            trailingIcon={<GeneralExternalLink size={22} aria-hidden />}
            onClick={() => onTrack('Shop Clicked Store Action', { action: 'view_public_store' })}
            data-testid="store-view-public"
          >
            {t('myStore.viewPublicStore')}
          </Button>
        ) : null}
        <Button
          variant="dark"
          size="lg"
          href={editHref}
          leadingIcon={<GeneralEdit size={20} aria-hidden />}
          onClick={event => {
            onTrack('Shop Clicked Store Action', { action: 'edit_store' })
            onEdit?.(event)
          }}
          data-testid="store-edit"
        >
          {t('myStore.editStore')}
        </Button>
      </div>
    </header>
  )
}

/** The dashboard's tabs, as the Builder's filter pills; Discounts carries how many are running. */
export function StoreTabsBar({
  tabs,
  tab,
  running,
  onTab
}: {
  tabs: readonly StoreTab[]
  tab: StoreTab
  running: number
  onTab: (tab: StoreTab) => void
}) {
  return (
    <TabsBar label={t('myStore.tabsAria')} variant="pill">
      {tabs.map(key => (
        <Tabs
          key={key}
          variant="pill"
          id={`store-tab-${key}`}
          aria-controls="store-tab-panel"
          selected={tab === key}
          aria-label={
            key === 'discounts' && running > 0 ? t('myStore.tabDiscountsRunning', { count: running }) : undefined
          }
          onClick={() => onTab(key)}
          data-testid={`store-tab-${key}`}
          label={
            <span className={styles.tabLabel}>
              {t(`myStore.tab.${key}`)}
              {key === 'discounts' && running > 0 ? (
                <span className={styles.tabCount} aria-hidden>
                  {running}
                </span>
              ) : null}
            </span>
          }
        />
      ))}
    </TabsBar>
  )
}

/** MANA, which is what the creator is paid in, or dollars at each sale's day rate. */
export function StoreCurrencySwitch({
  currency,
  onChange
}: {
  currency: StoreCurrency
  onChange: (currency: StoreCurrency) => void
}) {
  return (
    <div className={styles.segmented} role="group" aria-label={t('myStore.currency')}>
      {(['mana', 'usd'] as StoreCurrency[]).map(option => (
        <button
          key={option}
          type="button"
          className={styles.segment}
          aria-pressed={currency === option}
          aria-label={t(option === 'usd' ? 'myStore.currencyUsd' : 'myStore.currencyPaid')}
          title={t(option === 'usd' ? 'myStore.currencyUsd' : 'myStore.currencyPaid')}
          onClick={() => {
            if (option !== currency) onChange(option)
          }}
          data-testid={`store-currency-${option}`}
        >
          {/* The button's own title says what this view is: the mark's tip would draw a second one over it. */}
          {option === 'usd' ? '$' : <ShopManaMark network="polygon" size={14} tip={false} />}
        </button>
      ))}
    </div>
  )
}

/** The period's trigger; the picker it opens is the host's, drawn under it as `children`. */
export function StorePeriodTrigger({
  label,
  open,
  onToggle,
  children
}: {
  label: string
  open: boolean
  onToggle: () => void
  children?: ReactNode
}) {
  return (
    <div className={styles.rangeWrap}>
      <button
        type="button"
        className={styles.rangeTrigger}
        aria-expanded={open}
        aria-haspopup="dialog"
        data-range-trigger=""
        aria-label={t('myStore.periodTrigger', { period: label })}
        onClick={onToggle}
        data-testid="store-period-trigger"
      >
        <GeneralCalendar size={16} aria-hidden />
        <span>{label}</span>
        <GeneralDownArrow size={16} className={styles.chevron} aria-hidden />
      </button>
      {children}
    </div>
  )
}

/** The row under the masthead: the tabs (or the section's title when laid out without them) and the controls. */
export function StorePerfHead({
  tabsBar,
  title,
  controls,
  controlsHidden
}: {
  tabsBar?: ReactNode
  title?: ReactNode
  controls: ReactNode
  /** A discount is not read over a period, so its tab hides them. */
  controlsHidden?: boolean
}) {
  return (
    <div className={styles.perfHead}>
      {title ? <h2 className={styles.perfTitle}>{title}</h2> : null}
      {tabsBar}
      <div className={styles.controls} data-hidden={controlsHidden ? '' : undefined}>
        {controls}
      </div>
    </div>
  )
}
