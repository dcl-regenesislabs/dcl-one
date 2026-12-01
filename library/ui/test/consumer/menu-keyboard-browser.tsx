import { useRef, useState } from 'react'
import { createRoot } from 'react-dom/client'
import { AnchoredMenu, pressedWith, type ContextMenuItem, type PressedWith } from '@dcl/one-ui'
import '../../foundations/foundations.css'

// A menu button outside the Explorer HUD (no cancel layers): `Options` opens an AnchoredMenu with a switch, a
// disabled row, a row that opens a list, a set of options and a last row. `?menu=single` opens a menu of one row.
declare global {
  interface Window {
    menuEvents: string[]
  }
}
window.menuEvents = []
const record = (event: string) => () => {
  window.menuEvents.push(event)
}

function Fixture() {
  const single = new URLSearchParams(location.search).get('menu') === 'single'
  const [open, setOpen] = useState<{
    at: { x: number; y: number }
    openedWith: PressedWith
  } | null>(null)
  const [isPublic, setPublic] = useState(false)
  const [sort, setSort] = useState('Newest')
  const trigger = useRef<HTMLButtonElement>(null)
  const items: ContextMenuItem[] = single
    ? [{ label: 'Copy Link', onClick: record('copy') }]
    : [
        { kind: 'toggle', label: 'Set as Public', checked: isPublic, onChange: setPublic },
        { label: 'Download', disabled: true, onClick: record('download') },
        {
          kind: 'submenu',
          label: 'Share',
          items: [
            { label: 'Share on X', onClick: record('x') },
            { label: 'Copy Link', onClick: record('copy') }
          ]
        },
        { kind: 'separator' },
        { kind: 'title', label: 'Sort by' },
        ...['Newest', 'Oldest'].map((label): ContextMenuItem => ({
          kind: 'option',
          label,
          checked: sort === label,
          onClick: () => setSort(label)
        })),
        { kind: 'separator' },
        { label: 'Delete', danger: true, onClick: record('delete') }
      ]
  return (
    <div style={{ padding: 40, display: 'flex', gap: 16 }}>
      <button type="button">Before</button>
      <button
        ref={trigger}
        type="button"
        aria-haspopup="menu"
        aria-expanded={open != null}
        onClick={(event) => {
          if (open != null) return setOpen(null)
          const box = event.currentTarget.getBoundingClientRect()
          setOpen({ at: { x: box.right, y: box.bottom }, openedWith: pressedWith(event) })
        }}
      >
        Options
      </button>
      <button type="button">After</button>
      <AnchoredMenu
        open={open != null}
        anchor={open?.at ?? { x: 0, y: 0 }}
        openedWith={open?.openedWith}
        items={items}
        ignore={trigger.current}
        onClose={() => setOpen(null)}
        aria-label="Photo options"
      />
    </div>
  )
}

createRoot(document.getElementById('root')!).render(<Fixture />)
