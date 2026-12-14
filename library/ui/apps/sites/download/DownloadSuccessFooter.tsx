import { useId, useState, type ComponentType, type ReactNode } from 'react'
import { LanguageDropdown } from '../../../components/LanguageDropdown/LanguageDropdown'
import {
  ChevronDown as GeneralDownArrow,
  Discord,
  GitHub,
  Instagram,
  LinkedIn,
  TikTok,
  XTwitter,
  YouTube
} from './DownloadSuccessSocialIcons'
import wordmark from '../assets/dcl_name.svg'
import flagCn from '../../../assets/flags/1f1e8-1f1f3.svg'
import flagEs from '../../../assets/flags/1f1ea-1f1f8.svg'
import flagFr from '../../../assets/flags/1f1eb-1f1f7.svg'
import flagGb from '../../../assets/flags/1f1ec-1f1e7.svg'
import flagJp from '../../../assets/flags/1f1ef-1f1f5.svg'
import flagKr from '../../../assets/flags/1f1f0-1f1f7.svg'
import styles from './DownloadSuccessFooter.module.css'

type FooterLink = { label: ReactNode; href: string; external?: boolean }
type FooterColumn = { id: string; title: ReactNode; links: readonly FooterLink[] }
type FooterLocale = { code: string; label: string }

type DownloadSuccessFooterProps = {
  /** Alt text of the Decentraland wordmark. */
  wordmarkLabel: string
  newsletter: { title: ReactNode; src: string }
  connectLabel: ReactNode
  /** The phone layout's heading above the collapsible columns. */
  menuLabel: ReactNode
  columns: readonly FooterColumn[]
  language: {
    /** Names the trigger with the current language, e.g. "Change language: English". */
    triggerLabel: (current: string) => string
    locales: readonly FooterLocale[]
    current: string
    onChange: (code: string) => void
  }
  legal: readonly FooterLink[]
  copyright: ReactNode
  /** A Getting started or Resources link was followed, e.g. for analytics. */
  onLinkClick?: (link: FooterLink) => void
  /** A social profile link was followed, named by its platform. */
  onSocialClick?: (platform: string) => void
}

// The flags source Sites shows for its six languages (twemoji, vendored under library/ui/assets/flags).
const FLAGS: Record<string, string> = {
  en: flagGb,
  es: flagEs,
  fr: flagFr,
  zh: flagCn,
  ko: flagKr,
  ja: flagJp
}

const SOCIALS: readonly { name: string; href: string; Icon: ComponentType }[] = [
  { name: 'Discord', href: 'https://dcl.gg/discord', Icon: Discord },
  { name: 'GitHub', href: 'https://github.com/decentraland', Icon: GitHub },
  { name: 'X', href: 'https://x.com/decentraland', Icon: XTwitter },
  {
    name: 'Instagram',
    href: 'https://instagram.com/decentraland_foundation/',
    Icon: Instagram
  },
  { name: 'YouTube', href: 'https://youtube.com/@decentraland_foundation', Icon: YouTube },
  { name: 'TikTok', href: 'https://tiktok.com/@decentraland_fdn', Icon: TikTok },
  { name: 'LinkedIn', href: 'https://linkedin.com/company/decentralandorg', Icon: LinkedIn }
]

function externalProps(link: FooterLink) {
  return link.external ? { target: '_blank', rel: 'noopener noreferrer' } : {}
}

function Socials({
  onSocialClick
}: {
  onSocialClick: DownloadSuccessFooterProps['onSocialClick']
}) {
  return (
    <ul className={styles.socials}>
      {SOCIALS.map(({ name, href, Icon }) => (
        <li key={name}>
          <a
            className={styles.social}
            href={href}
            target="_blank"
            rel="noopener noreferrer"
            aria-label={name}
            onClick={onSocialClick && (() => onSocialClick(name))}
          >
            <span aria-hidden="true">
              <Icon />
            </span>
          </a>
        </li>
      ))}
    </ul>
  )
}

function Newsletter({ newsletter }: { newsletter: DownloadSuccessFooterProps['newsletter'] }) {
  return (
    <div className={styles.newsletter}>
      <p className={styles.newsletterTitle}>{newsletter.title}</p>
      <iframe
        className={styles.embed}
        title={typeof newsletter.title === 'string' ? newsletter.title : 'Newsletter subscription'}
        src={newsletter.src}
        scrolling="no"
      />
    </div>
  )
}

function LanguageSwitcher({ language }: { language: DownloadSuccessFooterProps['language'] }) {
  return (
    <LanguageDropdown
      languages={language.locales.map((locale) => ({ ...locale, flag: FLAGS[locale.code] }))}
      value={language.current}
      label={language.triggerLabel}
      onChange={language.onChange}
    />
  )
}

/** The footer of the Sites home and download pages, as source Sites' LandingFooter. */
function DownloadSuccessFooter({
  wordmarkLabel,
  newsletter,
  connectLabel,
  menuLabel,
  columns,
  language,
  legal,
  copyright,
  onLinkClick,
  onSocialClick
}: DownloadSuccessFooterProps) {
  const [openColumn, setOpenColumn] = useState<string | null>(null)
  const panelId = useId()

  return (
    <footer className={styles.root}>
      <div className={styles.main}>
        <div className={styles.lead}>
          <img
            className={styles.wordmark}
            src={wordmark}
            alt={wordmarkLabel}
            width={384}
            height={48}
          />
          <Newsletter newsletter={newsletter} />
          <div className={`${styles.connect} ${styles.desktopOnly}`}>
            <p className={styles.sectionLabel}>{connectLabel}</p>
            <Socials onSocialClick={onSocialClick} />
          </div>
        </div>

        <nav className={styles.columns}>
          {columns.map((column) => (
            <div key={column.id} className={styles.column}>
              <p className={styles.sectionLabel}>{column.title}</p>
              <ul className={styles.links}>
                {column.links.map((link) => (
                  <li key={link.href}>
                    <a
                      className={styles.link}
                      href={link.href}
                      {...externalProps(link)}
                      onClick={onLinkClick && (() => onLinkClick(link))}
                    >
                      {link.label}
                    </a>
                  </li>
                ))}
              </ul>
            </div>
          ))}
        </nav>

        <nav className={styles.menu}>
          <p className={styles.menuLabel}>{menuLabel}</p>
          {columns.map((column) => {
            const open = openColumn === column.id
            const id = `${panelId}-${column.id}`
            return (
              <div key={column.id}>
                <button
                  type="button"
                  className={styles.menuToggle}
                  aria-expanded={open}
                  aria-controls={id}
                  onClick={() => setOpenColumn(open ? null : column.id)}
                >
                  {column.title}
                  <GeneralDownArrow
                    width={20}
                    height={20}
                    aria-hidden="true"
                    className={open ? styles.chevronOpen : styles.chevron}
                  />
                </button>
                <ul id={id} className={styles.menuLinks} hidden={!open}>
                  {column.links.map((link) => (
                    <li key={link.href}>
                      <a
                        className={styles.menuLink}
                        href={link.href}
                        {...externalProps(link)}
                        onClick={onLinkClick && (() => onLinkClick(link))}
                      >
                        {link.label}
                      </a>
                    </li>
                  ))}
                </ul>
              </div>
            )
          })}
        </nav>

        <div className={`${styles.connect} ${styles.phoneOnly}`}>
          <p className={styles.sectionLabel}>{connectLabel}</p>
          <Socials onSocialClick={onSocialClick} />
        </div>
      </div>

      <div className={styles.bar}>
        <div className={styles.barStart}>
          <LanguageSwitcher language={language} />
          <ul className={styles.legal}>
            {legal.map((link) => (
              <li key={link.href}>
                <a className={styles.legalLink} href={link.href} {...externalProps(link)}>
                  {link.label}
                </a>
              </li>
            ))}
          </ul>
        </div>
        <p className={styles.copyrightLine}>
          <span className={styles.copyright}>{copyright}</span>
        </p>
      </div>
    </footer>
  )
}

export { DownloadSuccessFooter }
export type { FooterColumn, FooterLink, FooterLocale, DownloadSuccessFooterProps }
