import { useState } from 'react'
import { createRoot } from 'react-dom/client'
import { SegmentedSwitchIcon, type SegmentedSwitchSize } from '@dcl/one-ui'
import '@dcl/one-ui/foundations.css'

const glyph = <svg viewBox="0 0 20 20" />

// Every icon-only size, as Figma's segmented-switch-icon draws them with show-labels off, and one with labels, which
// keeps hugging its content.
function Row({
  id,
  size,
  display = 'icon'
}: {
  id: string
  size: SegmentedSwitchSize
  display?: 'icon' | 'both'
}) {
  const [value, setValue] = useState<'avatar' | 'item'>('avatar')
  return (
    <div id={id} style={{ padding: 16 }}>
      <SegmentedSwitchIcon
        aria-label={id}
        size={size as 'lg'}
        display={display}
        value={value}
        onChange={setValue}
        options={[
          { value: 'avatar', label: 'On avatar', icon: glyph },
          { value: 'item', label: 'Item', icon: glyph }
        ]}
      />
    </div>
  )
}

createRoot(document.getElementById('root')!).render(
  <main style={{ background: '#161518' }}>
    <Row id="icon-lg" size="lg" />
    <Row id="icon-md" size="md" />
    <Row id="icon-sm" size="sm" />
    <Row id="icon-xs" size="xs" />
    <Row id="icon-xxs" size="xxs" />
    <Row id="both-md" size="md" display="both" />
  </main>
)
