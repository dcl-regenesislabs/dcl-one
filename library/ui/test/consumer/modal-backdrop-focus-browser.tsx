import { useEffect, useRef } from 'react'
import { createRoot } from 'react-dom/client'
import { ModalBackdrop, ModalCard } from '@dcl/one-ui'
import '../../foundations/foundations.css'

// A dialog on the scrim, as the Explorer HUD's popup layer opens the passport: the layer takes the focus as it opens
// (its focus trap), and holds it again after a press on the dialog that lands on no control.
function Dialog() {
  const scrim = useRef<HTMLDivElement>(null)
  useEffect(() => scrim.current?.focus(), [])
  return (
    <ModalBackdrop ref={scrim} id="scrim" tabIndex={-1}>
      <ModalCard ariaLabel="Passport">
        <h2 id="title">Decentraland Citizen</h2>
        <button type="button" id="action">
          Friend
        </button>
      </ModalCard>
    </ModalBackdrop>
  )
}

createRoot(document.getElementById('root')!).render(<Dialog />)
