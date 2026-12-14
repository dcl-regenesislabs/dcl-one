import { useState } from 'react'
import { render, screen } from '@testing-library/react'
import userEvent, { type UserEvent } from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { CreditsPack } from './CreditsPack'

type Pack = { value: string; credits: string; usd: string; disabled?: boolean }

/** A pack's radio name: its Credits and the unit (jsdom drops the space between the inline parts that a browser keeps). */
const credits = (n: number) => new RegExp(`^${n}\\s*Credits$`)

const PACKS: Pack[] = [
  { value: 'pack_5', credits: '40', usd: '$5.99' },
  { value: 'pack_10', credits: '100', usd: '$11.99' },
  { value: 'pack_25', credits: '260', usd: '$29.99' },
  { value: 'pack_50', credits: '540', usd: '$59.99' }
]

function Packs({ packs, initial, onBuy }: { packs: Pack[]; initial: string; onBuy?: (value: string) => void }) {
  const [picked, setPicked] = useState(initial)
  return (
    <form
      aria-label="Buy Credits"
      onSubmit={(event) => {
        event.preventDefault()
        onBuy?.(picked)
      }}
    >
      <fieldset>
        <legend>Choose a Credits pack</legend>
        {packs.map((pack) => (
          <CreditsPack key={pack.value} {...pack} name="packs" checked={picked === pack.value} onSelect={setPicked} />
        ))}
      </fieldset>
      <button type="submit">Buy Credits</button>
    </form>
  )
}

describe('CreditsPack', () => {
  let user: UserEvent

  beforeEach(() => {
    user = userEvent.setup()
  })

  describe('when four packs make one choice', () => {
    it('should be four radios named by their Credits, exactly one checked and marked', () => {
      render(<Packs packs={PACKS} initial="pack_10" />)
      const radios = screen.getAllByRole('radio')
      expect(radios).toHaveLength(4)
      expect(radios.map((radio) => radio.closest('label')?.dataset.checked)).toEqual([undefined, 'true', undefined, undefined])
      expect(screen.getByRole('radio', { name: credits(100) })).toBeChecked()
      expect(screen.getByRole('radio', { name: credits(40) })).not.toBeChecked()
    })

    it('should describe each radio with its price', () => {
      render(<Packs packs={PACKS} initial="pack_10" />)
      expect(screen.getByRole('radio', { name: credits(260) })).toHaveAccessibleDescription('$29.99')
    })

    it('should move the choice with the arrows, skipping a disabled pack, and buy the checked one', async () => {
      const onBuy = vi.fn()
      render(<Packs packs={PACKS.map((p) => (p.value === 'pack_25' ? { ...p, disabled: true } : p))} initial="pack_10" onBuy={onBuy} />)
      screen.getByRole('radio', { name: credits(100) }).focus()
      await user.keyboard('{ArrowRight}')
      expect(screen.getByRole('radio', { name: credits(540) })).toBeChecked()
      expect(screen.getByRole('radio', { name: credits(260) })).not.toBeChecked()
      await user.click(screen.getByRole('button', { name: 'Buy Credits' }))
      expect(onBuy).toHaveBeenCalledWith('pack_50')
    })
  })

  describe('when the whole pack is clicked', () => {
    it('should pick that pack, from its price as from its Credits', async () => {
      render(<Packs packs={PACKS} initial="pack_10" />)
      await user.click(screen.getByText('$59.99'))
      expect(screen.getByRole('radio', { name: credits(540) })).toBeChecked()
      await user.click(screen.getByText('40'))
      expect(screen.getByRole('radio', { name: credits(40) })).toBeChecked()
    })
  })

  describe('when a pack is disabled', () => {
    it('should not be picked by a click', async () => {
      render(<Packs packs={PACKS.map((p) => (p.value === 'pack_5' ? { ...p, disabled: true } : p))} initial="pack_10" />)
      await user.click(screen.getByText('$5.99'))
      expect(screen.getByRole('radio', { name: credits(40) })).toBeDisabled()
      expect(screen.getByRole('radio', { name: credits(100) })).toBeChecked()
    })
  })
})
