import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fireEvent, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it, vi } from 'vitest'
import { SpecialNotification } from './SpecialNotification'

describe('SpecialNotification', () => {
  describe('when the producer passes an open action', () => {
    it('should name the button with the open label and call the action once per click', async () => {
      const onOpen = vi.fn()
      render(<SpecialNotification title="A friend sent you a gift!" openLabel="Open the gift" onOpen={onOpen} />)
      await userEvent.click(screen.getByRole('button', { name: 'Open the gift' }))
      expect(onOpen).toHaveBeenCalledOnce()
    })
  })

  describe('when the producer passes no open action', () => {
    it('should render the message without a button', () => {
      render(<SpecialNotification title="Badge unlocked" description="Explorer level 2" />)
      expect(screen.queryByRole('button')).not.toBeInTheDocument()
      expect(screen.getByText('Badge unlocked')).toBeInTheDocument()
      expect(screen.getByText('Explorer level 2')).toBeInTheDocument()
    })
  })

  describe('when the artwork is still loading', () => {
    it('should keep it decorative and start its entrance only once it has loaded', () => {
      const { container } = render(<SpecialNotification title="Gift" image="/gift.png" />)
      const image = container.querySelector('img') as HTMLImageElement
      expect(image).toHaveAttribute('alt', '')
      expect(image).not.toHaveAttribute('data-loaded')
      fireEvent.load(image)
      expect(image).toHaveAttribute('data-loaded')
    })
  })

  describe('when the title names someone', () => {
    it('should set the title in its own span, not as strong text, and keep the name inside it', () => {
      const { container } = render(
        <SpecialNotification
          title={
            <>
              <b>Mojito</b> sent you something!
            </>
          }
        />
      )
      const title = container.querySelector('.title') as HTMLElement
      expect(title.tagName).toBe('SPAN')
      expect(title).toHaveTextContent('Mojito sent you something!')
      expect(title.querySelector('b')).toHaveTextContent('Mojito')
      expect(container.querySelector('strong')).toBeNull()
    })
  })

  describe('when it arrives', () => {
    it('should draw the shine inside the decorative frame, behind the artwork', () => {
      const { container } = render(<SpecialNotification title="New Badge Unlocked!" image="/badge.png" />)
      const frame = container.querySelector('.frame') as HTMLElement
      const shine = frame.querySelector('.shine') as HTMLElement
      expect(frame).toHaveAttribute('aria-hidden', 'true')
      expect([...shine.children].map((layer) => layer.className)).toEqual(['glow', 'rays', 'sparkles'])
      expect(shine.compareDocumentPosition(frame.querySelector('img') as HTMLImageElement)).toBe(Node.DOCUMENT_POSITION_FOLLOWING)
    })

    it('should draw the shine for a notification without artwork too', () => {
      const { container } = render(<SpecialNotification title="New Badge Unlocked!" />)
      expect(container.querySelector('.frame .shine')).not.toBeNull()
    })
  })
})

const css = readFileSync(join(process.cwd(), 'components/SpecialNotification/SpecialNotification.module.css'), 'utf8')

/** The body of the first block whose prelude matches, braces balanced. */
function block(source: string, prelude: RegExp): string {
  const start = source.search(prelude)
  if (start < 0) return ''
  let depth = 0
  for (let i = source.indexOf('{', start); i < source.length; i++) {
    if (source[i] === '{') depth++
    else if (source[i] === '}' && --depth === 0) return source.slice(source.indexOf('{', start) + 1, i)
  }
  return ''
}

describe('SpecialNotification shine stylesheet', () => {
  it('should play the shipped badge timing: the rays grow by 1033ms and turn once in 3833ms', () => {
    expect(block(css, /\.rays \{/)).toMatch(/animation:\s*shine-grow 1033ms both,\s*rays-turn 3833ms/)
    expect(block(css, /\.glow \{/)).toMatch(/animation: shine-grow 1033ms both;/)
    expect(block(css, /@keyframes rays-turn/)).toMatch(/to \{\s*rotate: 360deg;/)
  })

  it('should draw the rays clearly past the frame, less than 19px beyond it so a toast near the top keeps them whole', () => {
    const rays = block(css, /\.rays \{/)
    const size = Number(/width: (\d+(?:\.\d+)?)%;/.exec(rays)?.[1])
    const alpha = Number(/repeating-conic-gradient\(rgb\([\d ]+\/ (\d*\.?\d+)\)/.exec(rays)?.[1])
    const frameRule = block(css, /\.frame \{/)
    const frame = Number(/width: (\d+)px;/.exec(frameRule)?.[1])
    const border = Number(/border: (\d+)px/.exec(frameRule)?.[1])
    // The rays are sized on the frame's padding box and centred on it.
    const beyond = ((frame - 2 * border) * size) / 100 / 2 - frame / 2
    expect(beyond).toBeGreaterThanOrEqual(12)
    expect(beyond).toBeLessThanOrEqual(19)
    expect(alpha).toBeGreaterThanOrEqual(0.3)
  })

  it('should be the fixed 300px pill, narrower only inside a narrower host', () => {
    expect(block(css, /\.toast \{/)).toMatch(/inline-size: min\(300px, 100%\);/)
  })

  it('should get the whole screen width from the Explorer HUD top-centre host, so it stays 300px on a phone', () => {
    const host = block(
      readFileSync(join(process.cwd(), 'apps/hud/features/notifications/NotificationToast.module.css'), 'utf8'),
      /\.hostCentre \{/
    )
    expect(host).toMatch(/left: 0;\s*right: 0;/)
    expect(host).toMatch(/justify-content: center;/)
    expect(host).not.toMatch(/left: 50%/)
  })

  it('should darken an open action on hover, only where a pointer hovers', () => {
    expect(block(block(css, /@media \(hover: hover\)/), /button\.toast:hover \{/)).toMatch(/^\s*filter: brightness\(0\.92\);\s*$/)
  })

  it('should set the title at 12px semibold and a name in it at 900 with its shadow', () => {
    expect(block(css, /\.title \{/)).toMatch(/font-size: var\(--dcl-font-size-body-xs\);\s*font-weight: 600;/)
    expect(block(css, /\.title :is\(b, strong\) \{/)).toMatch(/font-weight: 900;\s*text-shadow:/)
  })

  it('should leave the shine out under reduced motion', () => {
    expect(block(block(css, /@media \(prefers-reduced-motion: reduce\)/), /\.shine \{/)).toMatch(/^\s*display: none;\s*$/)
  })
})
