import { useId, useRef, useState, type CSSProperties, type DragEvent } from 'react'
import { GeneralWarningError } from '../../foundations/icons/general'
import { Button } from '../Button/Button'
import styles from './CoverUploader.module.css'

export type CoverUploaderProps = {
  /** The accessible name of the box, which opens the file picker. */
  label: string
  /** Called with the file the reader picked or dropped. The caller checks its type and size. */
  onSelect: (file: File) => void
  /** The picture shown, as a URL: the filled state. */
  image?: string | null
  title?: string
  description?: string
  /** The recommended size, under the description. */
  sizeHint?: string
  /** A message for a file the caller refused: the error state. */
  error?: string
  /** Shows Figma's edit button in the top-right corner, named by this text; it opens the picker too. */
  editLabel?: string
  /** The file types the picker offers, as the `accept` attribute takes them. */
  accept?: string
  disabled?: boolean
  /** Placement and size on the outermost element. The vertical uploader is 320 × 480 by default. */
  className?: string
}

/** Figma's general/gallery, the empty uploader's 48px picture. */
function GalleryIcon() {
  return (
    <svg viewBox="0 0 24 24" fill="currentColor" aria-hidden="true" focusable="false">
      <path d="M19.4355 7C19.4355 5.34315 18.0924 4 16.4355 4H7C5.34315 4 4 5.34315 4 7V16.4355C4 18.0924 5.34315 19.4355 7 19.4355H16.4355C18.0924 19.4355 19.4355 18.0924 19.4355 16.4355V7ZM21.4355 16.4355C21.4355 19.197 19.197 21.4355 16.4355 21.4355H7C4.23858 21.4355 2 19.197 2 16.4355V7C2 4.23858 4.23858 2 7 2H16.4355C19.197 2 21.4355 4.23858 21.4355 7V16.4355Z" />
      <path d="M16.8523 8.36488C16.8523 9.47599 15.9516 10.3767 14.8405 10.3767C13.7294 10.3767 12.8287 9.47599 12.8287 8.36488C12.8287 7.25378 13.7294 6.35305 14.8405 6.35305C15.9516 6.35305 16.8523 7.25378 16.8523 8.36488Z" />
      <path d="M7.58842 11.4326C8.25624 10.7146 9.3945 10.7186 10.0572 11.4414L17.4517 19.5058L17.0826 19.8437L16.7144 20.1816L9.31986 12.1171C9.0516 11.8245 8.59022 11.8226 8.31986 12.1132L3.4683 17.33L2.73588 16.6484L7.58842 11.4326Z" />
    </svg>
  )
}

/** Figma's general/edit, drawn 22px in the edit button. */
function EditIcon() {
  return (
    <svg viewBox="0 0 22 22" fill="currentColor" aria-hidden="true" focusable="false">
      <path d="M15.7314 1.83333C16.3397 1.83342 16.8888 2.06081 17.3192 2.41927L17.4966 2.5804L19.4155 4.49365C19.8672 4.94408 20.1667 5.5632 20.1667 6.26123C20.1666 6.95048 19.8733 7.56122 19.431 8.01009L19.4318 8.01091L16.7731 10.7404L16.7568 10.7241L7.37695 20.1667H1.83333V14.6393L12.6512 3.74984L12.7399 3.83773L13.9484 2.59749L13.9574 2.58936L13.9655 2.5804C14.4173 2.12994 15.036 1.83333 15.7314 1.83333ZM16.3198 3.76123C15.971 3.4134 15.4911 3.4134 15.1423 3.76123L13.6595 5.28223L16.756 8.36979L18.2388 6.84798C18.5657 6.52189 18.586 6.08078 18.2998 5.7404L18.2388 5.67367L16.3198 3.76123ZM3.5 18.5H6.68278L15.8405 9.28288L12.6569 6.10905L3.5 15.3262V18.5Z" />
    </svg>
  )
}

/**
 * Figma's cover-uploader, vertical: a dashed box that picks a picture on a click or takes one dropped on it. Empty
 * it shows the gallery icon and its texts; with `image` it shows the picture; with `error` it draws a red rim and
 * the message, over the picture when there is one. Dragging a file over it, or hovering it, is Figma's hover state.
 */
export function CoverUploader({
  label,
  onSelect,
  image,
  title,
  description,
  sizeHint,
  error,
  editLabel,
  accept,
  disabled = false,
  className
}: CoverUploaderProps) {
  const input = useRef<HTMLInputElement>(null)
  const errorId = useId()
  const [dragging, setDragging] = useState(false)
  const filled = typeof image === 'string' && image !== ''
  const failed = !!error?.trim()
  const state = failed ? 'error' : filled ? 'filled' : 'empty'
  const pick = () => {
    if (!disabled) input.current?.click()
  }
  const over = (event: DragEvent<HTMLDivElement>) => {
    if (disabled) return
    event.preventDefault()
    setDragging(true)
  }
  const drop = (event: DragEvent<HTMLDivElement>) => {
    event.preventDefault()
    setDragging(false)
    const file = event.dataTransfer.files[0]
    if (file && !disabled) onSelect(file)
  }
  return (
    <div
      className={[styles.root, className].filter(Boolean).join(' ')}
      data-state={state}
      data-filled={filled || undefined}
      data-dragging={dragging || undefined}
      data-disabled={disabled || undefined}
      style={
        filled ? ({ '--cover-image': `url(${JSON.stringify(image)})` } as CSSProperties) : undefined
      }
      onDragOver={over}
      onDragLeave={(event) => {
        // The drag also leaves the box's own children; only a pointer outside the box ends it.
        if (!event.currentTarget.contains(event.relatedTarget as Node | null)) setDragging(false)
      }}
      onDrop={drop}
    >
      {(!filled || failed) && (
        <svg className={styles.rim} aria-hidden="true" focusable="false">
          <rect />
        </svg>
      )}
      <button
        type="button"
        className={styles.pick}
        aria-label={label}
        aria-describedby={failed ? errorId : undefined}
        disabled={disabled}
        onClick={pick}
      >
        {(!filled || failed) && (
          <span className={styles.content}>
            {!filled && (
              <>
                <span className={styles.icon}>
                  <GalleryIcon />
                </span>
                {title && <span className={styles.title}>{title}</span>}
                {description && <span className={styles.description}>{description}</span>}
                {sizeHint && <span className={styles.hint}>{sizeHint}</span>}
              </>
            )}
            {failed && (
              <span className={styles.error}>
                <GeneralWarningError size={16} aria-hidden="true" focusable="false" />
                <span id={errorId}>{error}</span>
              </span>
            )}
          </span>
        )}
      </button>
      {editLabel && (
        <div className={styles.actions}>
          <Button
            iconOnly
            square="sm"
            variant="translucent"
            aria-label={editLabel}
            tooltip="top"
            disabled={disabled}
            onClick={pick}
          >
            <EditIcon />
          </Button>
        </div>
      )}
      <input
        ref={input}
        type="file"
        accept={accept}
        hidden
        tabIndex={-1}
        onChange={(event) => {
          const file = event.target.files?.[0]
          event.target.value = ''
          if (file) onSelect(file)
        }}
      />
    </div>
  )
}
