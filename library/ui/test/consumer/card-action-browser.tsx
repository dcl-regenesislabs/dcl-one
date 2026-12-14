import { createRoot } from 'react-dom/client'
import {
  CardActionButton,
  CardActionLink
} from '../../components/CardActionButton/CardActionButton'
import { MaskIcon } from '../../components/MaskIcon/MaskIcon'
import '../../foundations/foundations.css'

const sizes = ['xl', 'lg', 'md', 'sm'] as const
const viewports = ['desktop', 'mobile', 'responsive'] as const
/** A raster glyph drawn at 24px by its attributes, as the HUD Lobby's upcoming event actions pass one. */
const IMAGE = `data:image/svg+xml,${encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24"><rect width="24" height="24" fill="white"/></svg>')}`

/** A square glyph, so the measured icon box is the one the button forces. */
function Glyph() {
  return (
    <svg width={30} height={30} viewBox="0 0 24 24" aria-hidden="true" data-glyph>
      <path fill="currentColor" d="M4 4h16v16H4z" />
    </svg>
  )
}

function Fixture() {
  return (
    <main
      style={{
        display: 'flex',
        flexWrap: 'wrap',
        gap: 8,
        padding: 16,
        background: 'var(--dcl-neutrals-shadow)'
      }}
    >
      {viewports.flatMap((viewport) =>
        sizes.map((size) => (
          <CardActionButton
            key={`${viewport}-${size}`}
            data-case={`${viewport} ${size}`}
            appearance="toggle"
            size={size}
            viewport={viewport}
            aria-label={`Like ${viewport} ${size}`}
            icon={<Glyph />}
          />
        ))
      )}
      {(['sm', 'md', 'lg'] as const).map((size) => (
        <CardActionButton
          key={`img-${size}`}
          data-image={size}
          appearance="toggle"
          size={size}
          aria-label={`Share image ${size}`}
          icon={<img src={IMAGE} alt="" width={24} height={24} />}
        />
      ))}
      {/* The event card's design: a 24px glyph in the 32px sm square. */}
      <CardActionButton
        data-image="sm-24"
        appearance="toggle"
        size="sm"
        iconSize={24}
        aria-label="Share image sm with a 24px glyph"
        icon={<img src={IMAGE} alt="" width={24} height={24} />}
      />
      <CardActionLink
        data-image="link-sm-24"
        appearance="toggle"
        size="sm"
        iconSize={24}
        href="https://calendar.example.com/sm"
        aria-label="Calendar link sm with a 24px glyph"
        icon={<img src={IMAGE} alt="" width={24} height={24} />}
      />
      {/* MaskIcons drawn at 16px by their caller: iconSize resizes them, its absence leaves them as authored. */}
      <CardActionButton
        data-mask="sm-24"
        appearance="toggle"
        size="sm"
        iconSize={24}
        aria-label="Mask sm with a 24px glyph"
        icon={<MaskIcon src={IMAGE} size={16} />}
      />
      <CardActionButton
        data-mask="sm-24-pressed"
        appearance="toggle"
        size="sm"
        iconSize={24}
        aria-pressed
        aria-label="Pressed mask sm with a 24px glyph"
        icon={<MaskIcon src={IMAGE} size={16} />}
        pressedIcon={<MaskIcon src={IMAGE} size={16} />}
      />
      <CardActionLink
        data-mask="link-sm-24"
        appearance="toggle"
        size="sm"
        iconSize={24}
        href="https://calendar.example.com/mask"
        aria-label="Mask link sm with a 24px glyph"
        icon={<MaskIcon src={IMAGE} size={16} />}
      />
      <CardActionButton
        data-mask="lg-authored"
        appearance="toggle"
        size="lg"
        aria-label="Mask lg as authored"
        icon={<MaskIcon src={IMAGE} size={16} />}
      />
      {/* A pressed toggle keeps its rest fill under the pointer unless it opts in with pressedHover. */}
      <CardActionButton
        data-hover="pressed"
        appearance="toggle"
        aria-pressed
        aria-label="Pressed"
        icon={<Glyph />}
      />
      <CardActionButton
        data-hover="pressed-hover"
        appearance="toggle"
        pressedHover
        aria-pressed
        aria-label="Pressed with hover"
        icon={<Glyph />}
      />
      <CardActionButton
        data-state="off"
        appearance="toggle"
        container={false}
        aria-pressed={false}
        aria-label="Off"
        icon={<Glyph />}
      />
      <CardActionButton
        data-state="on"
        appearance="toggle"
        container={false}
        aria-pressed
        aria-label="On"
        icon={<Glyph />}
      />
      <CardActionButton
        data-state="disabled"
        appearance="toggle"
        container={false}
        aria-pressed
        disabled
        aria-label="Disabled"
        icon={<Glyph />}
      />
      <CardActionButton data-state="legacy" aria-label="Legacy" icon={<Glyph />} />
      <CardActionLink
        data-state="calendar"
        appearance="toggle"
        size="md"
        viewport="responsive"
        href="https://calendar.example.com/add"
        target="_blank"
        rel="noopener noreferrer"
        aria-label="Add to calendar"
        icon={<Glyph />}
      />
    </main>
  )
}

createRoot(document.getElementById('root')!).render(<Fixture />)
