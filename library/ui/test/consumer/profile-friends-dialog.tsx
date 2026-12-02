import { useState, type ComponentProps } from 'react'
import { createRoot } from 'react-dom/client'
import { ProfileFriendsButton, ProfileFriendsDialog } from '@dcl/one-ui'
import '../../foundations/foundations.css'

const friends = Array.from({ length: 41 }, (_, index) => {
  const address = '0x' + (256 + index).toString(16).padStart(40, '0')
  return {
    key: address,
    href: '/profile/' + address,
    name: 'Fixture friend ' + (index + 1),
    addressLabel: address.slice(0, 6) + '...' + address.slice(-4)
  }
})

function Link({ to, ...props }: ComponentProps<'a'> & { to: string }) {
  return <a href={to} {...props} />
}

function Fixture() {
  const [open, setOpen] = useState(false)
  const [size, setSize] = useState(20)
  const [failed, setFailed] = useState(false)
  const mutual = new URLSearchParams(location.search).has('mutual')

  return (
    <main>
      <ProfileFriendsButton count={friends.length} mutual={mutual} onOpen={() => setOpen(true)} />
      {open ? (
        <ProfileFriendsDialog
          mutual={mutual}
          total={friends.length}
          friends={friends.slice(0, size)}
          pending={false}
          failed={false}
          loadingMore={false}
          showMore={size < friends.length}
          moreFailed={failed}
          close={() => setOpen(false)}
          onRetry={() => undefined}
          onMore={() => {
            if (size === 40 && !failed) setFailed(true)
            else {
              setFailed(false)
              setSize(size + 20)
            }
          }}
          linkComponent={Link}
        />
      ) : null}
    </main>
  )
}

createRoot(document.getElementById('root')!).render(<Fixture />)
