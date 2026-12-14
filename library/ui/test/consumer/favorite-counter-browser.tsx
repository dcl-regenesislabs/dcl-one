import { useState } from 'react'
import { createRoot } from 'react-dom/client'
import { FavoriteCounter, type FavoriteCounterSize, type FavoriteCounterTheme } from '@dcl/one-ui'
import '@dcl/one-ui/foundations.css'

// Each row counts its presses into data attributes, so the test can tell which part of the pill a press reached.
function Row({
  id,
  theme,
  size,
  action = false
}: {
  id: string
  theme: FavoriteCounterTheme
  size: FavoriteCounterSize
  action?: boolean
}) {
  const [selected, setSelected] = useState(false)
  const [opened, setOpened] = useState(0)
  return (
    <div id={id} data-selected={selected} data-opened={opened} style={{ padding: 16 }}>
      <FavoriteCounter
        theme={theme}
        size={size}
        selected={selected}
        aria-label={selected ? 'Unfavorite' : 'Favorite'}
        onToggle={() => setSelected((value) => !value)}
        count={
          action
            ? { text: '12', 'aria-label': 'Saved 12 times', onClick: () => setOpened((n) => n + 1) }
            : { text: '12' }
        }
      />
    </div>
  )
}

createRoot(document.getElementById('root')!).render(
  <main style={{ background: '#43404a' }}>
    <Row id="dark-md" theme="dark" size="md" />
    <Row id="dark-sm" theme="dark" size="sm" />
    <Row id="light-md" theme="light" size="md" />
    <Row id="light-sm" theme="light" size="sm" />
    <Row id="dark-md-action" theme="dark" size="md" action />
  </main>
)
