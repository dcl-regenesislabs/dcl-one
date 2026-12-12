import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import postcss, { type AtRule, type Rule } from 'postcss'
import { describe, expect, it } from 'vitest'
import { RarityTag, type RarityTagProps } from './RarityTag'

const sheet = postcss.parse(readFileSync(join(__dirname, 'RarityTag.module.css'), 'utf8'))

/** The `background*` declarations of every rule outside a media query whose selector matches `element`, in source order. */
function backgroundRules(element: Element): string[] {
  const values: string[] = []
  sheet.walkDecls(/^background/, (decl) => {
    const rule = decl.parent as Rule
    if (rule.parent?.type === 'atrule' && (rule.parent as AtRule).name === 'media') return
    if (rule.selectors.some((selector) => element.matches(selector))) values.push(`${decl.prop}: ${decl.value}`)
  })
  return values
}

describe('RarityTag', () => {
  describe('when rendered with a localized label', () => {
    it('should display the label and let Tab move past the tag', async () => {
      render(
        <>
          <button>Before</button>
          <RarityTag rarity="rare" label="Raro" />
          <button>After</button>
        </>
      )

      expect(screen.getByText('Raro')).toBeVisible()
      await userEvent.tab()
      expect(screen.getByRole('button', { name: 'Before' })).toHaveFocus()
      await userEvent.tab()
      expect(screen.getByRole('button', { name: 'After' })).toHaveFocus()
    })
  })

  describe('when the rarity is drawn in a Figma colour that differs from the shared token', () => {
    it.each([
      ['common', '#5cc7c7', '#b8ffff'],
      ['uncommon', '#f66e4a', '#ffc3a3'],
      ['exotic', '#8bc510', '#dbf0ad'],
      ['unique', '#f69809', '#fff280']
    ] as const)('should paint %s with the Figma fill and light colours', (rarity, fill, light) => {
      render(<RarityTag rarity={rarity} label={rarity} />)
      const tag = screen.getByText(rarity).parentElement

      expect(tag?.style.getPropertyValue('--rarity-fill')).toBe(fill)
      expect(tag?.style.getPropertyValue('--rarity-light')).toBe(light)
    })
  })

  describe('when a semi-transparent Base tag shows a count', () => {
    it('should take the same background rules as the uncounted Base tag', () => {
      render(
        <>
          <RarityTag rarity="base" label="Counted" appearance="semi-transparent" count={{ minted: 1, total: 2 }} />
          <RarityTag rarity="base" label="Uncounted" appearance="semi-transparent" />
        </>
      )
      const counted = screen.getByText('Counted').parentElement as Element
      const uncounted = screen.getByText('Uncounted').parentElement as Element

      expect(backgroundRules(counted)).toEqual(backgroundRules(uncounted))
      expect(backgroundRules(counted).at(-1)).toBe(
        'background: color-mix(in srgb, var(--rarity-fill) 40%, transparent)'
      )
    })
  })

  describe('when supply is available', () => {
    it.each([
      [{ minted: 0, total: 1000 }, '0/1000'],
      [{ minted: 35, total: 1000 }, '35/1000'],
      [{ minted: 1000, total: 1000 }, '1000/1000']
    ] as const)('should display the valid supply %j', (count, text) => {
      render(<RarityTag rarity="base" label="Base" count={count} />)

      expect(screen.getByText(text)).toBeVisible()
    })
  })

  describe('when supply includes a localized accessible label', () => {
    it('should expose that label in place of the shorthand count', () => {
      render(
        <RarityTag
          rarity="rare"
          label="Raro"
          count={{ minted: 35, total: 1000, accessibleLabel: '35 de 1000 acuñados' }}
        />
      )

      expect(screen.getByText('35/1000')).toHaveAttribute('aria-hidden', 'true')
      expect(screen.getByText('35 de 1000 acuñados')).not.toHaveAttribute('aria-hidden')
    })
  })

  describe('when the accessible label is blank', () => {
    it('should expose the shorthand count to assistive technology', () => {
      render(
        <RarityTag
          rarity="rare"
          label="Rare"
          count={{ minted: 35, total: 1000, accessibleLabel: '   ' }}
        />
      )

      expect(screen.getByText('35/1000')).not.toHaveAttribute('aria-hidden')
    })
  })

  describe('when supply reaches the largest safe integer', () => {
    it('should show the count', () => {
      render(
        <RarityTag
          rarity="common"
          label="Common"
          count={{ minted: 1, total: Number.MAX_SAFE_INTEGER }}
        />
      )

      expect(screen.getByText(`1/${Number.MAX_SAFE_INTEGER}`)).toBeInTheDocument()
    })
  })

  describe('when supply is absent or invalid', () => {
    it.each([
      undefined,
      { minted: -1, total: 10 },
      { minted: 1.5, total: 10 },
      { minted: 3, total: 2 },
      { minted: 0, total: 0 },
      { minted: 1, total: 2.5 },
      { minted: 0, total: Infinity },
      { minted: NaN, total: 10 },
      { minted: 0, total: Number.MAX_SAFE_INTEGER + 1 },
      { minted: Number.MAX_SAFE_INTEGER + 1, total: Number.MAX_SAFE_INTEGER + 2 }
    ] satisfies RarityTagProps['count'][])('should show just the rarity for %j', (count) => {
      render(<RarityTag rarity="common" label="Common" count={count} />)

      expect(screen.getByText('Common').parentElement).toHaveTextContent(/^Common$/)
    })
  })
})
