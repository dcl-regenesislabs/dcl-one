// Views for captures/capture.ts's test: some keep its rules in a way a real view may need, the others each break one.
import { useEffect, useState } from 'react'
import { ItemThumb } from '@dcl/one-ui'
import { mountCapturePage } from '../../captures/page'
import { CAPTURE_VIEWS } from '../../captures/views'

const real = (id: string) => CAPTURE_VIEWS.find((view) => view.id === id)!

function Later() {
  const [shown, setShown] = useState(false)
  useEffect(() => {
    const timer = setTimeout(() => setShown(true), 50)
    return () => clearTimeout(timer)
  }, [])
  return <p>{shown ? 'Ready' : 'Loading'}</p>
}

const card = {
  padding: 48,
  background: '#ff2d55',
  color: '#ffffff',
  font: '700 48px Inter, sans-serif'
}

/**
 * A card that fades in over three seconds and stays as the fade leaves it (its own style is hidden): a capture must
 * show it as it ends, as `still` draws it.
 */
function FadesIn() {
  return (
    <>
      <style>{'@keyframes captures-fade { from { opacity: 0 } to { opacity: 1 } }'}</style>
      <p style={{ ...card, opacity: 0, animation: 'captures-fade 3s linear forwards' }}>Faded in</p>
    </>
  )
}

const ring = {
  width: 64,
  height: 64,
  margin: 48,
  boxSizing: 'border-box',
  border: '8px solid rgba(255, 255, 255, 0.24)',
  borderTopColor: '#ff2d55',
  borderRadius: '50%'
} as const

/**
 * A ring that turns for ever from a twelfth of a turn: a capture must stop it where it starts, as `spins-still` draws
 * it. Its text comes a moment after it starts turning, so the ring is part of the way round when the capture settles it.
 */
function Spins() {
  const [turning, setTurning] = useState(false)
  useEffect(() => {
    const timer = setTimeout(() => setTurning(true), 150)
    return () => clearTimeout(timer)
  }, [])
  return (
    <>
      <style>
        {
          '@keyframes captures-turn { from { transform: rotate(30deg) } to { transform: rotate(390deg) } }'
        }
      </style>
      <p>{turning ? 'Turning' : 'Starting'}</p>
      <div style={{ ...ring, animation: 'captures-turn 700ms linear infinite' }} />
    </>
  )
}

function Lazy() {
  return (
    <>
      <p style={{ marginTop: 3000 }}>Below the window</p>
      <img src="/assets/career-mondays.webp" alt="" loading="lazy" width={160} height={90} />
    </>
  )
}

function Throws(): never {
  throw new Error('The view could not draw')
}

mountCapturePage([
  // The fee going up after the authorization, under the texts of the fee going up before anything was sent.
  {
    ...real('shop/ethereum/fee-moved'),
    id: 'test/captures/fee-moved-drawn-after-approval',
    render: real('shop/ethereum/fee-moved-after-approval').render
  },
  {
    id: 'test/captures/fine',
    title: 'Draws what it says',
    shows: ['Sunset Estate'],
    render: () => <p>Sunset Estate</p>
  },
  {
    id: 'test/captures/wrong-state',
    title: 'Shows another state',
    shows: ['Purchase complete!'],
    render: () => <p>Purchase in progress</p>
  },
  {
    id: 'test/captures/missing-picture',
    title: 'Names a picture the page does not have',
    shows: ['Sunset Estate'],
    render: () => (
      <>
        <p>Sunset Estate</p>
        <ItemThumb image="/assets/no-such-picture.webp" alt="" size={72} />
      </>
    )
  },
  {
    id: 'test/captures/fades-in',
    title: 'Fades in',
    shows: ['Faded in'],
    render: () => <FadesIn />
  },
  {
    id: 'test/captures/spins',
    title: 'Turns for ever',
    shows: ['Turning'],
    render: () => <Spins />
  },
  {
    id: 'test/captures/spins-still',
    title: 'Drawn where the turning starts',
    shows: ['Turning'],
    render: () => (
      <>
        <p>Turning</p>
        <div style={{ ...ring, transform: 'rotate(30deg)' }} />
      </>
    )
  },
  {
    id: 'test/captures/still',
    title: 'Drawn as the fade ends',
    shows: ['Faded in'],
    render: () => <p style={card}>Faded in</p>
  },
  // A page, not a dialog: it draws in the page's own layers, where a backdrop positioned after it would cover it.
  {
    id: 'test/captures/fills',
    title: 'A page that fills the window',
    shows: ['Fills the window'],
    render: () => (
      <div style={{ ...card, minHeight: '100vh', boxSizing: 'border-box' }}>Fills the window</div>
    )
  },
  // A picture far below the window that loads only once scrolled to.
  {
    id: 'test/captures/lazy',
    title: 'A lazy picture below the window',
    shows: ['Below the window'],
    render: () => <Lazy />
  },
  // Taller than the window, with scrollbars that take room, as Linux draws them (styled ones do on any platform).
  {
    id: 'test/captures/taller',
    title: 'Taller than the window, with scrollbars that take room',
    shows: ['Taller'],
    render: () => (
      <>
        <style>{'::-webkit-scrollbar { width: 15px; height: 15px }'}</style>
        <p style={{ ...card, height: 2000 }}>Taller</p>
      </>
    )
  },
  {
    id: 'test/captures/no-source',
    title: 'A picture with no source',
    shows: ['Sunset Estate'],
    render: () => (
      <>
        <p>Sunset Estate</p>
        <img alt="Missing" />
      </>
    )
  },
  {
    id: 'test/captures/throws',
    title: 'Throws while drawing',
    shows: [],
    render: () => <Throws />
  },
  {
    id: 'test/captures/later',
    title: 'Shows its text only after drawing',
    shows: ['Ready'],
    render: () => <Later />
  }
])
