// The dialog that adds one link to the passport's links: a title and an address. It only hands the
// link back; the Links section saves it with the rest of its changes.

import { Button, FieldError } from '@dcl/one-ui'
import { useId, useState } from 'react'
import { ModalShell, TextInput, openPopup } from '../../design'
import { LINK_TITLE_MAX, isValidLinkUrl } from '@explorer-core/features/profile/profileFields'
import styles from './AddLinkModal.module.css'

export interface ProfileLink {
  title: string
  url: string
}

function AddLinkModal({ onAdd, onClose }: { onAdd: (link: ProfileLink) => void; onClose: () => void }): React.JSX.Element {
  const [title, setTitle] = useState('')
  const [url, setUrl] = useState('')
  const link = { title: title.trim(), url: url.trim() }
  // The passport draws a link as a real anchor, so only an address that opens can be added.
  const canAdd = link.title !== '' && isValidLinkUrl(link.url)
  // Half an address is not wrong yet: the mark and its reason wait until the field is left, or Enter
  // asks for a link that cannot be added, and then stay until the address is one.
  const [urlLeft, setUrlLeft] = useState(false)
  const urlRefused = urlLeft && link.url !== '' && !isValidLinkUrl(link.url)
  const hintId = useId()
  // Enter in a field is this dialog's key, taken whether or not the link can be added yet, so nothing
  // behind the dialog acts on the same press.
  const addOnEnter = (e: React.KeyboardEvent): void => {
    if (e.key !== 'Enter') return
    e.preventDefault()
    e.stopPropagation()
    if (canAdd) onAdd(link)
    else setUrlLeft(true)
  }

  return (
    <ModalShell
      title="Add Link"
      ariaLabel="Add Link"
      onClose={onClose}
      width={480}
      bodyClassName={styles.body}
      actionsEqual
      actions={[
        <Button key="cancel" appearance="hud" variant="secondary" onClick={onClose}>
          CANCEL
        </Button>,
        <Button key="save" appearance="hud" variant="primary" disabled={!canAdd} onClick={() => onAdd(link)}>
          SAVE
        </Button>
      ]}
    >
      <TextInput
        aria-label="Link title"
        variant="light"
        size="control"
        autoFocus
        value={title}
        onChange={setTitle}
        onKeyDown={addOnEnter}
        maxLength={LINK_TITLE_MAX}
        placeholder="Enter Link Title (E.g. Instagram)"
      />
      <TextInput
        aria-label="Link URL"
        variant="light"
        size="control"
        value={url}
        onChange={setUrl}
        onKeyDown={addOnEnter}
        onBlur={() => setUrlLeft(true)}
        invalid={urlRefused}
        aria-describedby={urlRefused ? hintId : undefined}
        placeholder="Enter URL"
      />
      {/* Why SAVE is held back, said as it happens. */}
      <div aria-live="polite">
        <FieldError id={hintId} surface="explorer">
          {urlRefused ? 'Enter a full address that starts with http:// or https://' : undefined}
        </FieldError>
      </div>
    </ModalShell>
  )
}

/** Ask for a link to add: resolves it, or null when the dialog is dismissed. */
export function askForLink(): Promise<ProfileLink | null> {
  return new Promise((resolve) => {
    let settled = false
    const settle = (link: ProfileLink | null): void => {
      if (settled) return
      settled = true
      resolve(link)
    }
    openPopup(
      (close) => (
        <AddLinkModal
          onClose={close}
          onAdd={(link) => {
            settle(link)
            close()
          }}
        />
      ),
      { onClose: () => settle(null) }
    )
  })
}
