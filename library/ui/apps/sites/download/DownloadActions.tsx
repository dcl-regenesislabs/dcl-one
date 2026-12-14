import type { MouseEvent, ReactNode } from 'react'
import { Button } from '../../../components/Button/Button'
import { ButtonDownload } from '../../../components/ButtonDownload/ButtonDownload'
import { GeneralApple, GeneralWindows } from '../../../foundations/icons'
import googlePlayIcon from '../assets/google_play_icon.svg'
import iosIcon from '../assets/ios-logo.svg'
import styles from './DownloadActions.module.css'
import { VerifiedIcon } from './VerifiedIcon'

type DownloadAppearance = 'default' | 'source'

type Click = (event: MouseEvent<HTMLElement>) => void
type DesktopOs = 'windows' | 'macos'
type AlternativeIcon = DesktopOs | 'ios' | 'android'

/** An alternative platform: a link to its download, or a button (e.g. opening a QR dialog). */
type DownloadAlternative = {
  icon: AlternativeIcon
  label: string
  onClick?: Click
} & ({ href: string; external?: boolean } | { href?: undefined; external?: undefined })

type DownloadActionsProps = {
  /** Opt into the landing layout (the reference's CTA widths and spacing) without changing other download contexts. */
  appearance?: DownloadAppearance
  /** The installer for the visitor's OS, named by its mark; absent when none can run there. */
  primary?: { label: ReactNode; os: DesktopOs; osName?: string; href: string; onClick?: Click }
  epic?: { label: ReactNode; iconLabel: string; href: string; onClick?: Click }
  /** The download counter line, e.g. "Total Downloads: +400K". */
  downloads?: ReactNode
  /** Other platforms as icon-only controls, each named by `label`, in groups. Source's hero keeps each
      platform in a group of its own (an empty one when the visitor's OS has no other installer). */
  alternativeGroups?: readonly (readonly DownloadAlternative[])[]
  /** The counter takes its own width; source's hero reserves 210px for it. */
  fit?: boolean
  /** `center` for centered layouts such as the home hero; rows start-align by default. */
  align?: 'start' | 'center'
}

function OsIcon({
  os,
  label,
  size = 32,
  className
}: {
  os: DesktopOs
  label?: string
  size?: number
  className?: string
}) {
  const a11y = label ? { role: 'img', 'aria-label': label } : { 'aria-hidden': true }
  return os === 'windows' ? (
    <GeneralWindows size={size} className={className} {...a11y} />
  ) : (
    <GeneralApple size={size} className={className} {...a11y} />
  )
}

function AlternativeImage({ icon, source }: { icon: AlternativeIcon; source: boolean }) {
  if (icon === 'windows' || icon === 'macos')
    return <OsIcon os={icon} size={source ? 24 : 32} className={styles.altMark} />
  return (
    <img
      className={source ? styles.sourceAltIcon : styles.altIcon}
      src={icon === 'ios' ? iosIcon : googlePlayIcon}
      alt=""
    />
  )
}

/** The desktop download CTAs shared by /download, the home hero and Come Hang Out. */
function DownloadActions({
  primary,
  epic,
  downloads,
  alternativeGroups: groups = [],
  fit = false,
  align = 'start',
  appearance = 'default'
}: DownloadActionsProps) {
  const centered = align === 'center'
  const source = appearance === 'source'
  const hasAlternatives = groups.some((group) => group.length > 0)
  const actionClass = source ? styles.sourceAction : undefined
  const row = (base?: string) => [base, centered && styles.centeredRow].filter(Boolean).join(' ')
  return (
    <div className={centered ? `${styles.root} ${styles.centered}` : styles.root}>
      {primary || epic ? (
        <div
          className={[row(styles.actions), source && styles.sourceActions]
            .filter(Boolean)
            .join(' ')}
        >
          {primary ? (
            <ButtonDownload
              className={actionClass}
              href={primary.href}
              onClick={primary.onClick}
              label={primary.label}
              platform={primary.os === 'macos' ? 'apple' : 'windows'}
              platformLabel={primary.osName}
            />
          ) : null}
          {epic ? (
            <ButtonDownload
              className={actionClass}
              variant="secondary"
              href={epic.href}
              target="_blank"
              onClick={epic.onClick}
              label={epic.label}
              platformLabel={epic.iconLabel}
            />
          ) : null}
        </div>
      ) : null}

      {downloads || hasAlternatives ? (
        <div
          className={[row(styles.alternatives), source && fit && styles.sourceFit]
            .filter(Boolean)
            .join(' ')}
        >
          {downloads ? (
            <p
              className={[styles.downloads, source && styles.sourceDownloads]
                .filter(Boolean)
                .join(' ')}
            >
              <VerifiedIcon size={source ? 24 : 18} />
              {downloads}
            </p>
          ) : null}
          {/* Source's hairline between the counter and the platform icons. */}
          {source && downloads && groups.length ? (
            <span className={styles.separator} aria-hidden="true" />
          ) : null}
          {groups.map((group, index) => (
            <ul key={index} className={styles.altList}>
              {group.map((alt) => (
                <li key={alt.icon}>
                  {alt.href !== undefined ? (
                    <Button
                      variant="iconOnly"
                      size="sm"
                      aria-label={alt.label}
                      href={alt.href}
                      onClick={alt.onClick}
                      {...(alt.external ? { target: '_blank' } : {})}
                    >
                      <AlternativeImage icon={alt.icon} source={source} />
                    </Button>
                  ) : (
                    <Button
                      variant="iconOnly"
                      size="sm"
                      aria-label={alt.label}
                      onClick={alt.onClick}
                    >
                      <AlternativeImage icon={alt.icon} source={source} />
                    </Button>
                  )}
                </li>
              ))}
            </ul>
          ))}
        </div>
      ) : null}
    </div>
  )
}

type StoreBadgeProps = {
  appearance?: DownloadAppearance
  badge: 'app_store' | 'google_play'
  label?: string
  href: string
  onClick?: Click
}

/** The phone's store download, as a new-tab link across its column: "Download on" and the store's mark. */
function StoreBadge({
  badge,
  href,
  onClick,
  appearance = 'default',
  label = 'Download on'
}: StoreBadgeProps) {
  const googlePlay = badge === 'google_play'
  return (
    <ButtonDownload
      className={[styles.store, appearance === 'source' && styles.sourceStore]
        .filter(Boolean)
        .join(' ')}
      href={href}
      target="_blank"
      onClick={onClick}
      platform={googlePlay ? 'google-play' : 'apple'}
      label={label}
      platformLabel={googlePlay ? 'Google Play' : 'App Store'}
    />
  )
}

export { DownloadActions, StoreBadge }
export type { DownloadActionsProps, DownloadAlternative, StoreBadgeProps }
