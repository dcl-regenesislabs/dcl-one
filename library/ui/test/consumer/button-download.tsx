import { createRoot } from 'react-dom/client'
import { ButtonDownload } from '@dcl/one-ui'
import '../../foundations/foundations.css'

const sizes = ['xl', 'lg', 'md', 'sm'] as const

/** Every size of each ButtonDownload variant, one case per button. */
function Fixture() {
  return (
    <main style={{ padding: 16, background: 'var(--dcl-neutrals-shadow)' }}>
      {sizes.map((size) => (
        <div key={size}>
          <span data-case={`primary-apple-${size}`}>
            <ButtonDownload size={size} platform="apple" />
          </span>
          <span data-case={`primary-windows-${size}`}>
            <ButtonDownload size={size} platform="windows" />
          </span>
          <span data-case={`primary-google-play-${size}`}>
            <ButtonDownload size={size} platform="google-play" />
          </span>
          <span data-case={`secondary-${size}`}>
            <ButtonDownload size={size} variant="secondary" />
          </span>
        </div>
      ))}
      {/* A 320px screen's column: the widest label fills it at its mobile padding. */}
      <div data-narrow style={{ width: 240 }}>
        <ButtonDownload variant="secondary" style={{ width: '100%' }} />
      </div>
    </main>
  )
}

createRoot(document.getElementById('root')!).render(<Fixture />)
