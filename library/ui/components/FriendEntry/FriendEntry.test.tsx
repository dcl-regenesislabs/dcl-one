import { readdirSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import type { ComponentProps } from 'react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { FriendEntry } from './FriendEntry'

describe('FriendEntry', () => {
  describe('when rendered in a Sites profile', () => {
    let onOpen: ReturnType<typeof vi.fn<() => void>>

    beforeEach(() => {
      onOpen = vi.fn()
      const Link = ({ to, ...props }: Omit<ComponentProps<'a'>, 'href'> & { to: string }) => (
        <a href={to} {...props} />
      )
      render(
        <FriendEntry
          appearance="web"
          avatar={<span />}
          name="PlayerName"
          description="0x123"
          href="/profile/0x123"
          linkComponent={Link}
          onOpen={onOpen}
        />
      )
    })

    it('should expose the profile link with the visible identity', () => {
      expect(screen.getByRole('link', { name: /PlayerName\s*0x123/ })).toHaveAttribute(
        'href',
        '/profile/0x123'
      )
    })

    it('should run the open callback when the profile link is followed', async () => {
      await userEvent.click(screen.getByRole('link'))
      expect(onOpen).toHaveBeenCalledTimes(1)
    })
  })

  describe('when rendered in the HUD', () => {
    let onOpen: ReturnType<typeof vi.fn<() => void>>
    let onMenu: ReturnType<typeof vi.fn<() => void>>
    let onChat: ReturnType<typeof vi.fn<() => void>>

    beforeEach(() => {
      onOpen = vi.fn()
      onMenu = vi.fn()
      onChat = vi.fn()
      render(
        <FriendEntry
          appearance="hud"
          avatar={<span />}
          name="PlayerName"
          onOpen={onOpen}
          onAvatarMenu={onMenu}
          actions={<button onClick={onChat}>Chat</button>}
        />
      )
    })

    it('should activate the profile from the keyboard without triggering the other actions', async () => {
      await userEvent.tab()
      await userEvent.keyboard('{Enter}')
      expect([
        onOpen.mock.calls.length,
        onMenu.mock.calls.length,
        onChat.mock.calls.length
      ]).toEqual([1, 0, 0])
    })

    it('should activate the portrait and chat independently of the profile', async () => {
      await userEvent.click(screen.getByRole('button', { name: 'Open menu' }))
      await userEvent.click(screen.getByRole('button', { name: 'Chat' }))
      expect([
        onOpen.mock.calls.length,
        onMenu.mock.calls.length,
        onChat.mock.calls.length
      ]).toEqual([0, 1, 1])
    })

    it('should give the portrait the HUD menu sound', () => {
      expect(screen.getByRole('button', { name: 'Open menu' })).toHaveAttribute(
        'data-ui-sound',
        'menu'
      )
    })
  })

  describe('when the HUD row has its menu open', () => {
    it('should mark the row so it keeps its revealed state', () => {
      render(
        <FriendEntry
          appearance="hud"
          avatar={<span />}
          name="PlayerName"
          onOpen={vi.fn()}
          onAvatarMenu={vi.fn()}
          actions={null}
          menuOpen
        />
      )
      expect(screen.getByRole('button', { name: 'Open menu' }).parentElement).toHaveAttribute(
        'data-menu-open'
      )
    })
  })

  describe('when the HUD row has its menu closed', () => {
    it('should not mark the row', () => {
      render(
        <FriendEntry
          appearance="hud"
          avatar={<span />}
          name="PlayerName"
          onOpen={vi.fn()}
          onAvatarMenu={vi.fn()}
          actions={null}
          menuOpen={false}
        />
      )
      expect(
        screen.getByRole('button', { name: 'Open menu' }).parentElement
      ).not.toHaveAttribute('data-menu-open')
    })
  })

  describe('when its stylesheet names a foundation token', () => {
    // Vitest runs from library/ui (its config's root), where jsdom gives no file URL for this module.
    const css = readFileSync(join(process.cwd(), 'components/FriendEntry/FriendEntry.module.css'), 'utf8')
    const foundations = (dir: string): string =>
      readdirSync(join(process.cwd(), dir), { withFileTypes: true, recursive: true })
        .filter((entry) => entry.isFile() && entry.name.endsWith('.css'))
        .map((entry) => readFileSync(join(entry.parentPath, entry.name), 'utf8'))
        .join('\n')
    const defined = new Set(
      [...foundations('foundations').matchAll(/(--dcl-[\w-]+)\s*:/g)].map((match) => match[1])
    )

    it('should name only tokens the foundations define', () => {
      const used = [...css.matchAll(/var\((--dcl-[\w-]+)/g)].map((match) => match[1])
      expect(used.length).toBeGreaterThan(0)
      expect(used.filter((name) => !defined.has(name))).toEqual([])
    })
  })
})
