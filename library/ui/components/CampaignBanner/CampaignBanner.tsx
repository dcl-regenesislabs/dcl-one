import type { CSSProperties, MouseEvent } from 'react'
import { Button } from '../Button/Button'
import { GeneralRightArrow } from '../../foundations/icons/general'
import styles from './CampaignBanner.module.css'

/** The campaign's pictures, already resolved to URLs: `mobile` and `inWorld` fall back to `desktop`. */
export type CampaignBannerArt = { desktop: string; mobile?: string; inWorld?: string }

/** The call to action: a link (`href`, with the host's `target` and `rel` for an external one) or a press. */
export type CampaignBannerCta = {
  label: string
  href?: string
  target?: string
  rel?: string
  onPress?: (event: MouseEvent<HTMLElement>) => void
}

export type CampaignBannerProps = {
  art: CampaignBannerArt
  /** The art's text alternative: the campaign's lettering is in the picture. */
  alt: string
  cta?: CampaignBannerCta
  ctaSide?: 'left' | 'right'
  /** A `#rrggbb` fill behind the art where it does not cover. */
  background?: string
  /**
   * `web`: the Shop's full-bleed hero, 1920 by 300 (a square below 768px), its art the page's largest paint.
   * `inWorld`: the in-world Shop's 1321 by 228 banner, rounded as its cards, the action centred on its side.
   */
  variant?: 'web' | 'inWorld'
  className?: string
  testId?: string
}

const HEX = /^#[0-9a-f]{6}$/i

function Cta({ cta, variant, testId }: { cta: CampaignBannerCta; variant: 'web' | 'inWorld'; testId: string }) {
  const link = cta.href != null ? { href: cta.href, target: cta.target, rel: cta.rel } : null
  const common = { onClick: cta.onPress, 'data-testid': `${testId}-cta` }
  if (variant === 'web')
    return link ? (
      <Button {...link} {...common} size="lg">
        {cta.label}
      </Button>
    ) : (
      <Button {...common} size="lg">
        {cta.label}
      </Button>
    )
  // The design's chevron after the label, decorative: the label alone names the action.
  const content = (
    <>
      {cta.label}
      <GeneralRightArrow size={16} aria-hidden="true" focusable="false" />
    </>
  )
  return link ? (
    <Button {...link} {...common} appearance="hud" variant="primary" size="dialog" className={styles.hudCta}>
      {content}
    </Button>
  ) : (
    <Button {...common} appearance="hud" variant="primary" size="dialog" className={styles.hudCta}>
      {content}
    </Button>
  )
}

/** A campaign's banner: its art (lettering included) with an optional call to action over it. */
export function CampaignBanner({
  art,
  alt,
  cta,
  ctaSide = 'right',
  background,
  variant = 'web',
  className,
  testId = 'campaign-banner'
}: CampaignBannerProps) {
  const vars: Record<string, string> = {}
  if (background && HEX.test(background)) vars['--campaign-bg'] = background
  // The web hero's sides past the art's own width are a blurred copy of it (CampaignBanner.module.css).
  if (variant === 'web') vars['--campaign-art'] = `url(${JSON.stringify(art.desktop)})`
  const style = Object.keys(vars).length > 0 ? (vars as CSSProperties) : undefined
  return (
    <section
      className={[styles.banner, className].filter(Boolean).join(' ')}
      data-testid={testId}
      data-variant={variant}
      data-side={ctaSide}
      style={style}
    >
      {variant === 'web' ? (
        <picture className={styles.art}>
          <source media="(max-width: 768px)" srcSet={art.mobile || art.desktop} width={1170} height={1170} />
          <img src={art.desktop} alt={alt} width={1920} height={300} fetchPriority="high" decoding="async" />
        </picture>
      ) : (
        <img className={styles.art} src={art.inWorld || art.desktop} alt={alt} width={1321} height={228} decoding="async" />
      )}
      {cta != null && (
        <div className={styles.action}>
          <Cta cta={cta} variant={variant} testId={testId} />
        </div>
      )}
    </section>
  )
}
