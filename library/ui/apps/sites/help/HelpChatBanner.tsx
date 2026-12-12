import {
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
  type ReactNode
} from 'react'
import helpGirl from '../assets/help/help_girl.webp'
import { AnimatedBackground } from '../../../components/AnimatedBackground/AnimatedBackground'
import { Button } from '../../../components/Button/Button'
import { CopyFeedback } from '../../../components/CopyFeedback/CopyFeedback'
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

type CopyEmailControlProps = {
  copy: () => void
  state: 'idle' | 'copied' | 'failed'
  copyLabel: string
  copiedLabel: string
  failureHint: string
}

/**
 * Copy email with its visible result on a line underneath, reserved at the failure hint's height so the banner never
 * changes size. CopyFeedback announces each result once, so the line stays out of the reading order; a failure stays
 * until a copy succeeds, since the visitor has to act on it, and describes the button meanwhile. The confirmation
 * leaves with CopyFeedback's.
 */
function CopyEmailControl({
  copy,
  state,
  copyLabel,
  copiedLabel,
  failureHint
}: CopyEmailControlProps) {
  const hintId = useId()
  const [shown, setShown] = useState<'copied' | 'failed' | null>(null)
  useEffect(() => {
    if (state !== 'idle') setShown(state)
    else setShown((current) => (current === 'copied' ? null : current))
  }, [state])

  return (
    <span className={styles.copyControl}>
      <Button
        size="lg"
        variant="outline"
        onClick={copy}
        aria-describedby={shown === 'failed' ? hintId : undefined}
      >
        {copyLabel}
      </Button>
      <span className={styles.copyHint} data-reserve={failureHint} aria-hidden="true">
        {shown && (
          <span id={hintId} className={styles.copyHintText}>
            {shown === 'copied' ? copiedLabel : failureHint}
          </span>
        )}
      </span>
    </span>
  )
}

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
              showTooltip={false}
              copiedLabel={emailAction.copiedLabel}
              successAnnouncement={emailAction.copySuccessAnnouncement}
              errorAnnouncement={emailAction.copyFailureAnnouncement}
            >
              {(copy, state) => (
                <CopyEmailControl
                  copy={copy}
                  state={state}
                  copyLabel={emailAction.copyLabel}
                  copiedLabel={emailAction.copiedLabel}
                  failureHint={emailAction.copyFailureHint}
                />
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
