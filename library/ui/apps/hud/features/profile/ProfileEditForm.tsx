// Own-profile editing, in place in the passport's Overview card: one editor for About Me and the info
// fields, one for the links, each opened by its section's pencil and closed by its own SAVE or CANCEL.
// A section drafts locally and saves once — the engine deploys a new profile version per save, so a
// field-by-field save would deploy eleven times for one visit.

import { Button, CharCounter, DateField, Dropdown, FieldLabel, GeneralLink } from '@dcl/one-ui'
import { useEffect, useId, useMemo, useRef, useState } from 'react'
import { Close, ControlButton, TextArea, TextInput } from '../../design'
import type { Profile, ProfileEdit, ProfileInfo } from '@explorer-core/engine/protocol'
import { FIELD_OPTIONS } from '@explorer-core/features/profile/profileFieldOptions'
import {
  DESCRIPTION_MAX,
  INFO_TEXT_MAX,
  MAX_LINKS,
  PROFILE_FIELDS,
  type ProfileField
} from '@explorer-core/features/profile/profileFields'
import { askForLink, type ProfileLink } from './AddLinkModal'
import { FIELD_ICONS } from './profileFieldIcons'
import passportStyles from './ProfilePassport.module.css'
import styles from './ProfileEditForm.module.css'

export interface ProfileEditorProps {
  profile: Profile
  saving: boolean
  /** This section's rejected save, kept beside the edits it did not store. */
  error: string | null
  /** Deploy what changed. Only that goes on the wire: the engine merges a partial update, so an
   *  untouched section is better left out than restated. */
  onSave: (edit: ProfileEdit) => void
  /** Leave the editor with nothing to save. */
  onDone: () => void
  /** CANCEL. The passport asks first when there are unsaved edits. */
  onCancel: () => void
  onDismissError: () => void
  /** Unsaved edits, so the passport can guard its close paths. */
  onDirtyChange: (dirty: boolean) => void
}

/** The option that stands for a choice the list does not have: picking it turns the field into a typed one. */
const OTHER = 'Other'

interface InfoDraft {
  description: string
  info: ProfileInfo
}

const infoDraftOf = (profile: Profile): InfoDraft => ({
  description: profile.description ?? '',
  info: { ...(profile.info ?? {}) }
})

/** Both sides go through the same normalization: comparing a trimmed draft against the profile's
 *  raw value made stored whitespace look like an edit nobody made. */
function infoEditOf(base: InfoDraft, draft: InfoDraft): ProfileEdit {
  const edit: ProfileEdit = {}
  if (draft.description.trim() !== base.description.trim()) edit.description = draft.description.trim()
  const info: ProfileInfo = {}
  for (const { key } of PROFILE_FIELDS) {
    const value = draft.info[key]?.trim() ?? ''
    if (value !== (base.info[key]?.trim() ?? '')) info[key] = value
  }
  if (Object.keys(info).length > 0) edit.infoPatch = info
  return edit
}

/** Links as they are saved: values trimmed, keys in a fixed order — so the comparison can't see a
 *  difference that is really just the shape the profile came in. */
const linksOf = (profile: Profile): ProfileLink[] =>
  (profile.links ?? []).map((l) => ({ title: (l.title ?? '').trim(), url: l.url.trim() }))

function SaveError({ error, onDismiss }: { error: string | null; onDismiss: () => void }): React.JSX.Element | null {
  if (error == null) return null
  return (
    <div className={styles.error} role="alert">
      <span>{error}</span>
      <ControlButton size="sm" aria-label="Dismiss error" onClick={onDismiss}>
        <Close size={14} />
      </ControlButton>
    </div>
  )
}

function EditActions({
  saving,
  canSave,
  links = false,
  onCancel,
  onSave
}: {
  saving: boolean
  canSave: boolean
  links?: boolean
  onCancel: () => void
  onSave: () => void
}): React.JSX.Element {
  return (
    <div className={links ? `${styles.actions} ${styles.actionsLinks}` : styles.actions}>
      <Button size="md" variant="text" className={styles.action} disabled={saving} onClick={onCancel}>
        CANCEL
      </Button>
      <Button size="md" variant="primary" className={styles.action} loading={saving} disabled={!canSave} onClick={onSave}>
        SAVE
      </Button>
    </div>
  )
}

function InfoCell({
  field,
  value,
  disabled,
  onChange,
  onDateValidity
}: {
  field: ProfileField
  value: string
  disabled: boolean
  onChange: (value: string) => void
  onDateValidity: (valid: boolean) => void
}): React.JSX.Element {
  const { key, label, kind } = field
  const options = FIELD_OPTIONS[key] ?? []
  // A choice the list does not have is typed: one the profile already holds (an older client's, or
  // one edited elsewhere), so opening the editor can't drop it, or what follows picking Other.
  const [typed, setTyped] = useState<false | 'stored' | 'picked'>(
    kind === 'select' && value !== '' && !options.includes(value) ? 'stored' : false
  )
  const FieldIcon = FIELD_ICONS[key]
  // The label above is the control's own: a click on it reaches the control, whichever of the three it is.
  const id = useId()
  // The clear mark leaves with the choice it clears, so the keyboard goes to the list that takes its place.
  const [cleared, setCleared] = useState(0)
  useEffect(() => {
    if (cleared > 0) document.getElementById(id)?.focus()
  }, [cleared, id])

  return (
    <div className={styles.cell}>
      <div className={styles.cellHead}>
        <FieldLabel variant="caps" htmlFor={id} icon={<FieldIcon size={20} />}>
          {label}
        </FieldLabel>
        {/* How a choice is taken back: the list has no blank entry. */}
        {kind === 'select' && (typed !== false || value !== '') && (
          <ControlButton
            size="xs"
            variant="solid"
            className={styles.clear}
            aria-label={`Clear ${label}`}
            disabled={disabled}
            onClick={() => {
              setTyped(false)
              onChange('')
              setCleared((n) => n + 1)
            }}
          >
            <Close size={14} strokeWidth={3} className={styles.clearIcon} />
          </ControlButton>
        )}
      </div>
      {kind === 'date' ? (
        <DateField
          entry="text"
          variant="light"
          fieldSize="control"
          id={id}
          label={label}
          value={value}
          onChange={onChange}
          onValidityChange={onDateValidity}
          error="Enter a date as DD/MM/YYYY"
          disabled={disabled}
        />
      ) : kind === 'select' && typed === false ? (
        <Dropdown
          className={styles.control}
          controlId={id}
          label={label}
          labelHidden
          placeholder="Select"
          value={value === '' ? null : value}
          options={options.map((o) => ({ value: o, label: o }))}
          onChange={(picked) => {
            if (picked !== OTHER) return onChange(picked)
            setTyped('picked')
            onChange('')
          }}
          disabled={disabled}
        />
      ) : (
        <TextInput
          className={styles.control}
          id={id}
          variant="light"
          size="control"
          autoFocus={typed === 'picked'}
          value={value}
          onChange={onChange}
          maxLength={INFO_TEXT_MAX}
          placeholder="Write here"
          disabled={disabled}
        />
      )}
    </div>
  )
}

/** An editor takes the place of the pencil that opened it, so it takes the keyboard as it appears. */
function useFocusOnOpen(): React.RefObject<HTMLElement | null> {
  const root = useRef<HTMLElement>(null)
  useEffect(() => {
    root.current?.focus({ preventScroll: true })
  }, [])
  return root
}

/** Dismissing the error removes the button that was pressed: the keyboard stays in the editor. */
const dismissInto = (root: React.RefObject<HTMLElement | null>, dismiss: () => void) => (): void => {
  dismiss()
  root.current?.focus({ preventScroll: true })
}

/** A link in the editor: `id` tells two links with the same title and address apart while they are drawn. */
type LinkDraft = ProfileLink & { id: number }

/** About Me and the info fields, in place of their read-only text. */
export function ProfileInfoEditor({
  profile,
  saving,
  error,
  onSave,
  onDone,
  onCancel,
  onDismissError,
  onDirtyChange
}: ProfileEditorProps): React.JSX.Element {
  const root = useFocusOnOpen()
  const [base] = useState(() => infoDraftOf(profile))
  const [draft, setDraft] = useState(base)
  const [dateValid, setDateValid] = useState(true)
  const edit = useMemo(() => infoEditOf(base, draft), [base, draft])
  const dirty = Object.keys(edit).length > 0
  // Primitive deps only: `edit` is a fresh object every keystroke, so depending on it here would
  // re-notify the passport on every render.
  useEffect(() => {
    onDirtyChange(dirty)
  }, [dirty, onDirtyChange])

  const setInfo = (key: keyof ProfileInfo, value: string): void =>
    setDraft((d) => ({ ...d, info: { ...d.info, [key]: value } }))

  return (
    <section ref={root} tabIndex={-1} className={styles.editor} aria-label="Edit profile">
      <SaveError error={error} onDismiss={dismissInto(root, onDismissError)} />
      <p className={styles.help}>Use this space to describe yourself in a few words.</p>
      <div className={styles.about}>
        <TextArea
          className={styles.aboutField}
          aria-label="About me"
          variant="light"
          size="control"
          resize="none"
          value={draft.description}
          onChange={(description) => setDraft((d) => ({ ...d, description }))}
          maxLength={DESCRIPTION_MAX}
          disabled={saving}
          placeholder="Write about you"
        />
        <CharCounter className={styles.aboutCount} current={draft.description.length} max={DESCRIPTION_MAX} />
      </div>

      <div className={styles.grid}>
        {PROFILE_FIELDS.map((field) => (
          <InfoCell
            key={field.key}
            field={field}
            value={draft.info[field.key] ?? ''}
            disabled={saving}
            onChange={(value) => setInfo(field.key, value)}
            onDateValidity={setDateValid}
          />
        ))}
      </div>

      {/* SAVE with nothing changed leaves the editor without deploying a profile version. */}
      <EditActions saving={saving} canSave={dateValid} onCancel={onCancel} onSave={() => (dirty ? onSave(edit) : onDone())} />
    </section>
  )
}

/** The links, each with a way to remove it, and a way to add one. A link is not edited in place. */
export function ProfileLinksEditor({
  profile,
  saving,
  error,
  onSave,
  onDone,
  onCancel,
  onDismissError,
  onDirtyChange
}: ProfileEditorProps): React.JSX.Element {
  const root = useFocusOnOpen()
  const [base] = useState(() => linksOf(profile))
  const nextId = useRef(0)
  const [drafts, setDrafts] = useState<LinkDraft[]>(() => base.map((link) => ({ ...link, id: nextId.current++ })))
  const links = drafts.map(({ title, url }) => ({ title, url }))
  const dirty = JSON.stringify(links) !== JSON.stringify(base)
  useEffect(() => {
    onDirtyChange(dirty)
  }, [dirty, onDirtyChange])

  // A remove mark leaves with its link, and ADD leaves with the last link allowed: the keyboard goes to the
  // link now in that place, else the last one, else ADD.
  const list = useRef<HTMLDivElement>(null)
  const focusAt = useRef<number | null>(null)
  useEffect(() => {
    const at = focusAt.current
    focusAt.current = null
    if (at == null || list.current == null) return
    const removes = list.current.querySelectorAll<HTMLButtonElement>('button[aria-label^="Remove link"]')
    const next = removes[Math.min(at, removes.length - 1)] ?? list.current.querySelector<HTMLButtonElement>('button[aria-label="Add link"]')
    next?.focus()
  }, [drafts])
  const remove = (at: number): void => {
    focusAt.current = at
    setDrafts((current) => current.filter((_, i) => i !== at))
  }

  const add = async (): Promise<void> => {
    const link = await askForLink()
    if (link == null) return
    setDrafts((current) => {
      if (current.length >= MAX_LINKS) return current
      if (current.length + 1 === MAX_LINKS) focusAt.current = current.length
      return [...current, { ...link, id: nextId.current++ }]
    })
  }

  return (
    <section ref={root} tabIndex={-1} className={styles.editor} aria-label="Edit links">
      <SaveError error={error} onDismiss={dismissInto(root, onDismissError)} />
      <p className={styles.help}>
        Add a maximum of {MAX_LINKS} links to promote your personal website or social networks.
      </p>
      <div ref={list} className={passportStyles.links}>
        {drafts.map((link, i) => (
          <span key={link.id} className={styles.chip}>
            <GeneralLink size={20} className={styles.chipIcon} aria-hidden="true" />
            <span className={styles.chipTitle}>{link.title}</span>
            <ControlButton
              size="xs"
              variant="solid"
              className={styles.clear}
              // Named by its title, the one thing the chip shows; a link saved with none is told by its place.
              aria-label={`Remove link ${link.title || i + 1}`}
              disabled={saving}
              onClick={() => remove(i)}
            >
              <Close size={14} strokeWidth={3} className={styles.clearIcon} />
            </ControlButton>
          </span>
        ))}
        {drafts.length < MAX_LINKS && (
          <Button size="md" variant="text" className={styles.add} aria-label="Add link" disabled={saving} onClick={() => void add()}>
            + ADD
          </Button>
        )}
      </div>
      <EditActions links saving={saving} canSave onCancel={onCancel} onSave={() => (dirty ? onSave({ links }) : onDone())} />
    </section>
  )
}
