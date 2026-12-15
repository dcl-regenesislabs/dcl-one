import '@testing-library/jest-dom/vitest'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi, type Mock } from 'vitest'
import { createRef, type ComponentProps, type FormEvent, type RefObject } from 'react'
import { renderToString } from 'react-dom/server'
import { Button } from './Button'

afterEach(cleanup)

afterEach(() => {
  vi.resetAllMocks()
})

const preventSubmit = () => vi.fn((event: FormEvent) => event.preventDefault())

describe('when a native Button becomes unavailable', () => {
  describe('and a focused submit button starts loading', () => {
    let submit: Mock

    beforeEach(() => {
      submit = preventSubmit()
    })

    it('should retain focus and its accessible name while loading without submitting', async () => {
      const { rerender } = render(
        <form onSubmit={submit}>
          <Button type="submit">Join</Button>
        </form>
      )
      const control = screen.getByRole('button', { name: 'Join' })
      control.focus()
      rerender(
        <form onSubmit={submit}>
          <Button type="submit" loading>
            Join
          </Button>
        </form>
      )
      expect(control).toHaveFocus()
      expect(control).not.toBeDisabled()
      expect(control).toHaveAttribute('aria-busy', 'true')
      await userEvent.keyboard('{Enter} ')
      fireEvent.click(control)
      expect(submit).not.toHaveBeenCalled()
      expect(control).toHaveAccessibleName('Join')
    })
  })

  describe('and a paging control is aria-disabled', () => {
    let onClick: Mock

    beforeEach(() => {
      onClick = vi.fn()
    })

    it('should retain focus and suppress activation', async () => {
      render(
        <Button aria-disabled onClick={onClick}>
          Next
        </Button>
      )
      const control = screen.getByRole('button', { name: 'Next' })
      await userEvent.tab()
      expect(control).toHaveFocus()
      await userEvent.keyboard('{Enter} ')
      fireEvent.click(control)
      expect(onClick).not.toHaveBeenCalled()
    })
  })

  describe('and a focused link starts and then stops loading', () => {
    let onClick: Mock

    beforeEach(() => {
      onClick = vi.fn()
    })

    it('should remove link navigation while retaining focus and then restore it', () => {
      const { rerender } = render(
        <Button href="/play" onClick={onClick}>
          Play
        </Button>
      )
      const control = screen.getByRole('link', { name: 'Play' })
      control.focus()
      rerender(
        <Button href="/play" onClick={onClick} loading>
          Play
        </Button>
      )
      expect(control).toHaveFocus()
      expect(control).not.toHaveAttribute('href')
      expect(control).toHaveAttribute('tabindex', '0')
      fireEvent.click(control)
      fireEvent(control, new MouseEvent('auxclick', { bubbles: true, cancelable: true, button: 1 }))
      expect(onClick).not.toHaveBeenCalled()
      rerender(
        <Button href="/play" onClick={onClick}>
          Play
        </Button>
      )
      expect(control).toHaveAttribute('href', '/play')
      expect(control).toHaveFocus()
    })
  })

  describe('and a link targets a named window and cancels its click', () => {
    let onClick: Mock

    beforeEach(() => {
      onClick = vi.fn((event: Event) => event.preventDefault())
    })

    it('should preserve the cancellable native link event and a safe rel', () => {
      render(
        <Button href="/play" target="viewer" rel="external" onClick={onClick}>
          Play
        </Button>
      )
      const link = screen.getByRole('link', { name: 'Play' })
      expect(fireEvent.click(link)).toBe(false)
      expect(onClick).toHaveBeenCalledOnce()
      expect(link).toHaveAttribute('rel', 'external noopener noreferrer')
    })
  })

  describe('and its content is explicitly null', () => {
    it('should never substitute captured specimen text', () => {
      render(<Button aria-label="Next">{null}</Button>)
      expect(screen.getByRole('button', { name: 'Next' })).not.toHaveTextContent('Label')
    })
  })

  describe('and it receives start and end icon slots', () => {
    beforeEach(() => {
      render(
        <Button startIcon={<svg data-testid="start" />} endIcon={<svg data-testid="end" />}>
          Join
        </Button>
      )
    })

    it('should keep the accessible name from its label', () => {
      expect(screen.getByRole('button', { name: 'Join' })).toBeInTheDocument()
    })

    it('should expose both slots as decorative icons', () => {
      expect(screen.getByTestId('start').parentElement).toHaveAttribute('aria-hidden', 'true')
      expect(screen.getByTestId('end').parentElement).toHaveAttribute('aria-hidden', 'true')
    })
  })
})

describe('when using the native Button contract', () => {
  it.each([
    'primary',
    'secondary',
    'secondaryLight',
    'secondaryDark',
    'tertiary',
    'quaternary',
    'inverse'
  ] as const)('should render %s with consumer content and a leading icon', (variant) => {
    render(
      <Button variant={variant} size="md" leadingIcon={<svg />} className="wide">
        Join the world
      </Button>
    )
    expect(screen.getByRole('button', { name: 'Join the world' })).toHaveClass('wide')
  })

  it('should mark the secondary-dark look and keep it unavailable while disabled', async () => {
    const click = vi.fn()
    render(
      <Button variant="secondaryDark" size="lg" disabled onClick={click}>
        Cancel
      </Button>
    )
    const button = screen.getByRole('button', { name: 'Cancel' })
    expect(button).toHaveAttribute('data-variant', 'secondaryDark')
    expect(button).toHaveAttribute('aria-disabled', 'true')
    await userEvent.click(button)
    expect(click).not.toHaveBeenCalled()
  })

  describe.each(['primary', 'outline'] as const)(
    'when a destructive %s button is disabled',
    (variant) => {
      it('should preserve the destructive tone and block activation', async () => {
        const click = vi.fn()
        render(
          <Button variant={variant} tone="danger" disabled onClick={click}>
            Remove
          </Button>
        )
        const button = screen.getByRole('button', { name: 'Remove' })
        expect(button).toHaveAttribute('data-tone', 'danger')
        await userEvent.click(button)
        expect(click).not.toHaveBeenCalled()
      })
    }
  )

  describe('and the icon-only variant is named', () => {
    it('should render a named control without text content', () => {
      render(
        <Button variant="iconOnly" aria-label="Close">
          <svg />
        </Button>
      )
      expect(screen.getByRole('button', { name: 'Close' })).toHaveTextContent('')
    })
  })

  describe('and an anchor click is canceled by the caller', () => {
    let onClick: Mock

    beforeEach(() => {
      onClick = vi.fn()
    })

    it('should forward a typed anchor click with its href', async () => {
      render(
        <Button
          href="/jump"
          onClick={(event) => {
            event.preventDefault()
            onClick(event.currentTarget.href)
          }}
        >
          Jump
        </Button>
      )
      await userEvent.click(screen.getByRole('link', { name: 'Jump' }))
      expect(onClick).toHaveBeenCalledWith(expect.stringContaining('/jump'))
    })
  })

  describe('and the href is empty and the rel is already safe', () => {
    beforeEach(() => {
      render(
        <Button href="" target="_blank" rel="noopener  nofollow noreferrer">
          Jump
        </Button>
      )
    })

    it('should preserve the empty href', () => {
      expect(screen.getByText('Jump').closest('a')).toHaveAttribute('href', '')
    })

    it('should preserve the existing rel without duplicates', () => {
      expect(screen.getByText('Jump').closest('a')).toHaveAttribute(
        'rel',
        'noopener nofollow noreferrer'
      )
    })
  })

  describe('and an icon-only button is labelled by another element', () => {
    it('should use aria-labelledby as its accessible name', () => {
      render(
        <>
          <span id="close-label">Close panel</span>
          <Button iconOnly aria-labelledby="close-label" leadingIcon={<svg />} />
        </>
      )
      expect(screen.getByRole('button', { name: 'Close panel' })).toBeInTheDocument()
    })
  })
})

describe('when a paging control is unavailable but must keep keyboard focus', () => {
  describe('and a focused button becomes aria-disabled', () => {
    let onClick: Mock

    beforeEach(() => {
      onClick = vi.fn()
    })

    it('should retain focus and suppress activation', async () => {
      const { rerender } = render(<Button onClick={onClick}>Next</Button>)
      await userEvent.tab()
      const button = screen.getByRole('button', { name: 'Next' })
      expect(button).toHaveFocus()
      rerender(
        <Button aria-disabled onClick={onClick}>
          Next
        </Button>
      )
      expect(button).toHaveFocus()
      expect(button).not.toBeDisabled()
      await userEvent.keyboard('{Enter} ')
      await userEvent.click(button)
      expect(onClick).not.toHaveBeenCalled()
      expect(button).toHaveFocus()
    })
  })

  describe('and a link is aria-disabled', () => {
    let onClick: Mock
    let onAuxClick: Mock

    beforeEach(() => {
      onClick = vi.fn()
      onAuxClick = vi.fn()
    })

    it('should keep the link focusable while suppressing navigation and auxiliary activation', async () => {
      render(
        <Button href="/next" aria-disabled="true" onClick={onClick} onAuxClick={onAuxClick}>
          Next
        </Button>
      )
      const link = screen.getByRole('link', { name: 'Next' })
      expect(link).not.toHaveAttribute('href')
      await userEvent.tab()
      expect(link).toHaveFocus()
      await userEvent.click(link)
      await userEvent.pointer({ keys: '[MouseMiddle]', target: link })
      expect(onClick).not.toHaveBeenCalled()
      expect(onAuxClick).not.toHaveBeenCalled()
    })
  })

  describe('and aria-disabled is false', () => {
    let onClick: Mock

    beforeEach(() => {
      onClick = vi.fn()
    })

    it('should activate once on click', async () => {
      render(
        <Button aria-disabled="false" onClick={onClick}>
          Next
        </Button>
      )
      await userEvent.click(screen.getByRole('button', { name: 'Next' }))
      expect(onClick).toHaveBeenCalledOnce()
    })
  })
})

describe('when a public Button is busy or unavailable', () => {
  describe('and a submit button is loading', () => {
    let onClick: Mock
    let onSubmit: Mock

    beforeEach(() => {
      onClick = vi.fn()
      onSubmit = preventSubmit()
    })

    it('should retain its name, expose busy state and block repeat submits', async () => {
      render(
        <form onSubmit={onSubmit}>
          <Button type="submit" loading onClick={onClick}>
            Save changes
          </Button>
        </form>
      )
      const button = screen.getByRole('button', { name: 'Save changes' })
      expect(button).toHaveAttribute('aria-busy', 'true')
      expect(button).not.toBeDisabled()
      await userEvent.click(button)
      expect(onClick).not.toHaveBeenCalled()
      expect(onSubmit).not.toHaveBeenCalled()
    })
  })

  describe('and a link is loading', () => {
    let onClick: Mock

    beforeEach(() => {
      onClick = vi.fn()
    })

    it('should keep the link named and inactive', async () => {
      render(
        <Button href="/save" loading onClick={onClick}>
          Save changes
        </Button>
      )
      const link = screen.getByRole('link', { name: 'Save changes' })
      expect(link).toHaveAttribute('aria-busy', 'true')
      expect(link).not.toHaveAttribute('href')
      await userEvent.click(link)
      expect(onClick).not.toHaveBeenCalled()
    })
  })

  describe('and a submit button is aria-disabled', () => {
    let onSubmit: Mock

    beforeEach(() => {
      onSubmit = preventSubmit()
    })

    it('should prevent it from submitting its form and keep its focus', async () => {
      render(
        <form onSubmit={onSubmit}>
          <Button type="submit" aria-disabled>
            Save
          </Button>
        </form>
      )
      await userEvent.tab()
      await userEvent.keyboard('{Enter} ')
      expect(onSubmit).not.toHaveBeenCalled()
      expect(screen.getByRole('button', { name: 'Save' })).toHaveFocus()
    })
  })

  describe('and a link is aria-disabled', () => {
    let onClick: Mock

    beforeEach(() => {
      onClick = vi.fn()
    })

    it('should prevent keyboard activation and keep its focus', async () => {
      render(
        <Button href="/next" aria-disabled onClick={onClick}>
          Next
        </Button>
      )
      await userEvent.tab()
      await userEvent.keyboard('{Enter}')
      expect(onClick).not.toHaveBeenCalled()
      expect(screen.getByRole('link', { name: 'Next' })).toHaveFocus()
    })
  })

  it.each(['_blank', '_BLANK', 'help'])('should harden the %s browsing context', (target) => {
    render(
      <Button href="/help" target={target}>
        Help
      </Button>
    )
    expect(screen.getByRole('link', { name: 'Help' })).toHaveAttribute('rel', 'noopener noreferrer')
  })

  describe('and a same-context link has an explicit rel', () => {
    it('should preserve the explicit rel semantics', () => {
      render(
        <Button href="/help" target="_SELF" rel="nofollow">
          Help
        </Button>
      )
      expect(screen.getByRole('link', { name: 'Help' })).toHaveAttribute('rel', 'nofollow')
    })
  })

  describe('and content is supplied only as an accessible name', () => {
    it('should not render a specimen placeholder', () => {
      render(<Button aria-label="Continue" />)
      expect(screen.getByRole('button', { name: 'Continue' })).toHaveTextContent('')
    })
  })

  describe('and a compact button receives children alongside supplied icons', () => {
    it('should render both the icon and the children', () => {
      render(
        <Button iconOnly aria-label="Close" leadingIcon={<svg data-testid="first" />}>
          <svg data-testid="second" />
        </Button>
      )
      expect(screen.getByTestId('first')).toBeInTheDocument()
      expect(screen.getByTestId('second')).toBeInTheDocument()
    })
  })
})

describe('when the public button state changes', () => {
  describe('and a button goes through ready, loading and ready renders', () => {
    let onClick: Mock

    beforeEach(() => {
      onClick = vi.fn()
    })

    it('should retain the same named control and activate only in the ready render', async () => {
      const { rerender } = render(<Button onClick={onClick}>Save changes</Button>)
      const button = screen.getByRole('button', { name: 'Save changes' })
      await userEvent.tab()
      expect(button).toHaveFocus()
      rerender(
        <Button loading onClick={onClick}>
          Save changes
        </Button>
      )
      expect(screen.getByRole('button', { name: 'Save changes' })).toBe(button)
      expect(button).not.toBeDisabled()
      await userEvent.keyboard('{Enter} ')
      await userEvent.pointer({ keys: '[MouseMiddle]', target: button })
      expect(onClick).not.toHaveBeenCalled()
      rerender(<Button onClick={onClick}>Save changes</Button>)
      expect(screen.getByRole('button', { name: 'Save changes' })).toBe(button)
      expect(button).not.toBeDisabled()
      expect(button).not.toHaveAttribute('aria-busy', 'true')
      await userEvent.click(button)
      expect(onClick).toHaveBeenCalledOnce()
    })
  })

  describe('and a link goes through a loading render', () => {
    let onClick: Mock
    let onAuxClick: Mock

    beforeEach(() => {
      onClick = vi.fn()
      onAuxClick = vi.fn()
    })

    it('should block keyboard and auxiliary activation while loading and restore the same link', async () => {
      const { rerender } = render(
        <Button href="/save" onClick={onClick} onAuxClick={onAuxClick}>
          Save changes
        </Button>
      )
      await userEvent.tab()
      const link = screen.getByRole('link', { name: 'Save changes' })
      rerender(
        <Button href="/save" loading onClick={onClick} onAuxClick={onAuxClick}>
          Save changes
        </Button>
      )
      await userEvent.keyboard('{Enter}')
      await userEvent.pointer({ keys: '[MouseMiddle]', target: link })
      expect(onClick).not.toHaveBeenCalled()
      expect(onAuxClick).not.toHaveBeenCalled()
      rerender(
        <Button href="/save" onClick={onClick} onAuxClick={onAuxClick}>
          Save changes
        </Button>
      )
      expect(screen.getByRole('link', { name: 'Save changes' })).toBe(link)
      expect(link).toHaveAttribute('href', '/save')
    })
  })

  describe('and explicit disabled state is present while loading', () => {
    beforeEach(() => {
      render(
        <Button disabled loading>
          Save changes
        </Button>
      )
    })

    it('should expose the busy state', () => {
      expect(screen.getByRole('button', { name: 'Save changes' })).toHaveAttribute(
        'aria-busy',
        'true'
      )
    })

    it('should keep the loading indicator', () => {
      expect(document.querySelector('[data-loading-indicator]')).toBeInTheDocument()
    })
  })

  describe('and typed refs are passed', () => {
    let button: RefObject<HTMLButtonElement | null>
    let link: RefObject<HTMLAnchorElement | null>

    beforeEach(() => {
      button = createRef<HTMLButtonElement>()
      link = createRef<HTMLAnchorElement>()
      render(
        <>
          <Button ref={button}>Save</Button>
          <Button href="/next" ref={link}>
            Next
          </Button>
        </>
      )
    })

    it('should expose the actual native button through its ref', () => {
      expect(button.current).toBe(screen.getByRole('button', { name: 'Save' }))
    })

    it('should expose the actual native anchor through its ref', () => {
      expect(link.current).toBe(screen.getByRole('link', { name: 'Next' }))
    })
  })
})

describe('when an untyped caller passes dangerouslySetInnerHTML', () => {
  const injected = '<b data-injected="yes">Wrong content</b>'
  const untypedProps = (href: string | undefined) =>
    Object.freeze({
      children: 'Save',
      ...(href ? { href } : {}),
      dangerouslySetInnerHTML: Object.freeze({ __html: injected })
    }) as unknown as ComponentProps<typeof Button>

  describe.each([undefined, '/save'])('and the href is %s', (href) => {
    let props: ComponentProps<typeof Button>

    beforeEach(() => {
      props = untypedProps(href)
    })

    it('should render its own label during SSR', () => {
      const html = renderToString(<Button {...props} />)
      expect(html).toContain('Save')
      expect(html).not.toContain('Wrong content')
      expect(html).not.toContain('data-injected')
    })

    it('should render the named native control', () => {
      const { container } = render(<Button {...props} />)
      expect(screen.getByRole(href ? 'link' : 'button', { name: 'Save' })).toBeInTheDocument()
      expect(screen.queryByText('Wrong content')).not.toBeInTheDocument()
      expect(container.querySelector('[data-injected]')).toBeNull()
    })

    it("should leave the caller's props unchanged", () => {
      render(<Button {...props} />)
      expect(
        (props as unknown as { dangerouslySetInnerHTML: { __html: string } })
          .dangerouslySetInnerHTML
      ).toEqual({ __html: injected })
    })
  })
})

describe('when a Button is set inline in running text', () => {
  it('should carry the inline look and keep its label as given', () => {
    render(<Button variant="inline">0xabc (Ana)</Button>)
    const button = screen.getByRole('button', { name: '0xabc (Ana)' })
    expect(button).toHaveAttribute('data-variant', 'inline')
    expect(button).toHaveAttribute('type', 'button')
    expect(button.querySelector('[data-button-label]')?.textContent).toBe('0xabc (Ana)')
  })

  it('should call its handler once per press', async () => {
    const onClick = vi.fn()
    render(
      <Button variant="inline" onClick={onClick}>
        AudioHotLab
      </Button>
    )
    await userEvent.click(screen.getByRole('button', { name: 'AudioHotLab' }))
    expect(onClick).toHaveBeenCalledTimes(1)
  })

  it('should ignore activation while disabled', async () => {
    const onClick = vi.fn()
    render(
      <Button variant="inline" disabled onClick={onClick}>
        AudioHotLab
      </Button>
    )
    await userEvent.click(screen.getByRole('button', { name: 'AudioHotLab' }))
    expect(onClick).not.toHaveBeenCalled()
  })

  it('should stay a link when given an href', () => {
    render(
      <Button variant="inline" href="/profile/0xabc">
        AudioHotLab
      </Button>
    )
    const link = screen.getByRole('link', { name: 'AudioHotLab' })
    expect(link).toHaveAttribute('href', '/profile/0xabc')
    expect(link).toHaveAttribute('data-variant', 'inline')
  })

  // Checked by the typecheck, not at run time: each line fails to compile without its directive.
  it('should not type-check with a size, an icon, a content layout, a loading state or as icon-only', () => {
    // @ts-expect-error An inline Button takes the text's size.
    void (<Button variant="inline" size="sm" label="Ana" />)
    // @ts-expect-error An inline Button has no icon slot.
    void (<Button variant="inline" startIcon={<svg />} label="Ana" />)
    // @ts-expect-error An inline Button keeps its label at its own width.
    void (<Button variant="inline" contentLayout="fill" label="Ana" />)
    // @ts-expect-error An inline Button has no loading state.
    void (<Button variant="inline" loading label="Ana" />)
    // @ts-expect-error An inline Button is text, never icon-only.
    void (<Button variant="inline" iconOnly aria-label="Ana" />)
  })
})

describe('when a Button takes the hud appearance', () => {
  describe('and it renders a button', () => {
    it('should default to the primary variant and the md size, with no radius override', () => {
      render(<Button appearance="hud">Save</Button>)
      const button = screen.getByRole('button', { name: 'Save' })
      expect(button).toHaveAttribute('type', 'button')
      expect(button).toHaveAttribute('data-variant', 'primary')
      expect(button).toHaveAttribute('data-size', 'md')
      expect(button).not.toHaveAttribute('data-radius')
      expect(button).not.toHaveAttribute('appearance')
    })

    it("should carry its variant, size and radius and keep the caller's class", () => {
      render(
        <Button appearance="hud" variant="ghost" size="bare" radius="pill" className="mine">
          Close
        </Button>
      )
      const button = screen.getByRole('button', { name: 'Close' })
      expect(button).toHaveAttribute('data-variant', 'ghost')
      expect(button).toHaveAttribute('data-size', 'bare')
      expect(button).toHaveAttribute('data-radius', 'pill')
      expect(button).toHaveClass('mine')
    })

    it('should lay its children out as its own children, with no wrapper', () => {
      render(
        <Button appearance="hud">
          <i data-testid="glyph" />
          <span>Jump in</span>
        </Button>
      )
      const button = screen.getByRole('button', { name: 'Jump in' })
      expect(screen.getByTestId('glyph').parentElement).toBe(button)
      expect(button.querySelector('[data-button-label]')).toBeNull()
    })

    it('should name itself from label when it has no children', () => {
      render(<Button appearance="hud" label="Retry" />)
      expect(screen.getByRole('button', { name: 'Retry' })).toBeInTheDocument()
    })

    it('should hand its element to a ref', () => {
      const ref = createRef<HTMLButtonElement>()
      render(
        <Button appearance="hud" ref={ref}>
          Save
        </Button>
      )
      expect(ref.current).toBe(screen.getByRole('button', { name: 'Save' }))
    })

    it('should submit its form only as a submit button', async () => {
      const submit = preventSubmit()
      render(
        <form onSubmit={submit}>
          <Button appearance="hud">Plain</Button>
          <Button appearance="hud" type="submit">
            Send
          </Button>
        </form>
      )
      await userEvent.click(screen.getByRole('button', { name: 'Plain' }))
      expect(submit).not.toHaveBeenCalled()
      await userEvent.click(screen.getByRole('button', { name: 'Send' }))
      expect(submit).toHaveBeenCalledTimes(1)
    })

    it('should not answer a click while disabled', async () => {
      const onClick = vi.fn()
      render(
        <Button appearance="hud" disabled onClick={onClick}>
          Send
        </Button>
      )
      const button = screen.getByRole('button', { name: 'Send' })
      expect(button).toBeDisabled()
      await userEvent.click(button)
      expect(onClick).not.toHaveBeenCalled()
    })

    it('should stay enabled and answer a click while only announced as disabled', async () => {
      const onClick = vi.fn()
      render(
        <Button appearance="hud" aria-disabled="true" onClick={onClick}>
          Send
        </Button>
      )
      const button = screen.getByRole('button', { name: 'Send' })
      expect(button).not.toBeDisabled()
      await userEvent.click(button)
      expect(onClick).toHaveBeenCalledTimes(1)
    })
  })

  describe('and it renders a link', () => {
    it('should render an anchor with the same look', () => {
      render(
        <Button appearance="hud" href="/shop" size="sm">
          Shop
        </Button>
      )
      const link = screen.getByRole('link', { name: 'Shop' })
      expect(link).toHaveAttribute('href', '/shop')
      expect(link).toHaveAttribute('data-size', 'sm')
      expect(link).not.toHaveAttribute('type')
    })

    it('should render the square beside a card action as a named link', () => {
      render(
        <Button
          appearance="hud"
          variant="secondary"
          size="cardIcon"
          href="/shop/item"
          aria-label="Open the item on the web"
        >
          <svg aria-hidden="true" />
        </Button>
      )
      const link = screen.getByRole('link', { name: 'Open the item on the web' })
      expect(link).toHaveAttribute('data-size', 'cardIcon')
      expect(link).toHaveAttribute('data-variant', 'secondary')
    })

    it('should protect a link that opens another tab', () => {
      render(
        <Button appearance="hud" href="https://example.com" target="_blank" rel="noopener">
          Open
        </Button>
      )
      expect(screen.getByRole('link', { name: 'Open' })).toHaveAttribute(
        'rel',
        'noopener noreferrer'
      )
    })

    it('should keep a disabled link a link that answers no click', () => {
      const onClick = vi.fn()
      render(
        <Button appearance="hud" href="/shop" disabled onClick={onClick}>
          Shop
        </Button>
      )
      const link = screen.getByRole('link', { name: 'Shop' })
      expect(link).toHaveAttribute('data-disabled')
      expect(fireEvent.click(link)).toBe(false)
      expect(onClick).not.toHaveBeenCalled()
    })

    it('should run the click of an enabled link and mark it with no disabled hook', async () => {
      const onClick = vi.fn((event: { preventDefault: () => void }) => event.preventDefault())
      render(
        <Button appearance="hud" href="/shop" onClick={onClick}>
          Shop
        </Button>
      )
      const link = screen.getByRole('link', { name: 'Shop' })
      expect(link).not.toHaveAttribute('data-disabled')
      await userEvent.click(link)
      expect(onClick).toHaveBeenCalledTimes(1)
    })

    it('should drop the destination of a disabled link', () => {
      render(
        <Button appearance="hud" href="/shop" disabled>
          Shop
        </Button>
      )
      const link = screen.getByText('Shop')
      expect(link).not.toHaveAttribute('href')
      expect(link).toHaveAttribute('aria-disabled', 'true')
    })
  })
})

describe('when a hud Button is an icon control', () => {
  it('should default to the ghost fill and the md size, and report that it is not pressed', () => {
    render(<Button appearance="hud" control="square" aria-label="Close" />)
    const button = screen.getByRole('button', { name: 'Close' })
    expect(button).toHaveAttribute('type', 'button')
    expect(button).toHaveAttribute('data-shape', 'square')
    expect(button).toHaveAttribute('data-variant', 'ghost')
    expect(button).toHaveAttribute('data-size', 'md')
    expect(button).not.toHaveAttribute('data-active')
    expect(button).toHaveAttribute('aria-pressed', 'false')
    expect(button).not.toHaveAttribute('control')
  })

  it("should carry its shape, fill and size and keep the caller's class", () => {
    render(
      <Button appearance="hud" control="pill" variant="faint" size="sm" className="mine">
        3 online
      </Button>
    )
    const button = screen.getByRole('button', { name: '3 online' })
    expect(button).toHaveAttribute('data-shape', 'pill')
    expect(button).toHaveAttribute('data-variant', 'faint')
    expect(button).toHaveAttribute('data-size', 'sm')
    expect(button).toHaveClass('mine')
  })

  it('should carry the smallest size, for a mark inside a row', () => {
    render(
      <Button appearance="hud" control="square" variant="solid" size="xs" aria-label="Clear">
        ×
      </Button>
    )
    expect(screen.getByRole('button', { name: 'Clear' })).toHaveAttribute('data-size', 'xs')
  })

  it('should carry a shape, which the plain hud button does not', () => {
    render(
      <>
        <Button appearance="hud">Plain</Button>
        <Button appearance="hud" control="circle" aria-label="Menu" />
      </>
    )
    expect(screen.getByRole('button', { name: 'Plain' })).not.toHaveAttribute('data-shape')
    expect(screen.getByRole('button', { name: 'Menu' })).toHaveAttribute('data-shape', 'circle')
  })

  it('should not report a link as pressed', () => {
    render(
      <Button appearance="hud" control="pill" href="/shop" active>
        Shop
      </Button>
    )
    const link = screen.getByRole('link', { name: 'Shop' })
    expect(link).not.toHaveAttribute('aria-pressed')
    expect(link).toHaveAttribute('data-active')
  })

  it('should mark an active control and report it as pressed', () => {
    render(<Button appearance="hud" control="circle" active aria-label="People" />)
    const button = screen.getByRole('button', { name: 'People' })
    expect(button).toHaveAttribute('data-active')
    expect(button).toHaveAttribute('aria-pressed', 'true')
  })

  it('should drop aria-pressed when the caller clears it', () => {
    render(
      <Button
        appearance="hud"
        control="square"
        active
        aria-pressed={undefined}
        aria-expanded
        aria-label="More options"
      />
    )
    const button = screen.getByRole('button', { name: 'More options' })
    expect(button).not.toHaveAttribute('aria-pressed')
    expect(button).toHaveAttribute('data-active')
  })

  it('should not call onClick while disabled', async () => {
    const onClick = vi.fn()
    render(
      <Button appearance="hud" control="circle" disabled onClick={onClick} aria-label="Mute" />
    )
    const button = screen.getByRole('button', { name: 'Mute' })
    expect(button).toBeDisabled()
    await userEvent.click(button)
    expect(onClick).not.toHaveBeenCalled()
  })

  it('should drop the destination of a disabled link', () => {
    render(
      <Button appearance="hud" control="pill" href="/shop" disabled>
        Shop
      </Button>
    )
    const link = screen.getByText('Shop')
    expect(link).not.toHaveAttribute('href')
    expect(link).toHaveAttribute('data-disabled')
  })
})

describe('when a hud Button is a header button', () => {
  it('should render a circle with no fill, size or pressed state', () => {
    render(<Button appearance="hud" control="header" aria-label="Close" />)
    const button = screen.getByRole('button', { name: 'Close' })
    expect(button).toHaveAttribute('data-shape', 'circle')
    expect(button).not.toHaveAttribute('data-variant')
    expect(button).not.toHaveAttribute('data-size')
    expect(button).not.toHaveAttribute('aria-pressed')
  })

  it('should render a pill around its children', () => {
    render(
      <Button appearance="hud" control="headerPill" className="mine">
        <span>Ada</span>
      </Button>
    )
    const button = screen.getByRole('button', { name: 'Ada' })
    expect(button).toHaveAttribute('data-shape', 'pill')
    expect(button).toHaveClass('mine')
    expect(button.querySelector('[data-button-label]')).toBeNull()
  })
})

describe('when a Button names the default appearance', () => {
  it('should render as it does without the prop', () => {
    render(<Button appearance="default">Join</Button>)
    const button = screen.getByRole('button', { name: 'Join' })
    expect(button).toHaveAttribute('data-size', 'xl')
    expect(button).not.toHaveAttribute('appearance')
    expect(button.querySelector('[data-button-label]')).not.toBeNull()
  })
})

describe('when an icon-only Button is round', () => {
  it.each([
    [24, 'text'],
    [28, 'dark'],
    [32, 'translucent'],
    [34, 'outline']
  ] as const)('should carry its %ipx diameter and the %s look', (round, variant) => {
    render(
      <Button variant={variant} iconOnly round={round} aria-label="Copy">
        <svg data-testid="glyph" />
      </Button>
    )
    const button = screen.getByRole('button', { name: 'Copy' })
    expect(button).toHaveAttribute('data-round', String(round))
    expect(button).toHaveAttribute('data-variant', variant)
    expect(button).toHaveAttribute('data-icon-only', 'true')
  })

  it('should stay a link with its destination when given an href', () => {
    render(
      <Button
        variant="outline"
        iconOnly
        round={34}
        href="https://example.com/share"
        target="_blank"
        aria-label="Share (opens in a new tab)"
      >
        <svg />
      </Button>
    )
    const link = screen.getByRole('link', { name: 'Share (opens in a new tab)' })
    expect(link).toHaveAttribute('href', 'https://example.com/share')
    expect(link).toHaveAttribute('rel', expect.stringContaining('noopener'))
    expect(link).toHaveAttribute('data-round', '34')
  })

  it('should ignore activation while disabled', async () => {
    const onClick = vi.fn()
    render(
      <Button variant="text" iconOnly round={24} aria-label="Copy" disabled onClick={onClick}>
        <svg />
      </Button>
    )
    await userEvent.click(screen.getByRole('button', { name: 'Copy' }))
    expect(onClick).not.toHaveBeenCalled()
  })

  it('should take no round look on a Button with a text label', () => {
    // An untyped caller: the types allow `round` on icon-only Buttons only.
    const props = { round: 24, variant: 'text' } as unknown as ComponentProps<typeof Button>
    render(<Button {...props}>Copy</Button>)
    expect(screen.getByRole('button', { name: 'Copy' })).not.toHaveAttribute('data-round')
  })

  it('should not type-check without the icon-only contract or with another look', () => {
    // @ts-expect-error A round Button is icon-only.
    void (<Button variant="text" round={24} label="Copy" />)
    // @ts-expect-error A round Button takes the text, outline or dark look.
    void (<Button variant="primary" iconOnly round={24} aria-label="Copy" />)
    // @ts-expect-error A round Button has no size: its diameter is its size.
    void (<Button variant="text" iconOnly round={24} size="sm" aria-label="Copy" />)
    // @ts-expect-error The diameters are 24, 28 and 34px.
    void (<Button variant="text" iconOnly round={30} aria-label="Copy" />)
    expect(true).toBe(true)
  })
})

describe('when an icon-only Button is square', () => {
  it.each(['xl', 'lg', 'md', 'sm', 'xs', 'xxs'] as const)('should carry the %s size', (square) => {
    render(
      <Button variant="translucent" iconOnly square={square} aria-label="Edit picture">
        <svg data-testid="glyph" />
      </Button>
    )
    const button = screen.getByRole('button', { name: 'Edit picture' })
    expect(button).toHaveAttribute('type', 'button')
    expect(button).toHaveAttribute('data-square', square)
    expect(button).toHaveAttribute('data-variant', 'translucent')
    expect(button).not.toHaveAttribute('data-round')
  })

  it('should run its click and refuse one while disabled', async () => {
    const onClick = vi.fn()
    const { rerender } = render(
      <Button variant="translucent" iconOnly square="sm" aria-label="Edit" onClick={onClick}>
        <svg />
      </Button>
    )
    await userEvent.click(screen.getByRole('button', { name: 'Edit' }))
    expect(onClick).toHaveBeenCalledTimes(1)
    rerender(
      <Button
        variant="translucent"
        iconOnly
        square="sm"
        aria-label="Edit"
        onClick={onClick}
        disabled
      >
        <svg />
      </Button>
    )
    await userEvent.click(screen.getByRole('button', { name: 'Edit' }))
    expect(onClick).toHaveBeenCalledTimes(1)
  })

  it('should not type-check with another look, a size or a round diameter', () => {
    // @ts-expect-error A square Button is icon-only.
    void (<Button variant="translucent" square="md" label="Edit" />)
    // @ts-expect-error A square Button takes the translucent look only.
    void (<Button variant="text" iconOnly square="md" aria-label="Edit" />)
    // @ts-expect-error A square Button has no size: its square is its size.
    void (<Button variant="translucent" iconOnly square="md" size="sm" aria-label="Edit" />)
    // @ts-expect-error A Button is round or square, not both.
    void (<Button variant="translucent" iconOnly square="md" round={24} aria-label="Edit" />)
    expect(true).toBe(true)
  })
})

describe('when an icon-only Button has a tooltip', () => {
  it('should show its accessible name in the tip on hover', async () => {
    render(
      <Button variant="translucent" iconOnly square="md" aria-label="Replace picture" tooltip="top">
        <svg />
      </Button>
    )
    await userEvent.hover(screen.getByRole('button', { name: 'Replace picture' }))
    expect(await screen.findByRole('tooltip')).toHaveTextContent('Replace picture')
  })

  it('should show no tip without one', async () => {
    render(
      <Button variant="translucent" iconOnly square="md" aria-label="Replace picture">
        <svg />
      </Button>
    )
    await userEvent.hover(screen.getByRole('button', { name: 'Replace picture' }))
    expect(screen.queryByRole('tooltip')).not.toBeInTheDocument()
  })

  it('should show no tip on a Button with a text label', async () => {
    render(
      <Button tooltip="top" aria-label="Edit the picture">
        Edit
      </Button>
    )
    await userEvent.hover(screen.getByRole('button', { name: 'Edit the picture' }))
    expect(screen.queryByRole('tooltip')).not.toBeInTheDocument()
  })
})

describe('when an icon-only Button sets its icon size', () => {
  it.each([14, 16, 20, 24] as const)('should carry the %ipx icon size', (iconSize) => {
    render(
      <Button variant="text" size="sm" iconOnly iconSize={iconSize} aria-label="Next">
        <svg />
      </Button>
    )
    expect(screen.getByRole('button', { name: 'Next' })).toHaveAttribute(
      'data-icon-size',
      String(iconSize)
    )
  })

  it('should accept the iconOnly variant', () => {
    render(
      <Button variant="iconOnly" iconSize={20} aria-label="Share">
        <svg />
      </Button>
    )
    expect(screen.getByRole('button', { name: 'Share' })).toHaveAttribute('data-icon-size', '20')
  })

  it('should take no icon size on a Button with a text label', () => {
    const props = { iconSize: 16 } as unknown as ComponentProps<typeof Button>
    render(<Button {...props}>Next</Button>)
    const button = screen.getByRole('button', { name: 'Next' })
    expect(button).not.toHaveAttribute('data-icon-size')
    expect(button).not.toHaveAttribute('data-round')
  })

  it('should not type-check on a Button with a text label', () => {
    // @ts-expect-error An icon size needs an icon-only Button.
    void (<Button iconSize={16}>Next</Button>)
    expect(true).toBe(true)
  })
})

describe('when a default Button sets neither round nor icon size', () => {
  it('should render neither attribute', () => {
    render(
      <Button variant="text" size="sm" iconOnly aria-label="Next">
        <svg />
      </Button>
    )
    const button = screen.getByRole('button', { name: 'Next' })
    expect(button).not.toHaveAttribute('data-round')
    expect(button).not.toHaveAttribute('data-icon-size')
  })
})

describe('when a Button keeps its label as written', () => {
  it('should mark the plain label style on a link, and nothing by default', () => {
    render(
      <>
        <Button variant="tertiary" size="md" labelStyle="plain" href="/portfolio">
          My portfolio
        </Button>
        <Button variant="tertiary" size="md">
          Follow
        </Button>
      </>
    )
    expect(screen.getByRole('link', { name: 'My portfolio' })).toHaveAttribute(
      'data-label-style',
      'plain'
    )
    expect(screen.getByRole('button', { name: 'Follow' })).not.toHaveAttribute('data-label-style')
  })

  it('should draw that label in body/sm-strong without capitals, and 20px icons at md', () => {
    const css = readFileSync(join(process.cwd(), 'components/Button/Button.module.css'), 'utf8')
    const rule = (selector: string): string => {
      const start = css.indexOf(`${selector} {`)
      return start < 0 ? '' : css.slice(start, css.indexOf('}', start))
    }
    const plain = rule(".root[data-label-style='plain']")
    expect(plain).toMatch(/text-transform: none;/)
    expect(plain).toMatch(/letter-spacing: normal;/)
    expect(plain).toMatch(/font-weight: 600;/)
    expect(plain).toMatch(/font-size: var\(--dcl-font-size-body-sm-strong\);/)
    expect(plain).toMatch(/line-height: 1\.5;/)
    expect(rule(".root[data-label-style='plain'][data-size='md']")).toMatch(
      /--button-icon-size: 20px;/
    )
  })
})
