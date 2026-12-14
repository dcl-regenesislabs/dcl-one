// @vitest-environment jsdom
import { cleanup, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { createRef } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import { ProfileMoreActions } from './ProfileMoreActions'

// The @dcl/one-ui entry re-exports this module, so loading the entry from it would be a circular import.
const entry = vi.hoisted(() => ({ loaded: false }))
vi.mock('../../../index', async (original) => {
  entry.loaded = true
  return original()
})

afterEach(cleanup)

type Actions = Parameters<typeof ProfileMoreActions>[0]['actions']

describe('ProfileMoreActions', () => {
  let user: ReturnType<typeof userEvent.setup>
  let actions: Actions

  beforeEach(() => {
    user = userEvent.setup()
  })

  afterEach(() => {
    vi.resetAllMocks()
  })

  describe('when it is operated from the keyboard', () => {
    beforeEach(() => {
      actions = [
        { label: 'Block', icon: null, onSelect: vi.fn() },
        { label: 'Unavailable', icon: null, disabled: true, onSelect: vi.fn() },
        { label: 'Share', icon: null, onSelect: vi.fn() }
      ]
      render(
        <>
          <ProfileMoreActions actions={actions} />
          <button type="button">Next</button>
        </>
      )
    })

    it('should open from the keyboard, skip disabled items and return focus on Escape', async () => {
      const trigger = screen.getByRole('button', { name: 'More actions' })
      await user.tab()
      expect(document.activeElement).toBe(trigger)

      await user.keyboard('{ArrowDown}')
      expect(document.activeElement).toBe(screen.getByRole('menuitem', { name: 'Block' }))
      await user.keyboard('{ArrowDown}')
      expect(document.activeElement).toBe(screen.getByRole('menuitem', { name: 'Share' }))
      await user.keyboard('{ArrowDown}')
      expect(document.activeElement).toBe(screen.getByRole('menuitem', { name: 'Block' }))
      await user.keyboard('{ArrowUp}')
      expect(document.activeElement).toBe(screen.getByRole('menuitem', { name: 'Share' }))

      await user.keyboard('{Escape}')
      expect(screen.queryByRole('menu')).toBeNull()
      expect(document.activeElement).toBe(trigger)
    })

    it('should open on the last enabled item with ArrowUp', async () => {
      await user.tab()
      await user.keyboard('{ArrowUp}')
      expect(screen.getByRole('menu', { name: 'More actions' })).toBeTruthy()
      expect(document.activeElement).toBe(screen.getByRole('menuitem', { name: 'Share' }))
    })

    it('should close when Tab moves on from the menu', async () => {
      await user.tab()
      await user.keyboard('{ArrowDown}')
      await user.tab()
      expect(screen.queryByRole('menu')).toBeNull()
      expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Next' }))
    })

    it('should run a chosen action once and close, and run nothing for a disabled one', async () => {
      await user.click(screen.getByRole('button', { name: 'More actions' }))
      await user.click(screen.getByRole('menuitem', { name: 'Unavailable' }))
      expect(actions[1].onSelect).not.toHaveBeenCalled()
      expect(screen.getByRole('menu')).toBeTruthy()
      await user.click(screen.getByRole('menuitem', { name: 'Share' }))
      expect(actions[2].onSelect).toHaveBeenCalledTimes(1)
      expect(screen.queryByRole('menu')).toBeNull()
    })
  })

  describe('when it has a label and a trigger ref', () => {
    it('should draw a button with the label, name the menu after it and hand the button to the ref', async () => {
      const triggerRef = createRef<HTMLButtonElement>()
      render(
        <ProfileMoreActions
          label="Share"
          triggerRef={triggerRef}
          actions={[{ label: 'Copy link', icon: null, onSelect: vi.fn() }]}
        />
      )
      const trigger = screen.getByRole('button', { name: 'Share' })
      expect(trigger.textContent).toContain('Share')
      expect(triggerRef.current).toBe(trigger)
      await user.click(trigger)
      expect(screen.getByRole('menu', { name: 'Share' })).toBeTruthy()
    })
  })

  describe('when the trigger is clicked', () => {
    beforeEach(async () => {
      actions = [
        { label: 'Unavailable', icon: null, disabled: true, onSelect: vi.fn() },
        { label: 'Share', icon: null, onSelect: vi.fn() }
      ]
      render(<ProfileMoreActions actions={actions} />)
      await user.click(screen.getByRole('button', { name: 'More actions' }))
    })

    it('should open the menu with the focus on its first enabled action', () => {
      expect(screen.getByRole('menu')).toBeTruthy()
      expect(document.activeElement).toBe(screen.getByRole('menuitem', { name: 'Share' }))
    })

    describe('and the user presses Escape', () => {
      beforeEach(async () => {
        await user.keyboard('{Escape}')
      })

      it('should close the menu with the focus back on the trigger', () => {
        expect(screen.queryByRole('menu')).toBeNull()
        expect(document.activeElement).toBe(screen.getByRole('button', { name: 'More actions' }))
      })
    })

    describe('and the user chooses an action', () => {
      beforeEach(async () => {
        await user.click(screen.getByRole('menuitem', { name: 'Share' }))
      })

      it('should run it with the focus back on the trigger', () => {
        expect(actions[1].onSelect).toHaveBeenCalledTimes(1)
        expect(document.activeElement).toBe(screen.getByRole('button', { name: 'More actions' }))
      })
    })

    describe('and the user presses outside the open menu', () => {
      beforeEach(async () => {
        await user.click(document.body)
      })

      it('should close the menu', () => {
        expect(screen.queryByRole('menu')).toBeNull()
      })
    })
  })

  it('should not load the @dcl/one-ui entry, which re-exports it', () => {
    expect(entry.loaded).toBe(false)
  })
})
