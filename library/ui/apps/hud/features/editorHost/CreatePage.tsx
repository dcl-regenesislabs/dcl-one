// The Create page: a menu page whose body belongs to the scene editor, which renders its home
// (the creator's scenes) into it. Opening a scene closes the page and takes the screen.

import { Spinner } from '@dcl/one-ui'
import { useEffect, useRef } from 'react'
import { showToast } from '../../design'
import { MainMenuShell } from '../menu/MainMenuShell'
import { EditorOffered } from './EditorOffered'
import type { EngineSession, ProfileState } from '../session/useEngineSession'
import type { EditorEntry } from './EditorHost'
import styles from './CreatePage.module.css'

function Home({ entry, close }: { entry: EditorEntry; close: () => void }): React.JSX.Element {
  const ref = useRef<HTMLDivElement>(null)
  const closeRef = useRef(close)
  closeRef.current = close
  const { load } = entry

  useEffect(() => {
    const el = ref.current!
    let gone = false
    let unmount: (() => void) | null = null
    load()
      .then((editor) => {
        if (!gone) unmount = editor.mountHome(el, { close: () => closeRef.current() })
      })
      .catch((e: unknown) => {
        if (gone) return
        console.error('[create] the editor home failed', e)
        showToast('Create could not be loaded. Try again in a moment.', { tone: 'error' })
        closeRef.current()
      })
    return () => {
      gone = true
      try {
        unmount?.()
      } catch (e) {
        console.error('[create] unmounting the editor home failed', e)
      }
    }
  }, [load])

  return (
    <div className={styles.body}>
      {/* the editor's own controls are not the HUD's: they do not sound as the HUD's do */}
      <div ref={ref} id="dcl-editor-home" className={styles.home} data-ui-sound="off" />
      {entry.loading && (
        <div className={styles.opening} role="status">
          <Spinner variant="thin" size={20} />
          Opening Create…
        </div>
      )}
    </div>
  )
}

export function CreatePage({
  entry,
  create,
  profile,
  onNavigate
}: {
  entry: EditorEntry
  create: EngineSession['create']
  profile: ProfileState
  onNavigate: (page: string) => void
}): React.JSX.Element | null {
  if (!create.open) return null
  const p = profile.data
  const close = (): void => create.show(false)
  return (
    // this page is outside the HUD's in-world tree, where App provides it
    <EditorOffered.Provider value>
      <MainMenuShell
        active="create"
        profileName={p?.name}
        profilePicture={p?.picture}
        profileAddress={p?.address}
        profileClaimed={p?.hasClaimedName}
        onNavigate={onNavigate}
        onClose={close}
      >
        <Home entry={entry} close={close} />
      </MainMenuShell>
    </EditorOffered.Provider>
  )
}
