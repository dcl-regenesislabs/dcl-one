import { createRoot } from 'react-dom/client'
import { ProfilePic, RarityTag, Tag } from '@dcl/one-ui'
import '@dcl/one-ui/foundations.css'

// A 1x1 white picture, so a loaded picture is measured without the network.
const picture =
  'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=='

createRoot(document.getElementById('root')!).render(
  <main
    style={{
      display: 'flex',
      flexDirection: 'column',
      gap: 16,
      padding: 16,
      background: '#161518'
    }}
  >
    <ProfilePic
      id="pic-56"
      name="Jane Doe"
      alt=""
      src={picture}
      size={56}
      ring={false}
      fallback="gradient"
    />
    <ProfilePic id="pic-56-initials" name="Jane Doe" size={56} ring={false} fallback="gradient" />
    <ProfilePic id="pic-28" name="Jane Doe" alt="" src={picture} size={28} fallback="gradient" />
    <ProfilePic id="pic-28-blank" name="Jane Doe" alt="" size={28} fallback="gradient" />
    <ProfilePic id="pic-72-default" name="Jane Doe" src={picture} />
    <div id="column" style={{ display: 'flex', flexDirection: 'column', width: 320 }}>
      <Tag id="tag-md" variant="category" tone="updates">
        Announcements
      </Tag>
    </div>
    <Tag id="tag-communities" variant="category" tone="communities">
      Community Highlights
    </Tag>
    <Tag id="tag-about" variant="category">
      About Decentraland
    </Tag>
    <Tag id="tag-lg" variant="category" size="lg" tone="ruby">
      Announcements
    </Tag>
    {/* The generic label on each surface, and the item tag: their fills are translucent, so forced colours must replace them. */}
    <Tag id="label-light" variant="label">
      Wearable
    </Tag>
    <Tag id="label-dark" variant="label" container="dark">
      Emote
    </Tag>
    <Tag id="label-secondary" variant="label" emphasis="secondary">
      Polygon
    </Tag>
    <Tag id="label-none" variant="label" container="none">
      Ethereum
    </Tag>
    <Tag id="tag-item" variant="item">
      Upper body
    </Tag>
    {/* The product page's tags: the desktop ones from 768px with a fine pointer, the mobile ones otherwise. */}
    <Tag
      id="tag-item-responsive"
      variant="item"
      viewport="responsive"
      icon={<svg viewBox="0 0 16 16" />}
    >
      Eyewear
    </Tag>
    <Tag id="tag-item-mobile" variant="item" viewport="mobile" icon={<svg viewBox="0 0 16 16" />}>
      Eyewear
    </Tag>
    <span id="rarity-responsive">
      <RarityTag rarity="epic" label="Epic" viewport="responsive" />
    </span>
  </main>
)
