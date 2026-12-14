import { createRoot } from 'react-dom/client'
import { Button } from '../../components/Button/Button'
import { CardActionButton } from '../../components/CardActionButton/CardActionButton'
import { PlaceCard } from '../../components/PlaceCard/PlaceCard'
import '../../foundations/foundations.css'

const actions = ['Like', 'Dislike', 'Favorite', 'Home', 'Share'].map((label) => (
  <CardActionButton key={label} aria-label={label} icon={<span aria-hidden="true">+</span>} />
))
const place = {
  title: 'A long place name that must stay on one line at every width',
  href: '#details',
  jumpHref: '#jump',
  coords: '100,91',
  live: true,
  liveEventName: 'Live event',
  featured: true,
  rating: 87,
  players: 24,
  playersLabel: '24 players',
  friends: (
    <span aria-label="Connected friends" style={{ display: 'inline-block', width: 72 }}>
      +5
    </span>
  )
}
const root = createRoot(document.getElementById('root')!)
root.render(
  <div style={{ display: 'flex', gap: 12 }}>
    {(['web', 'explorer'] as const).map((product) => (
      <div key={product} style={{ width: 358, flex: 'none' }}>
        <div id={product}>
          <PlaceCard
            {...place}
            product={product}
            actions={actions}
            creator={{ name: 'Ada', profileHref: product === 'web' ? '#profile' : undefined }}
          />
        </div>
        <div id={`${product}-loading`}>
          <PlaceCard product={product} loading />
        </div>
        <div id={`${product}-travel`}>
          <PlaceCard {...place} product={product} creator={{ name: 'Ada' }} />
        </div>
        <div id={`${product}-avatar`}>
          <PlaceCard
            {...place}
            product={product}
            creator={{ name: 'PlayerName', fallbackInitial: true, profileHref: '#author' }}
          />
        </div>
        <div id={`${product}-password`}>
          <PlaceCard
            {...place}
            product={product}
            access="password"
            actions={actions}
            accessAction={<Button>Enter password</Button>}
          />
        </div>
        <div id={`${product}-invited`}>
          <PlaceCard
            {...place}
            product={product}
            access="no-access"
            accessLabel="Invited only"
            accessAction={<button type="button">Unlock</button>}
            actions={actions}
          />
        </div>
      </div>
    ))}
    <div id="picker" style={{ width: 285.5, flex: 'none', alignSelf: 'start' }}>
      <PlaceCard
        product="explorer"
        title="Select a place"
        openAction={() => {
          document.getElementById('picker')!.dataset.selected = 'true'
        }}
      />
    </div>
    <div id="live" style={{ width: 405, flex: 'none', alignSelf: 'start' }}>
      <PlaceCard
        variant="live"
        title="Live place"
        href="#live-details"
        jumpHref="#live-jump"
        creator={{ name: 'Ada', profileHref: '#live-profile' }}
      />
    </div>
  </div>
)
