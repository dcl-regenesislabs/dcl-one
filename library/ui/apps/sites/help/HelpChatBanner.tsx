import { Button, CopyFeedback } from '@dcl/one-ui'
import { useCallback, useId, useLayoutEffect, useRef, type ReactNode } from 'react'
import helpGirl from '../assets/help/help_girl.webp'
import { AnimatedBackground } from '../../../components/AnimatedBackground/AnimatedBackground'
import styles from './HelpChatBanner.module.css'

type EmailAction = {
  address: string
  label: string
  copyLabel: string
  copiedLabel: string
  copySuccessAnnouncement: string
  copyFailureAnnouncement: string
  copyFailureHint: string
}

type HelpChatBannerProps = {
  title: string
  subtitle: ReactNode
  actionLabel: string
} & (
  | { onAction: () => void; emailAction?: never }
  | { onAction?: () => void; emailAction: EmailAction }
)

/** The banner that stays at the bottom of the help center and opens the support chat. */
function HelpChatBanner({
  title,
  subtitle,
  actionLabel,
  onAction,
  emailAction
}: HelpChatBannerProps) {
  const titleId = useId()
  const emailLink = useRef<HTMLAnchorElement>(null)
  const chatHadFocus = useRef(false)
  const rememberChatFocus = useCallback((button: HTMLButtonElement | null) => {
    if (!button) return
    return () => {
      chatHadFocus.current = button.ownerDocument.activeElement === button
    }
  }, [])
  const hasChatAction = Boolean(onAction)
  useLayoutEffect(() => {
    if (!hasChatAction && chatHadFocus.current) emailLink.current?.focus()
    chatHadFocus.current = false
  }, [hasChatAction])

  return (
    <aside className={styles.root} aria-labelledby={titleId}>
      {!emailAction && (
        <div className={styles.backdrop}>
          <AnimatedBackground />
        </div>
      )}
      <div className={styles.texts}>
        <h2 id={titleId} className={styles.title}>
          {title}
        </h2>
        <p className={styles.subtitle} aria-live="polite">
          {subtitle}
        </p>
        {emailAction && (
          <div className={styles.emailActions}>
            <Button
              ref={emailLink}
              size="lg"
              variant="secondary"
              href={`mailto:${emailAction.address}`}
            >
              {emailAction.label}
            </Button>
            <CopyFeedback
              value={emailAction.address}
              copiedLabel={emailAction.copiedLabel}
              successAnnouncement={emailAction.copySuccessAnnouncement}
              errorAnnouncement={emailAction.copyFailureAnnouncement}
            >
              {(copy, state) => (
                <span className={styles.copyControl}>
                  <Button size="lg" variant="outline" onClick={copy}>
                    {emailAction.copyLabel}
                  </Button>
                  {state === 'failed' && (
                    <span aria-hidden="true">{emailAction.copyFailureHint}</span>
                  )}
                </span>
              )}
            </CopyFeedback>
          </div>
        )}
        {onAction && (
          <Button ref={rememberChatFocus} size="lg" className={styles.action} onClick={onAction}>
            {actionLabel}
          </Button>
        )}
      </div>
      {!emailAction && <img className={styles.image} src={helpGirl} alt="" aria-hidden="true" />}
    </aside>
  )
}

export { HelpChatBanner }
export type { HelpChatBannerProps }
