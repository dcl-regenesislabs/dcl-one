import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it, vi } from 'vitest'

import { ShopMyItemsView } from './ShopMyItemsView'

describe('ShopMyItemsView', () => {
  it('renders the owned content for a signed-in shopper', () => {
    render(
      <ShopMyItemsView signedIn>
        <p>Owned wearables</p>
      </ShopMyItemsView>
    )

    expect(screen.getByRole('heading', { name: 'My items', level: 1 })).toBeInTheDocument()
    expect(screen.getByText('Owned wearables')).toBeVisible()
    expect(screen.queryByTestId('shop-signin-gate')).not.toBeInTheDocument()
  })

  it('calls the host sign-in action when it is available', async () => {
    const onSignIn = vi.fn()
    render(<ShopMyItemsView signedIn={false} signInArt="/sign-in.svg" onSignIn={onSignIn} />)

    await userEvent.click(screen.getByRole('button', { name: 'Sign in' }))

    expect(onSignIn).toHaveBeenCalledOnce()
  })

  it('shows the sign-in explanation when the host has no sign-in action', () => {
    render(<ShopMyItemsView signedIn={false} signInArt="/sign-in.svg" />)

    expect(
      screen.getByRole('heading', { name: 'Sign In to view your items', level: 2 })
    ).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Sign in' })).not.toBeInTheDocument()
  })
})
