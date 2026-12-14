import { render, screen } from '@testing-library/react'
import { renderToString } from 'react-dom/server'
import { describe, expect, it } from 'vitest'
import { Tag } from './Tag'
import type { TagVariant } from './Tag'

const marks = (node: HTMLElement) => [...node.querySelectorAll('svg')]

describe('Tag', () => {
  describe('when the variant has a default text', () => {
    it.each([
      ['live', 'Live'],
      ['listening', 'Listening'],
      ['voiceStream', 'Live Voice Stream'],
      ['featured', 'Featured'],
      ['public', 'Public'],
      ['private', 'Private']
    ] as const)('shows the %s tag as "%s"', (variant, text) => {
      render(<Tag variant={variant} data-testid="tag" />)
      expect(screen.getByTestId('tag')).toHaveTextContent(text)
      expect(screen.getByTestId('tag')).toHaveAttribute('data-variant', variant)
    })

    it('shows the caller’s word in place of the default', () => {
      render(<Tag variant="live">En vivo</Tag>)
      expect(screen.getByText('En vivo')).toBeVisible()
      expect(screen.queryByText('Live')).toBeNull()
    })
  })

  describe('when the variant shows what the caller gives', () => {
    it.each(['location', 'role', 'realm'] as const)('shows the text of a %s tag', (variant) => {
      render(<Tag variant={variant}>genesis</Tag>)
      expect(screen.getByText('genesis')).toBeVisible()
    })

    it('draws no empty text for a location without one', () => {
      render(<Tag variant="location" data-testid="tag" />)
      expect(screen.getByTestId('tag')).toHaveTextContent('')
    })
  })

  describe('when the variant has a mark', () => {
    it.each(['live', 'streaming', 'voiceStream', 'listening', 'featured', 'location', 'public', 'private'] as const)(
      'hides the mark of a %s tag from assistive technology',
      (variant) => {
        render(<Tag variant={variant} data-testid="tag" />)
        const drawn = marks(screen.getByTestId('tag'))
        expect(drawn.length).toBeGreaterThan(0)
        drawn.forEach((mark) => expect(mark).toHaveAttribute('aria-hidden', 'true'))
      }
    )

    it.each(['role', 'realm', 'teen'] as const)('draws no mark for a %s tag', (variant) => {
      render(<Tag variant={variant} data-testid="tag">x</Tag>)
      expect(marks(screen.getByTestId('tag'))).toHaveLength(0)
    })
  })

  describe('when it has a count', () => {
    it.each(['online', 'streaming', 'voiceStream', 'realm'] as const)('shows the count of a %s tag', (variant) => {
      render(<Tag variant={variant} count={24} data-testid="tag" />)
      expect(screen.getByTestId('tag')).toHaveTextContent('24')
    })

    it('reads the count label in place of the number alone', () => {
      render(<Tag variant="online" count={24} countLabel="24 players" data-testid="tag" />)
      expect(screen.getByText('24 players')).toBeInTheDocument()
      expect(screen.getByText('24')).toHaveAttribute('aria-hidden', 'true')
    })

    it('shows only the count for online and streaming, whatever the text', () => {
      render(
        <Tag variant="online" count={3} data-testid="tag">
          ignored
        </Tag>
      )
      expect(screen.getByTestId('tag')).toHaveTextContent('3')
      expect(screen.queryByText('ignored')).toBeNull()
    })

    it.each(['live', 'featured', 'location', 'role', 'teen'] as TagVariant[])('draws no count for a %s tag', (variant) => {
      render(<Tag variant={variant} count={24} data-testid="tag" />)
      expect(screen.getByTestId('tag')).not.toHaveTextContent('24')
    })

    it.each([['online', 'Online'], ['streaming', 'Streaming']] as const)(
      'shows the status text for %s without a count',
      (variant, label) => {
        const { rerender } = render(<Tag variant={variant} />)
        expect(screen.getByText(label)).toBeVisible()
        rerender(<Tag variant={variant}>En vivo</Tag>)
        expect(screen.getByText('En vivo')).toBeVisible()
      }
    )

    it('draws no count mark without a count', () => {
      render(<Tag variant="realm" data-testid="tag">america-amber</Tag>)
      expect(marks(screen.getByTestId('tag'))).toHaveLength(0)
    })
  })

  describe('when it is an age rating', () => {
    it.each([
      ['teen', 'T', 'Teen'],
      ['adult', 'A', 'Adult'],
      ['restricted', 'R', 'Restricted']
    ] as const)('shows the letter of %s and reads its word', (variant, letter, word) => {
      render(<Tag variant={variant} />)
      expect(screen.getByRole('img', { name: word })).toHaveTextContent(letter)
    })

    it('reads the referenced label for a rating', () => {
      render(<><span id="rating">Adultos</span><Tag variant="adult" aria-labelledby="rating" /></>)
      expect(screen.getByRole('img', { name: 'Adultos' })).toHaveTextContent('A')
    })

    it('reads the caller’s name when one is given', () => {
      render(<Tag variant="teen" aria-label="Adolescentes" />)
      expect(screen.getByRole('img', { name: 'Adolescentes' })).toBeInTheDocument()
    })
  })

  describe('when the caller passes native attributes', () => {
    it('keeps them and adds its class to the caller’s', () => {
      render(<Tag variant="featured" className="mine" title="Featured place" data-testid="tag" />)
      expect(screen.getByTestId('tag')).toHaveClass('mine')
      expect(screen.getByTestId('tag')).toHaveAttribute('title', 'Featured place')
    })
  })

  it('renders on the server without a browser', () => {
    expect(renderToString(<Tag variant="location">0,0</Tag>)).toContain('0,0')
  })
})

describe('when a community supplies a role label', () => {
  it('shows the supplied role as text', () => {
    render(<Tag variant="role">Moderator</Tag>)
    expect(screen.getByText('Moderator')).toBeVisible()
  })

  it('keeps the role text in the emphasized appearance', () => {
    render(<Tag variant="role" appearance="emphasized">Owner</Tag>)
    expect(screen.getByText('Owner')).toHaveAttribute('data-appearance', 'emphasized')
  })
})

describe('when an item names its kind', () => {
  it('should draw the caller icon, decorative, before the text', () => {
    const { container } = render(
      <Tag variant="item" icon={<svg data-testid="kind" />}>
        Estate · 2 parcels
      </Tag>
    )
    const tag = container.firstElementChild!
    expect(tag).toHaveAttribute('data-variant', 'item')
    expect(screen.getByTestId('kind').parentElement).toHaveAttribute('aria-hidden', 'true')
    expect(tag).toHaveTextContent('Estate · 2 parcels')
  })
})

describe('when a location sits over a map', () => {
  it('should keep its pin and text in the overlay appearance', () => {
    const { container } = render(<Tag variant="location" appearance="overlay">12, -4</Tag>)
    const tag = container.firstElementChild!
    expect(tag).toHaveAttribute('data-variant', 'location')
    expect(tag).toHaveAttribute('data-appearance', 'overlay')
    expect(tag.querySelector('svg')).not.toBeNull()
    expect(tag).toHaveTextContent('12, -4')
  })
})

describe('when a post category is shown as a pill', () => {
  it('should show the caller text in the medium about pill by default', () => {
    render(<Tag variant="category">About Decentraland</Tag>)
    const pill = screen.getByText('About Decentraland').closest('[data-variant]')!
    expect(pill).toHaveAttribute('data-variant', 'category')
    expect(pill).toHaveAttribute('data-tone', 'about')
    expect(pill).toHaveAttribute('data-size', 'md')
    expect(marks(pill as HTMLElement)).toHaveLength(0)
  })

  it('should carry the tone and the large size', () => {
    render(
      <Tag variant="category" tone="ruby" size="lg">
        Announcements
      </Tag>
    )
    const pill = screen.getByText('Announcements').closest('[data-variant]')!
    expect(pill).toHaveAttribute('data-tone', 'ruby')
    expect(pill).toHaveAttribute('data-size', 'lg')
  })

  it('should render nothing but the pill when the category has no text', () => {
    const { container } = render(<Tag variant="category" tone="updates" />)
    expect(container.firstElementChild).toHaveAttribute('data-tone', 'updates')
    expect(container.textContent).toBe('')
  })
})

describe('when another variant is given a tone or a size', () => {
  it('should reject them when compiling and ignore them at run time', () => {
    render(
      // @ts-expect-error: tone and size belong to the category variant only.
      <Tag variant="role" tone="ruby" size="lg">
        Owner
      </Tag>
    )
    const tag = screen.getByText('Owner')
    expect(tag).not.toHaveAttribute('data-tone')
    expect(tag).not.toHaveAttribute('data-size')
  })
})

describe('when it is a generic label', () => {
  it('shows the text on the light surface in primary text by default', () => {
    render(<Tag variant="label">Processing</Tag>)
    const tag = screen.getByText('Processing').closest('[data-variant="label"]')
    expect(tag).toHaveAttribute('data-container', 'light')
    expect(tag).toHaveAttribute('data-emphasis', 'primary')
    expect(tag).not.toHaveAttribute('data-tone')
  })

  it('takes the dark or no surface and the secondary text', () => {
    render(
      <Tag variant="label" container="dark" emphasis="secondary">
        Pending
      </Tag>
    )
    const tag = screen.getByText('Pending').closest('[data-variant="label"]')
    expect(tag).toHaveAttribute('data-container', 'dark')
    expect(tag).toHaveAttribute('data-emphasis', 'secondary')
  })

  it('draws its icon before the text, hidden from assistive technology', () => {
    render(
      <Tag variant="label" icon={<svg data-testid="clock" />}>
        Ends in 2d
      </Tag>
    )
    const tag = screen.getByText('Ends in 2d').closest('[data-variant="label"]')!
    const icon = screen.getByTestId('clock').parentElement!
    expect(icon).toHaveAttribute('aria-hidden', 'true')
    expect(tag.firstElementChild).toBe(icon)
  })

  it('draws no icon slot without one', () => {
    render(<Tag variant="label">Processing</Tag>)
    const tag = screen.getByText('Processing').closest('[data-variant="label"]')!
    expect(tag.querySelector('[aria-hidden="true"]')).toBeNull()
  })
})
