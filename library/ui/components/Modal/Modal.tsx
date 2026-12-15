import { useEffect, useId, useRef, useState } from 'react'
import type { DialogHTMLAttributes, ReactNode, RefObject } from 'react'
import { CheckboxLabel } from '../CheckboxLabel/CheckboxLabel'
import type { CheckboxLabelProps } from '../CheckboxLabel/CheckboxLabel'
import { NavArrow } from '../NavArrow/NavArrow'
import { CloseButton } from '../CloseButton/CloseButton'
import { useMobileDialogMotion } from './useMobileDialogMotion'
import styles from './Modal.module.css'
import {
  InsideModalProvider,
  ModalPortalContext,
  useOverlayLayer
} from '../Tooltip/ModalPortalContext'

type ModalCommonProps = Omit<
  DialogHTMLAttributes<HTMLDialogElement>,
  | 'title'
  | 'children'
  | 'open'
  | 'onClose'
  | 'onCancel'
  | 'onPointerDown'
  | 'onClick'
  | 'aria-labelledby'
> & {
  title: ReactNode
  /** A closed dialog keeps its children mounted without locking scroll or taking focus. */
  open?: boolean
  children?: ReactNode
  /** Called when the reader closes the dialog. The caller then stops rendering it. */
  onClose: () => void
  /**
   * `false` while the dialog must stay open, for example during a request: Escape, the close button
   * and a press on the backdrop then do nothing. Defaults to `true`.
   */
  dismissible?: boolean
  /**
   * `false` keeps the dialog open on a press on the backdrop, so a stray click does not discard a
   * form; Escape and the close button still close it. Defaults to `true`.
   */
  closeOnBackdrop?: boolean
  /** A checkout approval may require an explicit Cancel from the reader. */
  closeOnEscape?: boolean
  /** Where focus goes when the dialog closes. Defaults to the element that had focus when it opened. */
  returnFocusRef?: RefObject<HTMLElement | null>
  /** Where focus goes if the opener or designated return element was removed while open. */
  returnFocusFallbackRef?: RefObject<HTMLElement | null>
  /** The element that takes focus when the dialog opens. Defaults to the first control inside. */
  initialFocusRef?: RefObject<HTMLElement | null>
  /**
   * Not in Figma: the focus the dialog takes as it opens (`initialFocusRef`'s element, or the first control) draws no
   * focus ring. For a dialog a pointer press opened where this page could not see it, such as in another frame, so the
   * browser would take that first focus for the keyboard's. Later focus moves ring as usual.
   */
  quietFocus?: boolean
}

type FramedProps = {
  /**
   * `gallery` fills the screen on a phone and is a centered media surface on a desktop. `drawer`
   * is a side panel at the right edge, full height and up to 360px wide (85% of a phone), its
   * title at the top beside the close button and the children below, start-aligned. `sheet` anchors a scrollable filter panel to the bottom. `detail` is
   * an 880px card for an event or place detail: `image` is the cover, edge to edge on top, and the
   * children follow without padding; on a phone it is a full-height sheet below the 64px site
   * header. `scene` is the same card on the purple scene gradient with 24px corners and a glow,
   * 680px to 880px wide with the viewport (decentraland.org's place card). `gallery`, `detail` and
   * `scene` keep the title out of view, so the content draws its own visible heading. `list` is
   * a start-aligned card on the Sites gradient that fills the screen on a phone. Its column
   * lets an overflowing child list shrink and scroll while the heading and other controls stay in view.
   * `titled` is Figma's `web-modal` with its title bar (`web-modal/parts/title-bar`): the title start-aligned in a
   * 64px bar with the close button at its end and a line under it, on Brand/Purple Dark under the Modal Glow; the
   * children follow 48px below, 24px from the sides and the bottom, start-aligned.
   * `purchase` is Figma's `shop-purchase-modal` with its `shop-modal-header`: the same surface with a line along its top
   * edge, 12px of padding on top and 16px at the sides; the header holds the start-aligned title, the close button at
   * its end and the subtitle under them, over a line. The children and the actions follow 32px apart, the actions 16px
   * from the bottom (the children 32px from it when there are no actions), start-aligned.
   */
  layout?:
    'message' | 'gallery' | 'drawer' | 'sheet' | 'detail' | 'scene' | 'list' | 'titled' | 'purchase'
  /**
   * For `detail` and `scene`, render the dialog open in the initial document with its title as the
   * page's h1. A `scene` stays in the page flow below 600px. A `detail` opens modal on every viewport.
   */
  pageContent?: boolean
  /** Keeps the title out of view. It still names the dialog. */
  titleHidden?: boolean
  /** The body text. It is the dialog's description. */
  description?: ReactNode
  /**
   * `titled` and `purchase` only: a second line under the title, inside the title bar, in the secondary text on the
   * brand surface, 4px under it (the title bar's balance line, such as "My Credits Balance:" and its price): body/md in
   * `titled`, body/sm-strong in `purchase`. Ignored by the other layouts.
   */
  subtitle?: ReactNode
  /**
   * `purchase` only: a 32px icon before the title, such as the check of a completed purchase (`shop-modal-header`
   * icon=success). It is decorative: the title says what happened.
   */
  titleIcon?: ReactNode
  /**
   * A picture or illustration above the title. A decorative one has an empty `alt`. In `detail`
   * and `scene` it is the cover, and may carry the text and actions drawn over it.
   */
  image?: ReactNode
  checkbox?: CheckboxLabelProps
  /** One or two actions, such as Buttons, the main one last. */
  actions?: ReactNode
  divider?: boolean
  /** Shows the close button in the corner. Defaults to `true`; without it an action must close the dialog. */
  closeButton?: boolean
  closeLabel?: string
  /** A routable detail fills the phone viewport and uses this localized back control. */
  mobileBackLabel?: string
  /** Uses the desktop cover close. Without a focused trigger, a desktop detail opens with focus on its title. */
  desktopDetailClose?: 'cover'
  /**
   * `message` only, opt-in. `web` is Figma's `web-modal` without a title bar: 600px wide (the screen less 32px on a
   * phone), a 1px White 10 line along its top edge on Brand/Purple Dark under the Modal Glow, 48px of padding on top
   * and 32px at the sides and the bottom, and a single action that spans the content. `explorer` is Figma's
   * `explorer-modal` without a title bar: 600px wide, 24px corners on the same glow, 48px above and below and 64px at
   * the sides, the image 16px over a heading/3 title, the body/md description 32px under it and the actions 42px
   * under that, two of the same width 24px apart. Without it the message card keeps its 560px size.
   */
  variant?: 'web' | 'explorer'
}

/** A dialog without the framed layouts' parts. */
type BareProps = {
  /**
   * Not in Figma: no surface, title, close button, text or actions of its own. The dialog covers the viewport and is
   * transparent over a transparent backdrop, so its children draw the scrim and the panel (the Play host's shell
   * dialogs draw the Explorer HUD's panels at the HUD's scale in it). The title still names the dialog, out of view.
   * It fades in as it opens, except under reduced motion.
   */
  layout: 'bare'
  pageContent?: never
  titleHidden?: never
  description?: never
  subtitle?: never
  titleIcon?: never
  image?: never
  checkbox?: never
  actions?: never
  divider?: never
  closeButton?: never
  closeLabel?: never
  mobileBackLabel?: never
  desktopDetailClose?: never
  variant?: never
}

export type ModalProps = ModalCommonProps & (FramedProps | BareProps)

// The width below which a `pageContent` dialog sits in the page instead of above it. Modal.module.css
// repeats it for the in-page and pre-hydration styles; change the three together.
const PAGE_ON_PHONE = '(max-width: 599.95px)'
const DETAIL_DESKTOP = '(min-width: 768px)'
const nativeDialogs = new Set<HTMLDialogElement>()

function isOutside(dialog: HTMLDialogElement, x: number, y: number) {
  const box = dialog.getBoundingClientRect()
  return x < box.left || x > box.right || y < box.top || y > box.bottom
}

// A browser without modal dialogs still shows and hides the dialog; only the inert page is lost.
function show(dialog: HTMLDialogElement, mobileBack: HTMLButtonElement | null) {
  if (dialog.open) return
  if (typeof dialog.showModal === 'function') {
    dialog.showModal()
    // Native focus lands on Back when it is the first visible control. Keep it first in the Tab order.
    if (mobileBack && document.activeElement === mobileBack) {
      dialog.focus({ preventScroll: true })
    }
  } else dialog.setAttribute('open', '')
  nativeDialogs.add(dialog)
}

// Shown in the page flow: not modal, so the page stays interactive and scrolls.
function showInPage(dialog: HTMLDialogElement) {
  if (dialog.open) return
  if (typeof dialog.show === 'function') dialog.show()
  else dialog.setAttribute('open', '')
}

function hide(dialog: HTMLDialogElement) {
  nativeDialogs.delete(dialog)
  if (!dialog.open) return
  if (typeof dialog.close === 'function') dialog.close()
  else dialog.removeAttribute('open')
}

/**
 * A modal dialog: a native `<dialog>` shown with `showModal()` while it is mounted. The browser
 * moves focus inside, keeps Tab inside and makes the page behind inert; the page does not scroll
 * behind it. Escape, the close button and a press on the backdrop call `onClose`, and focus returns
 * to where it was. The caller renders it only while it is open.
 */
export function Modal({
  title,
  layout = 'message',
  open = true,
  pageContent = false,
  titleHidden = false,
  description,
  subtitle,
  titleIcon,
  children,
  image,
  checkbox,
  actions,
  divider = false,
  onClose,
  dismissible = true,
  closeOnBackdrop = true,
  closeOnEscape = true,
  closeButton = true,
  closeLabel = 'Close',
  mobileBackLabel,
  desktopDetailClose,
  returnFocusRef,
  returnFocusFallbackRef,
  initialFocusRef,
  quietFocus = false,
  variant,
  className,
  onKeyDown,
  'aria-describedby': describedBy,
  ...rest
}: ModalProps) {
  const [dialog, setDialog] = useState<HTMLDialogElement | null>(null)
  // Overlays open inside this dialog: Escape closes the last one first.
  const { layer: modal, dismissTop: dismissOverlay } = useOverlayLayer(dialog)
  const dismissLayer = () => {
    if (!dismissOverlay() && closeOnEscape) dismiss()
  }
  const mobileBackRef = useRef<HTMLButtonElement>(null)
  const pressedOutside = useRef(false)
  // Set when a forced close only dismissed an overlay: the control to focus again once the dialog reopens.
  const reopenAfterCancel = useRef<{ focus: HTMLElement | null } | null>(null)
  const titleId = useId()
  const titleRef = useRef<HTMLHeadingElement>(null)
  const descriptionId = useId()
  const dismiss = () => {
    if (dismissible) leave(onClose)
  }

  const inPage = pageContent && layout === 'scene'
  const detailed = layout === 'detail' || layout === 'scene'
  const serverOpen = pageContent && detailed
  const desktopCoverClose = layout === 'detail' && desktopDetailClose === 'cover'
  const titled = layout === 'titled'
  const bare = layout === 'bare'
  const purchase = layout === 'purchase'
  // The titled layout keeps its actions in the content column, 32px under the rest, as its design does.
  const actionRow =
    actions != null ? (
      <div className={styles.actions}>
        {divider ? <hr className={styles.divider} /> : null}
        <div className={styles.buttons}>{actions}</div>
      </div>
    ) : null
  // A page's own card names the page too, so its title is the page's main heading.
  const Heading = serverOpen ? 'h1' : 'h2'
  const heading = (
    <Heading
      id={titleId}
      ref={desktopCoverClose ? titleRef : undefined}
      className={styles.title}
      data-hidden={titleHidden || layout === 'gallery' || detailed || bare || undefined}
    >
      {title}
    </Heading>
  )

  // Read as the dialog opens, so a change while it is open does not reopen it.
  const quiet = useRef(quietFocus)
  useEffect(() => {
    quiet.current = quietFocus
  })

  useEffect(() => {
    if (!dialog || !open) return
    const opener = document.activeElement instanceof HTMLElement ? document.activeElement : null
    const returnTo = returnFocusRef?.current ?? opener
    const title = titleRef.current
    const root = document.documentElement
    const { overflow, paddingRight } = root.style
    let modal = false
    const unlock = () => {
      root.style.overflow = overflow
      root.style.paddingRight = paddingRight
    }
    const phone =
      inPage && typeof window.matchMedia === 'function' ? window.matchMedia(PAGE_ON_PHONE) : null
    // A page dialog arrives shown in the page (server-rendered `open`); above a phone it is reopened modal.
    const place = () => {
      if (phone?.matches) {
        if (modal) hide(dialog)
        modal = false
        unlock()
        showInPage(dialog)
        return
      }
      if (modal) return
      if (serverOpen) hide(dialog)
      modal = true
      // The scrollbar's width becomes padding, so hiding it does not shift the page.
      const scrollbar = window.innerWidth - root.clientWidth
      root.style.overflow = 'hidden'
      if (scrollbar > 0) root.style.paddingRight = `${scrollbar}px`
      const initialFocus = initialFocusRef?.current
      const focusTitle =
        !initialFocus &&
        title &&
        (!opener || opener === document.body || opener === root) &&
        window.matchMedia?.(DETAIL_DESKTOP).matches
      if (focusTitle) {
        title.tabIndex = -1
        title.setAttribute('autofocus', '')
      }
      show(dialog, mobileBackRef.current)
      if (focusTitle) {
        title.removeAttribute('autofocus')
        if (document.activeElement !== title) title.focus({ preventScroll: true })
        return
      }
      // Showing moved the focus in already: a quiet first focus takes it again without a ring.
      const target =
        initialFocus ??
        (quiet.current &&
        document.activeElement instanceof HTMLElement &&
        dialog.contains(document.activeElement)
          ? document.activeElement
          : null)
      if (!target) return
      if (quiet.current) {
        if (document.activeElement === target) target.blur()
        target.focus({ focusVisible: false } as FocusOptions)
      } else target.focus()
    }
    place()
    phone?.addEventListener('change', place)
    return () => {
      phone?.removeEventListener('change', place)
      hide(dialog)
      title?.removeAttribute('tabindex')
      unlock()
      const target = returnTo?.isConnected ? returnTo : returnFocusFallbackRef?.current
      if (target?.isConnected) target.focus()
    }
  }, [dialog, returnFocusRef, returnFocusFallbackRef, initialFocusRef, inPage, open, serverOpen])

  useEffect(() => {
    if (!dialog || !open) return
    // Escape pressed with focus outside the dialog (an in-page dialog, or a removed control that left
    // focus on the body) still closes the dialog's top overlay.
    const dismissFromOutside = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented) return
      if (event.target instanceof Node && dialog.contains(event.target)) return
      const top = Array.from(nativeDialogs)
        .filter((candidate) => candidate.open)
        .at(-1)
      const inFlow = inPage && window.matchMedia?.(PAGE_ON_PHONE).matches
      if (top ? top !== dialog : !inFlow) return
      if (dismissOverlay()) event.preventDefault()
    }
    document.addEventListener('keydown', dismissFromOutside)
    return () => document.removeEventListener('keydown', dismissFromOutside)
  }, [dialog, open, dismissOverlay, inPage])

  const leave = useMobileDialogMotion(dialog, open, !dismissible)
  const describedByIds = [description != null ? descriptionId : undefined, describedBy]
    .filter(Boolean)
    .join(' ')

  // A subtitle React would render as nothing (a boolean from `cond && …`, or an empty string) leaves the bar as it is
  // without one; 0 is a real line (a zero balance).
  const hasSubtitle = subtitle != null && typeof subtitle !== 'boolean' && subtitle !== ''
  return (
    <dialog
      {...rest}
      ref={setDialog}
      className={[styles.root, className].filter(Boolean).join(' ')}
      data-layout={layout === 'message' ? undefined : layout}
      data-variant={(layout === 'message' && variant) || undefined}
      data-page={serverOpen || undefined}
      data-mobile-navigation={(layout === 'detail' && Boolean(mobileBackLabel)) || undefined}
      // The purchase card ends 16px under its actions and 32px under its children without them.
      data-actions={(purchase && actions != null) || undefined}
      // A page dialog is server-rendered shown; the effect then decides between the page and the top layer.
      open={(open && serverOpen) || undefined}
      aria-labelledby={titleId}
      aria-describedby={describedByIds || undefined}
      onKeyDown={(event) => {
        onKeyDown?.(event)
        if (event.defaultPrevented) return
        if (event.key === 'Escape') {
          event.preventDefault()
          dismissLayer()
        } else if (event.key === 'Tab' && typeof event.currentTarget.showModal !== 'function') {
          // A browser without showModal still needs to wrap focus between the visible controls.
          const controls = event.currentTarget.querySelectorAll<HTMLElement>(
            'a[href], button:not([disabled]), input:not([disabled]), [tabindex]:not([tabindex="-1"])'
          )
          const first = controls[0]
          const last = controls[controls.length - 1]
          const edge = event.shiftKey ? first : last
          const wrapTo = event.shiftKey ? last : first
          if (edge && document.activeElement === edge && wrapTo) {
            event.preventDefault()
            wrapTo.focus()
          }
        }
      }}
      onCancel={(event) => {
        if (event.target !== event.currentTarget) return
        if (event.cancelable) {
          event.preventDefault()
          dismissLayer()
        } else {
          const focused =
            document.activeElement instanceof HTMLElement ? document.activeElement : null
          reopenAfterCancel.current = dismissOverlay() ? { focus: focused } : null
        }
      }}
      // A close the browser forces (a repeated Escape, a back gesture) cannot be refused: show the
      // dialog again while it must stay open, otherwise let the caller follow.
      onClose={(event) => {
        if (event.target !== event.currentTarget) return
        const dialog = event.currentTarget
        const reopen = reopenAfterCancel.current
        reopenAfterCancel.current = null
        // The event arrives a task later: a dialog already shown again has nothing to follow.
        if (!open || dialog.open) return
        nativeDialogs.delete(dialog)
        // A forced close that only dismissed an overlay keeps the dialog open.
        if (!reopen && dismissible && closeOnEscape) dismiss()
        else {
          show(dialog, mobileBackRef.current)
          // Showing again moves focus to the dialog's first control; put it back where it was.
          const focus = reopen?.focus
          if (focus?.isConnected && dialog.contains(focus)) focus.focus()
        }
      }}
      onPointerDown={(event) => {
        pressedOutside.current =
          event.target === event.currentTarget &&
          isOutside(event.currentTarget, event.clientX, event.clientY)
      }}
      onClick={(event) => {
        // Only a press and a release both on the backdrop: a drag out of the dialog keeps it open.
        const fromOutside = pressedOutside.current
        pressedOutside.current = false
        if (!closeOnBackdrop || event.target !== event.currentTarget || !fromOutside) return
        if (isOutside(event.currentTarget, event.clientX, event.clientY)) dismiss()
      }}
    >
      <ModalPortalContext.Provider value={modal}>
        <InsideModalProvider value>
          {desktopCoverClose ? heading : null}
          {titled ? (
            <div className={styles.titleBar}>
              {hasSubtitle ? (
                <div className={styles.titleGroup}>
                  {heading}
                  <div className={styles.subtitle}>{subtitle}</div>
                </div>
              ) : (
                heading
              )}
              {closeButton ? (
                <CloseButton
                  variant="thick"
                  aria-label={closeLabel}
                  onClick={dismiss}
                  disabled={!dismissible}
                />
              ) : null}
            </div>
          ) : purchase ? (
            <div className={styles.purchaseHeader}>
              <div className={styles.titleRow}>
                {titleIcon != null ? (
                  <span className={styles.titleIcon} aria-hidden="true">
                    {titleIcon}
                  </span>
                ) : null}
                {heading}
                {closeButton ? (
                  <CloseButton
                    variant="thick"
                    aria-label={closeLabel}
                    onClick={dismiss}
                    disabled={!dismissible}
                  />
                ) : null}
              </div>
              {hasSubtitle ? <div className={styles.subtitle}>{subtitle}</div> : null}
            </div>
          ) : closeButton && !bare ? (
            <CloseButton
              {...(detailed
                ? ({
                    variant: 'filled',
                    appearance: desktopCoverClose ? 'desktop-cover' : undefined
                  } as const)
                : layout === 'sheet'
                  ? ({ variant: 'thick', size: 'lg' } as const)
                  : layout === 'message'
                    ? ({ variant: 'thick' } as const)
                    : ({ variant: 'plain' } as const))}
              className={styles.close}
              aria-label={closeLabel}
              onClick={dismiss}
              disabled={!dismissible}
            />
          ) : null}
          {layout === 'detail' && mobileBackLabel && closeButton ? (
            <NavArrow
              ref={mobileBackRef}
              direction="left"
              appearance="none"
              viewport="mobile"
              className={styles.mobileBack}
              aria-label={mobileBackLabel}
              onClick={dismiss}
              disabled={!dismissible}
            />
          ) : null}
          {/* A cover carries its own visible title, so the hidden one is read first, before it. */}
          {detailed && !desktopCoverClose ? heading : null}
          {image != null ? <div className={styles.image}>{image}</div> : null}
          <div className={styles.body}>
            {(detailed || titled || purchase) && description == null ? null : (
              <div className={styles.text}>
                {detailed || titled || purchase ? null : heading}
                {description != null ? (
                  <div id={descriptionId} className={styles.description}>
                    {description}
                  </div>
                ) : null}
              </div>
            )}
            {children != null ? <div className={styles.content}>{children}</div> : null}
            {checkbox ? (
              <div className={styles.checkbox}>
                <CheckboxLabel {...checkbox} />
              </div>
            ) : null}
            {titled ? actionRow : null}
          </div>
          {titled ? null : actionRow}
        </InsideModalProvider>
      </ModalPortalContext.Provider>
    </dialog>
  )
}
