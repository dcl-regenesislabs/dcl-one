// A page for test/browser/backpackEmptyState.browser.test.ts: the HUD's Backpack with no wearables to show,
// as the modal over the lobby or the in-world page, laid out in a real browser.
import '@fontsource-variable/inter/index.css'
import { createRoot, type Root } from 'react-dom/client'
import { BackpackPage } from '@hud/features/backpack/BackpackPage'
import { SessionProvider } from '@hud/features/session/SessionContext'
import type { BackpackState, EmotesState, EngineSession, ProfileState } from '@hud/features/session/useEngineSession'
import styles from '@hud/features/backpack/BackpackPage.module.css'
import '../../styles/global.css'

const noop = (): void => {}

const backpack = (failed: boolean): BackpackState => ({
  list: [], total: 0, loading: false, failed, query: noop, retry: noop, equipped: [], setColor: noop, open: true, toggle: noop, show: noop,
  equip: noop, saveError: null, retrySave: noop, revertSave: noop, preview: noop, focus: noop, stage: noop, nametag: noop,
  emote: noop, rotate: noop, zoom: noop, scroll: noop, pan: noop, outfitsLoaded: true, outfitOperation: null, outfitEquipping: null, forceRender: [],
  setForceRender: noop, outfits: [], outfitSlots: 5, warnAboutClearingExtraOutfits: false, saveOutfit: noop,
  deleteOutfit: noop, outfitError: null, dismissOutfitError: noop, equipOutfit: noop, previewOutfit: noop,
  restoreOutfitPreview: noop, showOutfits: noop, outfitHistory: { canUndo: false, canRedo: false, rolling: false },
  randomizeOutfit: noop, undoOutfit: noop, redoOutfit: noop
})
const emotes: EmotesState = { list: [], open: false, toggle: noop, play: noop, equip: noop }
const profile: ProfileState = {
  data: null, open: false, toggle: noop, ownedNames: [], saving: false, saveError: null, save: noop, saveNameColor: noop,
  requestOwnedNames: noop, dismissSaveError: noop
}
// The modal reads only where the engine draws the avatar preview, and this page has no engine.
const session = { avatarPreviewRect: null, avatarPreviewReady: false } as unknown as EngineSession

document.documentElement.style.setProperty('--ui-scale', '1')
// Measured where the page settles: the catalogue slides in on open.
document.head.append(Object.assign(document.createElement('style'), { textContent: '*,*::before,*::after{animation:none!important;transition:none!important}' }))

let root: Root | undefined
// The test renders the Backpack it measures, `window.renderBackpack({ modal, failed })`, and finds its card and its
// empty state by class.
Object.assign(window, {
  backpackCardClass: styles.card,
  backpackEmptyClass: styles.emptyState,
  renderBackpack({ modal, failed }: { modal: boolean; failed: boolean }) {
    root?.unmount()
    root = createRoot(document.getElementById('root')!)
    root.render(
      <SessionProvider value={session}>
        <BackpackPage backpack={backpack(failed)} emotes={emotes} profile={profile} onNavigate={noop} setEngineViewport={noop} modal={modal} />
      </SessionProvider>
    )
  }
})
