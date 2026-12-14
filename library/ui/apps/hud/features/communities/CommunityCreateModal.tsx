// Create-a-Community and Edit Community form, as unity-explorer's CommunityCreationEdition panel: a
// NAME gate (create only), then profile picture, name*, membership, discoverability, description*
// and places, in that order. The form waits for the places (the user's own LANDs and Worlds, and
// the community's linked ones when editing) before it can be filled, as unity-explorer's does. Submits through the bridge (signed multipart POST or PUT, the
// picture as a file part) and waits for the answer: success opens the new community (create) or
// closes the form (edit), a refusal from the content check shows its findings, and any other
// failure is a toast with the form left as it was. An edit sends only what changed; only the owner
// can change the name, membership and discoverability.

import { Button, CharCounter, CoverUploader, Dropdown, FieldError, InputExplorerNames, MaskIcon, ScrollThumb, Spinner } from '@dcl/one-ui'
import { useEffect, useId, useRef, useState } from 'react'
import { registerCancelLayer } from '@explorer-core/lib/cancelLayers'
import { openPopup, showConfirm, showToast } from '../../design'
import type { Community, CommunityPlaceOption, CommunityPlaceOptionsMessage } from '@explorer-core/engine/protocol'
import closeIcon from '../../assets/events/close-icn-thin.png'
import verifiedIcon from '../../assets/communities/verified-outline.png'
import getANameArt from '../../assets/communities/get-a-name.png'
import type { CommunitySave, CreateCommunityInput, UpdateCommunityInput } from '../session/useEngineSession'
import { useSession } from '../session/SessionContext'
import { siteUrl } from '@hud-host'
import { withUtm } from '@explorer-core/lib/utm'
import styles from './CommunityCreateModal.module.css'

const MEMBERSHIP = [
  { value: 'public', label: 'Public', note: 'Anyone can become a member, view Community details, and join your Voice Streams' },
  { value: 'private', label: 'Private', note: 'Membership by request/invite; only Community description visible to non-members' }
] as const

const VISIBILITY = [
  { value: 'all', label: 'Publicly Listed' },
  { value: 'unlisted', label: 'Unlisted' }
] as const

const NAMES_URL = siteUrl('/marketplace/names/claim')
/** What the NAME gate's "World" links to: the blog's guide to Worlds. */
const worldsUrl = (): string => `${withUtm(siteUrl('/blog/about-decentraland/decentraland-worlds-your-own-virtual-space'))}&utm_campaign=communities`
const CONTENT_POLICY_URL = siteUrl('/content')
const CODE_OF_ETHICS_URL = siteUrl('/ethics')

// unity-explorer's limits (CreateOrEditCommunityPanel.prefab, CommunityCreationEditionController.cs),
// which are also the social service's.
const NAME_MAX = 30
const DESCRIPTION_MAX = 500
// As the design: a field takes text past its limit, and then shows this under it and blocks CREATE and SAVE.
const LIMIT_ERROR = 'Character limit reached'

/** The ids a field's count line gives its `aria-describedby`: the count, and the error while past the limit. */
function described(id: string, over: boolean): string {
  return over ? `${id}-count ${id}-error` : `${id}-count`
}

/** A field's count, and past its limit the error beside it, as the design draws them under the name and the
 *  description. The form shows it while the field is focused or past its limit (`.counted` in the module). */
function LimitLine({ id, length, max, over }: { id: string; length: number; max: number; over: boolean }): React.JSX.Element {
  return (
    <div className={styles.limitLine}>
      <CharCounter id={`${id}-count`} className={styles.limitCount} current={length} max={max} />
      <FieldError id={`${id}-error`} surface="explorer">
        {over ? LIMIT_ERROR : ''}
      </FieldError>
    </div>
  )
}
const MAX_IMAGE_BYTES = 512000
const MAX_IMAGE_PX = 512

const CREATE_ERROR = 'There was an error creating community. Please try again.'
const UPDATE_ERROR = 'There was an error updating community. Please try again.'
const IMAGE_GENERAL_ERROR = 'Invalid image file selected. Please check file type and size.'
const IMAGE_WEIGHT_ERROR = 'Selected image exceeds 500KB size limit.'
const IMAGE_RESOLUTION_ERROR = 'Selected image exceeds 512x512 px size limit.'
const PLACES_DROPDOWN_TITLE = 'Select LAND or World'

/** The ids to send, as unity-explorer's form collects them: lands first, then worlds. */
function placeIdsOf(places: CommunityPlaceOption[]): string[] {
  return [...places.filter((p) => !p.isWorld), ...places.filter((p) => p.isWorld)].map((p) => p.id)
}
const sameIds = (a: string[], b: string[]): boolean => a.length === b.length && a.every((id) => b.includes(id))

export type { CreateCommunityInput }

const openLink = (url: string): void => {
  window.open(url, '_blank', 'noopener')
}

/** unity-explorer's checks on a chosen picture: PNG or JPEG, at most 500 KB and 512×512 px. Resolves
 *  to the picture as a data URL, or to the message to show. The dimensions are read from the file
 *  itself, and only a picture that passes is read into a data URL, so a large photo is refused
 *  without being copied as text first. */
export async function readCommunityPicture(file: File): Promise<{ dataUrl: string } | { error: string }> {
  if (file.type !== 'image/png' && file.type !== 'image/jpeg') return { error: IMAGE_GENERAL_ERROR }
  const url = URL.createObjectURL(file)
  const size = await new Promise<{ w: number; h: number } | null>((resolve) => {
    const img = new Image()
    img.onload = () => resolve({ w: img.naturalWidth, h: img.naturalHeight })
    img.onerror = () => resolve(null)
    img.src = url
  }).finally(() => URL.revokeObjectURL(url))
  if (size == null) return { error: IMAGE_GENERAL_ERROR }
  const tooHeavy = file.size > MAX_IMAGE_BYTES
  const tooBig = size.w > MAX_IMAGE_PX || size.h > MAX_IMAGE_PX
  if (tooHeavy && tooBig) return { error: IMAGE_GENERAL_ERROR }
  if (tooHeavy) return { error: IMAGE_WEIGHT_ERROR }
  if (tooBig) return { error: IMAGE_RESOLUTION_ERROR }
  const dataUrl = await new Promise<string>((resolve, reject) => {
    const reader = new FileReader()
    reader.onload = () => resolve(typeof reader.result === 'string' ? reader.result : '')
    reader.onerror = () => reject(reader.error)
    reader.readAsDataURL(file)
  }).catch(() => null)
  return dataUrl == null ? { error: IMAGE_GENERAL_ERROR } : { dataUrl }
}

/** unity-explorer's text for the content check's findings: one line per field that has any. */
function issueLines(issues: { name: string[]; description: string[]; image: string[] }): string[] {
  const line = (label: string, tags: string[]): string | null => (tags.length > 0 ? `${label}: ${tags.map((t) => `[${t}]`).join(', ')}` : null)
  return [line('COMMUNITY NAME', issues.name), line('COMMUNITY IMAGE', issues.image), line('COMMUNITY DESCRIPTION', issues.description)].filter(
    (l): l is string => l != null
  )
}

export function CommunityCreateModal({
  canCreate,
  editing,
  save,
  placeOptions,
  onCreate,
  onUpdate,
  onClearSave,
  onSaved,
  onClose,
  onDirtyChange
}: {
  /** The user has a claimed NAME (community creation is gated behind one). Ignored when editing. */
  canCreate: boolean
  /** The community being edited; absent to create one. */
  editing?: Community
  /** The create or update in flight, or how it ended. */
  save: CommunitySave | null
  /** The places for the picker and, when editing, the linked ones; null while they load. */
  placeOptions: CommunityPlaceOptionsMessage | null
  onCreate: (input: CreateCommunityInput) => void
  onUpdate: (input: UpdateCommunityInput) => void
  /** Forget the outcome: back to the form. */
  onClearSave: () => void
  /** Saved (or nothing to save): close the form without asking. Gets the community's id. */
  onSaved: (id: string) => void
  onClose: () => void
  /** Announce entered details, so a stray backdrop click can't bin them. */
  onDirtyChange?: (dirty: boolean) => void
}): React.JSX.Element {
  // the values the form opens with: the community's when editing, unity-explorer's defaults otherwise
  const initial = useRef({
    name: editing?.name ?? '',
    description: editing?.description ?? '',
    privacy: (editing?.privacy === 'private' ? 'private' : 'public') as 'public' | 'private',
    visibility: (editing?.visibility === 'unlisted' ? 'unlisted' : 'all') as 'all' | 'unlisted'
  }).current
  const [name, setName] = useState(initial.name)
  const [description, setDescription] = useState(initial.description)
  const [privacy, setPrivacy] = useState(initial.privacy)
  const [visibility, setVisibility] = useState(initial.visibility)
  // a newly chosen picture (data URL); the current one shows until then
  const [pfp, setPfp] = useState<string | null>(null)
  const scroller = useRef<HTMLDivElement>(null)
  // the linked places (tags): the community's once its places arrive, none on create
  const [places, setPlaces] = useState<CommunityPlaceOption[]>([])
  const initialPlaceIds = useRef<string[]>([])
  const loadingPlaces = placeOptions == null
  const owned = placeOptions?.owned ?? []
  const linkedFailed = placeOptions?.linkedFailed === true
  useEffect(() => {
    if (placeOptions == null) return
    // unity-explorer's notice for each read that failed
    placeOptions.errors.forEach((e) => showToast(e, { tone: 'error' }))
    setPlaces(placeOptions.linked)
    initialPlaceIds.current = placeOptions.linked.map((p) => p.id)
  }, [placeOptions])
  // An open list shows in full. The shared Dropdown draws its list inside the field, so the scroller would cut
  // it at its edges: on opening, the scroller moves just enough to hold the whole list, and the CSS drops the
  // fade while a list is open. The list stays with its field when the form scrolls.
  // While a list is open it is also a cancel layer, as `@hud/design`'s Dropdown makes its own: the engine's
  // Cancel (key or gamepad) closes the list and not the form. This form's dropdowns take no `whileOpen`, so the
  // layer follows the list's `hidden`, and closes it through its own trigger.
  useEffect(() => {
    const area = scroller.current
    if (area == null) return
    const layers = new Map<HTMLElement, () => void>()
    const release = (list: HTMLElement) => {
      layers.get(list)?.()
      layers.delete(list)
    }
    const track = (list: HTMLElement) => {
      if (layers.has(list)) return
      layers.set(
        list,
        registerCancelLayer(() => {
          release(list)
          const trigger = area.querySelector<HTMLElement>(`[aria-controls="${CSS.escape(list.id)}"]`)
          if (trigger?.getAttribute('aria-expanded') === 'true') trigger.click()
        })
      )
    }
    const reveal = (list: HTMLElement) => {
      const box = area.getBoundingClientRect()
      const at = list.getBoundingClientRect()
      // the popup layer scales the form, and scrollTop counts unscaled pixels
      const scale = area.offsetHeight > 0 ? box.height / area.offsetHeight : 1
      if (at.bottom > box.bottom) area.scrollTop += Math.min(at.bottom - box.bottom, at.top - box.top) / scale
      else if (at.top < box.top) area.scrollTop -= (box.top - at.top) / scale
    }
    const watch = new MutationObserver((changes) => {
      for (const { target } of changes) {
        if (!(target instanceof HTMLElement) || target.getAttribute('role') !== 'listbox') continue
        if (target.hidden) release(target)
        else {
          reveal(target)
          track(target)
        }
      }
    })
    watch.observe(area, { subtree: true, attributes: true, attributeFilter: ['hidden'] })
    return () => {
      watch.disconnect()
      for (const list of [...layers.keys()]) release(list)
    }
  }, [loadingPlaces])
  const isEdit = editing != null
  // as unity-explorer: on edit only the owner may change the name, membership and discoverability
  const ownerFields = !isEdit || editing.role === 'owner'
  const shownPfp = pfp ?? editing?.thumbnail ?? null
  // The lengths of what is sent: the trimmed text, so trailing spaces neither count nor block.
  const nameLength = name.trim().length
  const descriptionLength = description.trim().length
  // A moderator cannot change the name, so a stored name past the limit does not block their SAVE.
  const nameOver = ownerFields && nameLength > NAME_MAX
  const descriptionOver = descriptionLength > DESCRIPTION_MAX
  const valid = name.trim() !== '' && description.trim() !== '' && !nameOver && !descriptionOver
  const baseId = useId()
  const ids = { name: `${baseId}-name`, description: `${baseId}-description` }
  const saving = save?.status === 'saving'
  const dirty =
    name.trim() !== initial.name.trim() ||
    description.trim() !== initial.description.trim() ||
    pfp != null ||
    privacy !== initial.privacy ||
    visibility !== initial.visibility ||
    !sameIds(places.map((p) => p.id), initialPlaceIds.current)
  const dirtyCb = useRef(onDirtyChange)
  dirtyCb.current = onDirtyChange
  useEffect(() => {
    dirtyCb.current?.(dirty)
    return () => dirtyCb.current?.(false)
  }, [dirty])

  // How the save ended: success closes the form; a plain failure is a toast and the form stays; a
  // refusal from the content check stays in `save` and is shown below.
  const result = save?.status === 'done' ? save.result : null
  const saved = useRef(onSaved)
  saved.current = onSaved
  useEffect(() => {
    if (result == null || result.moderation != null) return
    onClearSave()
    if (result.error != null) showToast(result.mode === 'update' ? UPDATE_ERROR : CREATE_ERROR, { tone: 'error' })
    else saved.current(result.id ?? '')
  }, [result, onClearSave])

  const pickPfp = (file: File): void => {
    void readCommunityPicture(file).then((picked) => {
      if ('error' in picked) showToast(picked.error, { tone: 'error' })
      else setPfp(picked.dataUrl)
    })
  }
  // as unity-explorer: on create every tag can go; on edit the owner may unlink any place, a
  // moderator only the places they own (which includes every place they just added)
  const removable = (p: CommunityPlaceOption): boolean => !isEdit || editing.role === 'owner' || owned.some((o) => o.id === p.id)
  const addPlace = (id: string): void => {
    const place = owned.find((o) => o.id === id)
    if (place != null && !places.some((p) => p.id === id)) setPlaces([...places, place])
  }
  const removePlace = (id: string): void => setPlaces(places.filter((p) => p.id !== id))

  const submit = (): void => {
    if (!valid || saving || loadingPlaces) return
    const placeIds = placeIdsOf(places)
    // what is sent: the places shown, and the linked ones the places service did not return
    const hidden = (placeOptions?.hiddenLinkedIds ?? []).filter((id) => !placeIds.includes(id))
    const sentIds = [...placeIds, ...hidden]
    if (isEdit) {
      // only what changed, as unity-explorer; with nothing changed the form just closes
      const changes: UpdateCommunityInput = { id: editing.id }
      if (name.trim() !== initial.name.trim()) changes.name = name.trim()
      if (description.trim() !== initial.description.trim()) changes.description = description.trim()
      if (privacy !== initial.privacy) changes.privacy = privacy
      if (visibility !== initial.visibility) changes.discoverable = visibility === 'all'
      if (pfp != null) changes.thumbnail = pfp
      // the whole set, only when it changed (unity-explorer sends it on every save)
      if (!linkedFailed && !sameIds(placeIds, initialPlaceIds.current)) changes.placeIds = sentIds
      if (Object.keys(changes).length === 1) saved.current(editing.id)
      else onUpdate(changes)
      return
    }
    onCreate({
      name: name.trim(),
      description: description.trim(),
      privacy,
      discoverable: visibility === 'all',
      ...(pfp != null ? { thumbnail: pfp } : {}),
      placeIds: sentIds
    })
  }

  if (!isEdit && !canCreate) {
    return (
      <div className={styles.gate} onClick={(e) => e.stopPropagation()} role="dialog" aria-label="Get a NAME">
        <img className={styles.gateArt} src={getANameArt} alt="" />
        <h2 className={styles.gateTitle}>Get a NAME to Unlock Community Creation</h2>
        <p className={styles.gateBody}>
          NAMEs are unique Decentraland usernames that come with a{' '}
          <button type="button" className={styles.link} onClick={() => openLink(worldsUrl())}>World</button>, the ability to create
          Communities, and 100 Voting Power in the DAO.
          <br />
          <br />
          Get your own for the full Decentraland experience!
        </p>
        <div className={styles.gateBtns}>
          <button type="button" className={styles.gateCancel} onClick={onClose}>CANCEL</button>
          <button type="button" className={styles.gateGetName} onClick={() => openLink(NAMES_URL)}>
            <MaskIcon src={verifiedIcon} size={14} />
            GET A NAME
          </button>
        </div>
      </div>
    )
  }

  const moderation = result?.moderation
  if (moderation != null) {
    // unity-explorer shows "Created" for both; an edit says "Updated" here (decisions guide)
    const refused = isEdit ? "Your Community Couldn't Be Updated" : "Your Community Couldn't Be Created"
    return (
      <div className={styles.modal} role="dialog" aria-modal="true" aria-label={refused} onClick={(e) => e.stopPropagation()}>
        <h2 className={styles.title}>{refused}</h2>
        {moderation.unavailable ? (
          <p className={styles.notice}>Content verification is temporarily unavailable. Please try again later.</p>
        ) : (
          <>
            <p className={styles.notice}>
              The following content has been flagged as violating{' '}
              <button type="button" className={styles.link} onClick={() => openLink(CODE_OF_ETHICS_URL)}>Decentraland&apos;s Guidelines</button>:
            </p>
            <ul className={styles.issues}>
              {issueLines(moderation.issues).map((l) => (
                <li key={l}>{l}</li>
              ))}
            </ul>
            <p className={styles.notice}>Please remove any rule-breaking content to continue. If you believe this was a mistake, please reach out to Support.</p>
          </>
        )}
        <div className={styles.actions}>
          {moderation.unavailable ? (
            <>
              <button type="button" className={styles.ghost} onClick={onClearSave}>CANCEL</button>
              <button type="button" className={styles.primary} onClick={submit}>RETRY</button>
            </>
          ) : (
            <>
              <button type="button" className={styles.ghost} onClick={onClose}>CANCEL</button>
              <button type="button" className={styles.primary} onClick={onClearSave}>EDIT COMMUNITY</button>
            </>
          )}
        </div>
      </div>
    )
  }

  const title = isEdit ? 'Edit Community' : 'Create a Community'
  // A field's title: the caps style the form gives every field, with a ruby mark on the required ones.
  const heading = (text: string, required = false): React.JSX.Element => (
    <span className={styles.caps}>
      {text}
      {required && (
        <span className={styles.req} aria-hidden="true">
          *
        </span>
      )}
    </span>
  )
  // Just the card — the popup layer (PopupHost's ModalBackdrop) draws the scrim, DPI-scales it and animates
  // it in. stopPropagation keeps a click on the card from reaching the scrim. While the content check runs
  // the fields keep their look but take no input (inert), and the progress row stands in for the actions.
  return (
    <div
      className={styles.form}
      role="dialog"
      aria-modal="true"
      aria-label={title}
      aria-busy={saving}
      onClick={(e) => e.stopPropagation()}
      // A picture dropped beside the uploader is not opened by the browser in place of the HUD.
      onDragOver={(e) => e.preventDefault()}
      onDrop={(e) => e.preventDefault()}
    >
      <h2 className={styles.formTitle}>{title}</h2>

      {loadingPlaces ? (
        <div className={styles.loading}>
          <Spinner variant="light" size={30} />
        </div>
      ) : (
        <div className={styles.scrollArea}>
          <div ref={scroller} className={styles.scroll} inert={saving}>
            <div className={styles.fields}>
              <div className={styles.picture}>
                {heading('PROFILE PICTURE')}
                <span className={styles.pictureHint}>PNG or JPG | 512x512 px | 500KB max</span>
                <CoverUploader
                  className={styles.uploader}
                  label="Profile picture"
                  editLabel="Edit profile picture"
                  accept="image/png,image/jpeg"
                  image={shownPfp}
                  onSelect={pickPfp}
                />
              </div>

              {/* Not focused on open: the picture comes first. */}
              <div className={styles.counted}>
                <InputExplorerNames
                  label={heading('COMMUNITY NAME', true)}
                  placeholder="Write here"
                  value={name}
                  required
                  disabled={!ownerFields}
                  aria-invalid={nameOver || undefined}
                  aria-describedby={described(ids.name, nameOver)}
                  onChange={(e) => setName(e.target.value)}
                />
                <LimitLine id={ids.name} length={nameLength} max={NAME_MAX} over={nameOver} />
              </div>

              <Dropdown
                variant="white"
                label={heading('MEMBERSHIP & PRIVACY')}
                value={privacy}
                disabled={!ownerFields}
                options={MEMBERSHIP.map((o) => ({ value: o.value, label: o.label, detail: o.note }))}
                onChange={(value) => setPrivacy(value)}
              />

              <Dropdown
                variant="white"
                label={heading('DISCOVERABILITY')}
                value={visibility}
                disabled={!ownerFields}
                options={VISIBILITY.map((o) => ({ value: o.value, label: o.label }))}
                onChange={(value) => setVisibility(value)}
              />

              <div className={styles.counted}>
              <InputExplorerNames
                multiline
                label={heading('DESCRIPTION', true)}
                description={
                  <span className={styles.note}>
                    Tell everyone what your Community is about! The first 80 characters of your description will be visible when browsing
                    Communities.
                  </span>
                }
                placeholder="Write here"
                value={description}
                required
                aria-invalid={descriptionOver || undefined}
                aria-describedby={described(ids.description, descriptionOver)}
                onChange={(e) => setDescription(e.target.value)}
              />
              <LimitLine id={ids.description} length={descriptionLength} max={DESCRIPTION_MAX} over={descriptionOver} />
              </div>

              <div className={styles.places}>
                <Dropdown
                  variant="white"
                  label={heading('PLACES')}
                  description={
                    <span className={styles.note}>
                      Community owners and moderators may link Places they own to a Community. <b className={styles.strong}>Note:</b> Public
                      photos taken at linked Places will appear in your Community&apos;s profile.
                    </span>
                  }
                  value={null}
                  placeholder={PLACES_DROPDOWN_TITLE}
                  disabled={linkedFailed}
                  options={owned.filter((o) => !places.some((p) => p.id === o.id)).map((o) => ({ value: o.id, label: o.label }))}
                  onChange={addPlace}
                />
                {places.length > 0 && (
                  <ul className={styles.placeTags} aria-label="Linked places">
                    {places.map((p) => (
                      <li key={p.id} className={styles.placeTag}>
                        <span className={styles.placeText}>
                          <span className={styles.placeName}>{p.label}</span>
                          {p.ownerName !== '' && <span className={styles.placeOwner}>{p.ownerName}</span>}
                        </span>
                        {removable(p) && (
                          <button
                            type="button"
                            className={styles.placeRemove}
                            aria-label={`Remove ${p.label}`}
                            disabled={linkedFailed}
                            onClick={() => removePlace(p.id)}
                          >
                            <MaskIcon src={closeIcon} size={10} />
                          </button>
                        )}
                      </li>
                    ))}
                  </ul>
                )}
              </div>
            </div>
          </div>
          <div className={styles.scrollTrack}>
            <ScrollThumb target={scroller} tone="dark" length={200} />
          </div>
        </div>
      )}

      {saving ? (
        <div className={styles.footerRow}>
          <div className={styles.checking} role="status">
            <Spinner variant="light" size={20} />
            <span>Running Content Policy check. This may take a moment.</span>
          </div>
        </div>
      ) : (
        <div className={`${styles.footerRow} ${styles.formActions}`}>
          <Button variant="secondaryDark" size="lg" onClick={onClose}>
            CANCEL
          </Button>
          <Button variant="primary" size="lg" disabled={!valid || loadingPlaces} onClick={submit}>
            {isEdit ? 'SAVE' : 'CREATE'}
          </Button>
        </div>
      )}

      <p className={styles.policy}>
        Please ensure Community content follows Decentraland&apos;s{' '}
        <button type="button" className={styles.policyLink} onClick={() => openLink(CONTENT_POLICY_URL)}>
          Content Policy
        </button>{' '}
        and{' '}
        <button type="button" className={styles.policyLink} onClick={() => openLink(CODE_OF_ETHICS_URL)}>
          Code of Ethics.
        </button>
      </p>
    </div>
  )
}

/** The form with the session's save state: the popup content re-renders as the outcome arrives. */
function CommunityFormContainer({
  canCreate,
  editing,
  onSaved,
  onClose,
  onDirtyChange
}: {
  canCreate: boolean
  editing?: Community
  onSaved: (id: string) => void
  onClose: () => void
  onDirtyChange: (dirty: boolean) => void
}): React.JSX.Element {
  const { communities } = useSession()
  const { clearSave, loadPlaceOptions, clearPlaceOptions } = communities
  // a save's outcome belongs to this form only: forget it when the form goes away
  useEffect(() => clearSave, [clearSave])
  // the places, read once as the form opens and forgotten when it closes; not behind the NAME gate,
  // which shows no places (a failed read would toast over it)
  const editingId = editing?.id
  const gated = editingId == null && !canCreate
  useEffect(() => {
    if (gated) return
    loadPlaceOptions(editingId)
    return clearPlaceOptions
  }, [gated, editingId, loadPlaceOptions, clearPlaceOptions])
  return (
    <CommunityCreateModal
      canCreate={canCreate}
      editing={editing}
      save={communities.save}
      placeOptions={communities.placeOptions}
      onCreate={communities.create}
      onUpdate={communities.update}
      onClearSave={clearSave}
      onSaved={onSaved}
      onClose={onClose}
      onDirtyChange={onDirtyChange}
    />
  )
}

/** Open the form as a popup; returns the close handle. Same contract as the passport: the scrim
 *  refuses while there is something to lose, and the deliberate closes (CANCEL, the Cancel/Escape
 *  action) ask. A successful save closes through the handle, which does not ask. */
function openCommunityForm(canCreate: boolean, editing: Community | undefined, onSaved: (id: string) => void): () => void {
  const dirty = { current: false }
  const handle = openPopup(
    (close) => (
      <CommunityFormContainer
        canCreate={canCreate}
        editing={editing}
        onSaved={(id) => {
          handle()
          onSaved(id)
        }}
        onClose={close}
        onDirtyChange={(d) => {
          dirty.current = d
        }}
      />
    ),
    {
      backdropClickCloses: () => !dirty.current,
      confirmClose: () =>
        !dirty.current ||
        showConfirm({
          title: editing != null ? 'Discard your changes?' : 'Discard this community?',
          body: editing != null ? 'The changes you have made will be lost.' : 'The details you have entered will be lost.',
          confirmLabel: 'Discard',
          cancelLabel: 'Keep editing'
        })
    }
  )
  return handle
}

/** Open the create-a-community flow (NAME gate or form) as a popup; returns the close handle.
 *  `canCreate` is a snapshot taken when the button is clicked — matches the other fire-once popups
 *  (WorldVisitModal): the profile's claimed-NAME state isn't expected to change mid-flow.
 *  `onCreated` gets the new community's id (empty if the service sent none) once the form closed. */
export function openCommunityCreateModal(canCreate: boolean, onCreated: (id: string) => void): () => void {
  return openCommunityForm(canCreate, undefined, onCreated)
}

/** Open the Edit Community form for a community the user owns or moderates; returns the close handle. */
export function openCommunityEditModal(community: Community): () => void {
  return openCommunityForm(true, community, () => undefined)
}
