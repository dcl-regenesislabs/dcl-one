import { useState } from 'react'
import { createRoot } from 'react-dom/client'
import { AnchoredMenu, Dropdown, KebabMenu, Modal, Tooltip } from '@dcl/one-ui'
import '../../foundations/foundations.css'

function Controls({ kind }: { kind: string | null }) {
  const [anchor, setAnchor] = useState<HTMLButtonElement | null>(null)
  const [open, setOpen] = useState(false)
  const [innerOpen, setInnerOpen] = useState(false)
  const [picked, setPicked] = useState<string | null>(null)

  const pick = () => setPicked('Selected')
  return (
    <>
      {kind === 'menu' ? (
        <>
          <button ref={setAnchor} onClick={() => setOpen(true)}>
            Open overlay
          </button>
          {open && anchor ? (
            <AnchoredMenu
              anchor={{
                x: anchor.getBoundingClientRect().left,
                y: anchor.getBoundingClientRect().bottom
              }}
              ignore={anchor}
              items={[{ label: 'Select', onClick: pick }]}
              onClose={() => setOpen(false)}
            />
          ) : null}
        </>
      ) : kind === 'kebab' ? (
        <KebabMenu
          label="Open overlay"
          items={(close) => [
            {
              label: 'Select',
              onClick: () => {
                pick()
                close()
              }
            }
          ]}
        />
      ) : kind === 'submenu' ? (
        <KebabMenu
          label="Open overlay"
          items={(close) => [
            {
              kind: 'submenu',
              label: 'More',
              items: [
                {
                  label: 'Select',
                  onClick: () => {
                    pick()
                    close()
                  }
                }
              ]
            }
          ]}
        />
      ) : kind === 'dropdown' ? (
        <Dropdown
          label="Open overlay"
          options={[{ label: 'Select', value: 'Selected' }]}
          value={picked}
          onChange={setPicked}
        />
      ) : kind === 'controlled' || kind === 'passive' ? (
        <Tooltip
          portal
          open
          trigger="manual"
          onOpenChange={kind === 'controlled' ? () => undefined : undefined}
          content={
            <>
              First line
              <br />
              Second line
            </>
          }
        >
          <button>Open overlay</button>
        </Tooltip>
      ) : kind === 'stacked' ? (
        <Tooltip
          portal
          interactive
          side="bottom"
          open={open}
          trigger="manual"
          onOpenChange={setOpen}
          content={
            <Tooltip
              portal
              open={innerOpen}
              trigger="manual"
              onOpenChange={setInnerOpen}
              label="Inner tip"
            >
              <button id="inner-overlay" onClick={() => setInnerOpen(true)}>
                Open inner overlay
              </button>
            </Tooltip>
          }
        >
          <button onClick={() => setOpen(true)}>Open overlay</button>
        </Tooltip>
      ) : kind === 'hover' ? (
        <Tooltip portal enterDelay={0} label="Hover tip">
          <button>Open overlay</button>
        </Tooltip>
      ) : (
        <Tooltip
          portal
          interactive
          side="bottom"
          open={open}
          trigger="manual"
          onOpenChange={setOpen}
          content={<button onClick={pick}>Select</button>}
        >
          <button onClick={() => setOpen(true)}>Open overlay</button>
        </Tooltip>
      )}
      <button id="after-overlay">After overlay</button>
      <output>{picked}</output>
    </>
  )
}

function Fixture() {
  const [open, setOpen] = useState(true)
  const params = new URLSearchParams(location.search)
  const inPage = params.has('page')
  const controls = <Controls kind={params.get('kind')} />
  if (params.has('outside')) return controls
  return (
    <>
      {inPage && (
        <>
          <style>
            {
              'body { min-height: 200vh } ::-webkit-scrollbar { width: 18px } ::-webkit-scrollbar-thumb { background: grey }'
            }
          </style>
          <button id="outside">Outside</button>
        </>
      )}
      {open && (
        <Modal
          title="Example"
          onClose={() => setOpen(false)}
          layout={inPage ? 'scene' : 'message'}
          pageContent={inPage}
          dismissible={!params.has('locked')}
        >
          {controls}
        </Modal>
      )}
    </>
  )
}

createRoot(document.getElementById('root')!).render(<Fixture />)
