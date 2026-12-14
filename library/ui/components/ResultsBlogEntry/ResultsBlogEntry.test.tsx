import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fireEvent, render } from '@testing-library/react'
import { beforeEach, describe, expect, it } from 'vitest'
import { textClasses } from '../../text-styles'
import { highlightRuns } from './highlight'
import { ResultsBlogEntry } from './ResultsBlogEntry'

const title = 'Decentraland Worlds: Your Place Online'
const summary = 'Here is how Decentraland Worlds work'
const titleOf = (root: HTMLElement) => root.querySelector('.title')
const summaryOf = (root: HTMLElement) => root.querySelector('.summary')
const image = 'https://img.example/w.png'

describe('ResultsBlogEntry', () => {
  let container: HTMLElement

  describe('when the term matches words in the title and the summary', () => {
    beforeEach(() => {
      ;({ container } = render(
        <ResultsBlogEntry title={title} summary={summary} term="decen" image={image} />
      ))
    })

    it('should draw the matched word of the title in body/md-strong and the rest unmarked', () => {
      const strong = [...titleOf(container)!.querySelectorAll('strong')]
      expect(strong.map((m) => m.textContent)).toEqual(['Decentraland'])
      expect(strong[0]).toHaveClass(textClasses.bodyMdStrong)
      expect(titleOf(container)!.childNodes).toHaveLength(2)
    })

    it('should draw the matched word of the summary in body/sm-strong', () => {
      const strong = [...summaryOf(container)!.querySelectorAll('strong')]
      expect(strong.map((m) => m.textContent)).toEqual(['Decentraland'])
      expect(strong[0]).toHaveClass(textClasses.bodySmStrong)
    })

    it('should use no mark element, and its stylesheet no accent colour', () => {
      expect(container.querySelector('mark')).toBeNull()
      const css = readFileSync(join(__dirname, 'ResultsBlogEntry.module.css'), 'utf8')
      expect(css).not.toMatch(/--dcl-primary|accent/)
    })

    it('should colour the matched words one step brighter than the rest, per product', () => {
      const css = readFileSync(join(__dirname, 'ResultsBlogEntry.module.css'), 'utf8')
      const rule = (selector: string) => {
        const start = css.indexOf(`${selector} {`)
        return start < 0 ? '' : css.slice(start, css.indexOf('}', start))
      }
      expect(rule(".root[data-product='web']")).toMatch(
        /--results-blog-entry-title: var\(--dcl-text-secondary\);\s+--results-blog-entry-title-match: var\(--dcl-text-primary\);\s+--results-blog-entry-summary: var\(--dcl-neutrals-cloudy-sky\);\s+--results-blog-entry-summary-match: var\(--dcl-text-secondary\);/
      )
      expect(rule(".root[data-product='explorer']")).toMatch(
        /--results-blog-entry-title: var\(--dcl-neutrals-graffito\);\s+--results-blog-entry-title-match: var\(--dcl-neutrals-shadow\);\s+--results-blog-entry-summary: var\(--dcl-neutrals-cloudy-sky\);\s+--results-blog-entry-summary-match: var\(--dcl-neutrals-graffito\);/
      )
      expect(rule('.title > strong')).toContain('color: var(--results-blog-entry-title-match);')
      expect(rule('.summary > strong')).toContain('color: var(--results-blog-entry-summary-match);')
    })

    it('should keep the full title and summary text', () => {
      expect(container.textContent).toBe(title + summary)
    })

    it('should not be interactive', () => {
      expect(container.querySelector('a, button, [tabindex]')).toBeNull()
    })

    it('should keep its picture out of the accessible name', () => {
      expect(container.querySelector('img')?.getAttribute('alt')).toBe('')
    })

    it('should default to the explorer product', () => {
      expect(container.firstElementChild).toHaveAttribute('data-product', 'explorer')
    })
  })

  describe('when the term contains markup', () => {
    it('should render it as text, never as HTML', () => {
      ;({ container } = render(
        <ResultsBlogEntry title="<b>bold</b> claims" term="<b>" product="web" />
      ))
      expect(container.querySelector('b')).toBeNull()
      expect(container.textContent).toBe('<b>bold</b> claims')
      expect(container.querySelector('strong')?.textContent).toBe('b')
    })
  })

  describe('when the term is empty', () => {
    it('should mark nothing', () => {
      ;({ container } = render(<ResultsBlogEntry title={title} summary={summary} term="" />))
      expect(container.querySelector('strong')).toBeNull()
    })
  })

  describe('when the term is not found', () => {
    it('should mark nothing and keep the text', () => {
      ;({ container } = render(<ResultsBlogEntry title={title} summary={summary} term="zzz" />))
      expect(container.querySelector('strong')).toBeNull()
      expect(container.textContent).toBe(title + summary)
    })
  })

  describe('when there is no picture and the summary is empty', () => {
    beforeEach(() => {
      ;({ container } = render(<ResultsBlogEntry title={title} summary="" product="web" />))
    })

    it('should paint the placeholder instead of a picture', () => {
      expect(container.querySelector('img')).toBeNull()
    })

    it('should omit the empty summary', () => {
      expect(summaryOf(container)).toBeNull()
      expect(container.textContent).toBe(title)
    })
  })

  describe('when the picture fails to load', () => {
    it('should fall back to the placeholder', () => {
      ;({ container } = render(<ResultsBlogEntry title={title} image={image} />))
      fireEvent.error(container.querySelector('img')!)
      expect(container.querySelector('img')).toBeNull()
    })
  })

  describe('when the title and summary are long', () => {
    it('should keep the whole text for the line clamp to cut, not truncate it itself', () => {
      const long = 'Decentraland '.repeat(40).trim()
      ;({ container } = render(<ResultsBlogEntry title={long} summary={long} term="dec" />))
      expect(container.textContent).toBe(long + long)
    })
  })

  describe('when a keyboard selects it', () => {
    it('should paint the hover state', () => {
      ;({ container } = render(<ResultsBlogEntry title={title} active />))
      expect(container.firstElementChild).toHaveAttribute('data-active', 'true')
    })
  })
})

describe('highlightRuns', () => {
  describe('when the query is a prefix of a word in another case', () => {
    it('should mark the whole word the prefix matches', () => {
      expect(highlightRuns('Spot Scams & Stay Safe in Decentraland', 'decen')).toEqual([
        { text: 'Spot Scams & Stay Safe in ', match: false },
        { text: 'Decentraland', match: true }
      ])
    })
  })

  describe('when the query has several words', () => {
    it('should mark every word of the query, keeping the text between them', () => {
      expect(highlightRuns('Genesis Plaza relaunched', 'plaza GEN')).toEqual([
        { text: 'Genesis', match: true },
        { text: ' ', match: false },
        { text: 'Plaza', match: true },
        { text: ' relaunched', match: false }
      ])
    })
  })

  describe('when the query only matches inside a word', () => {
    it('should not mark the match', () => {
      expect(highlightRuns('Regenesis Labs', 'genesis')).toEqual([
        { text: 'Regenesis Labs', match: false }
      ])
    })
  })

  describe('when the query has punctuation and the text has accented words', () => {
    it('should ignore the punctuation and mark the accented word', () => {
      expect(highlightRuns('Música en vivo', '"mús"!')).toEqual([
        { text: 'Música', match: true },
        { text: ' en vivo', match: false }
      ])
    })
  })

  describe('when the query is blank', () => {
    it('should leave the text unmarked', () => {
      expect(highlightRuns('Decentraland', '  ')).toEqual([
        { text: 'Decentraland', match: false }
      ])
    })
  })

  describe('when the text is empty', () => {
    it('should return no runs', () => {
      expect(highlightRuns('', 'decen')).toEqual([])
    })
  })
})
