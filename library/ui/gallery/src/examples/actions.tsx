import { useState } from 'react'
import {
  Button,
  ButtonSplit,
  BarButton,
  CardActionButton,
  CardActionLink,
  Chip,
  CloseButton,
  CopyFeedback,
  FriendCTA,
  GeneralAdd,
  GeneralAddToCalendar,
  GeneralBell,
  GeneralCopy,
  GeneralEdit,
  GeneralExternalLink,
  GeneralLink,
  GeneralZoomIn,
  GeneralRightArrow,
  HintsButton,
  KeyCap,
  FavoriteCounter,
  MarkAsFavorite,
  type MarkAsFavoriteViewport,
  MenusNotifications,
  MenusPlayers,
  MenusSettings,
  MenusShare,
  GeneralStar,
  ButtonDownload,
  CreditsButton,
  JumpInCTA,
  JumpInIcon,
  ProfilePic,
  RailButton,
  SocialLink,
  ToggleIconTextButton,
  type FriendCTAStatus
} from '@dcl/one-ui'
import type { GalleryEntry } from '../registry'
import { people } from './data'
import layout from './layout.module.css'

const favoriteSizes = ['xl', 'lg', 'md', 'sm'] as const

// A fake request: the heart is busy for 800ms, then flips.
function FavoriteToggle({ viewport, label }: { viewport: MarkAsFavoriteViewport; label: string }) {
  const [selected, setSelected] = useState(false)
  const [busy, setBusy] = useState(false)
  return (
    <MarkAsFavorite
      selected={selected}
      busy={busy}
      viewport={viewport}
      aria-label={label}
      onClick={() => {
        setBusy(true)
        setTimeout(() => {
          setSelected((value) => !value)
          setBusy(false)
        }, 800)
      }}
    />
  )
}

// The product page's counter: the heart toggles after a fake 800ms request, the count follows.
function FavoriteCounterToggle({ theme }: { theme: 'light' | 'dark' }) {
  const [selected, setSelected] = useState(false)
  const [busy, setBusy] = useState(false)
  return (
    <FavoriteCounter
      theme={theme}
      selected={selected}
      busy={busy}
      aria-label={selected ? 'Unfavorite Hat' : 'Favorite Hat'}
      count={{ text: selected ? '13' : '12' }}
      onToggle={() => {
        setBusy(true)
        setTimeout(() => {
          setSelected((value) => !value)
          setBusy(false)
        }, 800)
      }}
    />
  )
}

function ToggleIconTextButtonExample({
  product,
  viewport
}: {
  product: 'web' | 'explorer'
  viewport: 'desktop' | 'mobile'
}) {
  const [selected, setSelected] = useState('xl')
  return (
    <div className={layout.stack}>
      {(['xl', 'lg', 'md', 'sm'] as const).map((size) => (
        <div key={size} className={layout.row}>
          <ToggleIconTextButton
            label={`Selected ${size}`}
            icon={<GeneralStar aria-hidden="true" />}
            selected={selected === size}
            onClick={() => setSelected(size)}
            product={product}
            size={size}
            viewport={viewport}
          />
          <ToggleIconTextButton
            label="Default"
            icon={<GeneralStar aria-hidden="true" />}
            selected={false}
            product={product}
            size={size}
            viewport={viewport}
          />
          <ToggleIconTextButton
            label="Disabled"
            icon={<GeneralStar aria-hidden="true" />}
            selected={false}
            disabled
            product={product}
            size={size}
            viewport={viewport}
          />
        </div>
      ))}
    </div>
  )
}

const variants = [
  'primary',
  'secondary',
  'secondaryLight',
  'secondaryDark',
  'outline',
  'dark',
  'text',
  'tertiary',
  'quaternary'
] as const
const sizes = ['xl', 'lg', 'md', 'sm'] as const
const splitItems = [
  { label: 'Save as draft' },
  { label: 'Schedule' },
  { kind: 'separator' as const },
  { label: 'Discard', danger: true }
]
const friendStatuses: FriendCTAStatus[] = ['add', 'sent', 'friend', 'reject', 'blocked']

export const actionEntries: GalleryEntry[] = [
  {
    name: 'Button',
    group: 'Actions',
    summary: 'Native button, or an anchor with href.',
    components: ['Button'],
    examples: [
      {
        id: 'variants',
        title: 'Variants',
        note: 'tertiary and quaternary are aliases of outline and dark.',
        render: () => (
          <div className={layout.row}>
            {variants.map((variant) => (
              <Button key={variant} variant={variant} size="md">
                {variant}
              </Button>
            ))}
          </div>
        )
      },
      {
        id: 'light',
        title: 'Light-surface variants',
        surface: 'light',
        render: () => (
          <div className={layout.row}>
            <Button variant="outlineOnLight" size="md">
              outlineOnLight
            </Button>
            <Button variant="inverse" size="md">
              inverse
            </Button>
          </div>
        )
      },
      {
        id: 'inline',
        title: 'Inline in running text',
        note: 'inline takes the surrounding font and colour, keeps its case and underlines on hover.',
        render: () => (
          <p style={{ margin: 0 }}>
            Created by <Button variant="inline">AudioHotLab</Button> on Genesis City.
          </p>
        )
      },
      {
        id: 'plain-label',
        title: 'A label kept as written',
        note: 'labelStyle="plain" draws a title someone wrote in body/sm-strong, with 20px icons at md: a profile\'s link buttons.',
        render: () => (
          <div className={layout.row}>
            <Button
              variant="tertiary"
              size="md"
              labelStyle="plain"
              href="#link"
              startIcon={<GeneralLink />}
              endIcon={<GeneralExternalLink />}
            >
              My portfolio
            </Button>
          </div>
        )
      },
      {
        id: 'sizes',
        title: 'Sizes, desktop and mobile',
        render: () => (
          <div className={layout.stack}>
            {(['desktop', 'mobile'] as const).map((viewport) => (
              <div key={viewport} className={layout.row}>
                {sizes.map((size) => (
                  <Button key={size} size={size} viewport={viewport}>
                    {`${size} ${viewport}`}
                  </Button>
                ))}
              </div>
            ))}
          </div>
        )
      },
      {
        id: 'states',
        title: 'States',
        render: () => (
          <div className={layout.row}>
            <Button size="md" forceState="hover">
              Hover
            </Button>
            <Button size="md" forceState="pressed">
              Pressed
            </Button>
            <Button size="md" forceState="focus">
              Focus
            </Button>
            <Button size="md" disabled>
              Disabled
            </Button>
            <Button size="md" aria-disabled="true">
              aria-disabled
            </Button>
            <Button size="md" loading>
              Loading
            </Button>
          </div>
        )
      },
      {
        id: 'round',
        title: 'Round icon-only and icon size',
        note: 'round is 24, 28, 32 or 34px across, in the text, outline, dark or translucent look; iconSize forces the icon of an icon-only Button to 14, 16, 20 or 24px.',
        render: () => (
          <div className={layout.row}>
            <Button variant="text" iconOnly round={24} iconSize={16} aria-label="Copy address">
              <GeneralCopy />
            </Button>
            <Button variant="dark" iconOnly round={28} iconSize={14} aria-label="Edit picture">
              <GeneralEdit />
            </Button>
            <Button variant="outline" iconOnly round={34} iconSize={16} aria-label="Copy link">
              <SocialLink />
            </Button>
            <Button variant="translucent" iconOnly round={32} iconSize={20} aria-label="Zoom in">
              <GeneralZoomIn />
            </Button>
            <Button variant="text" size="sm" iconOnly iconSize={20} aria-label="Copy">
              <GeneralCopy />
            </Button>
          </div>
        )
      },
      {
        id: 'square',
        title: "Square icon-only (Figma's button-icon), every size",
        note: 'square is xl 56, lg 48, md 40, sm 32, xs 22 or xxs 16px, in the translucent look; tooltip shows the aria-label on hover and focus.',
        render: () => (
          <div className={layout.row}>
            {(['xl', 'lg', 'md', 'sm', 'xs', 'xxs'] as const).map((square) => (
              <Button
                key={square}
                variant="translucent"
                iconOnly
                square={square}
                aria-label={`Edit (${square})`}
                tooltip="top"
              >
                <GeneralEdit />
              </Button>
            ))}
          </div>
        )
      },
      {
        id: 'square-disabled',
        title: 'Square icon-only, disabled',
        render: () => (
          <Button
            variant="translucent"
            iconOnly
            square="sm"
            aria-label="Edit"
            tooltip="top"
            disabled
          >
            <GeneralEdit />
          </Button>
        )
      },
      {
        id: 'hud',
        title: 'Explorer HUD',
        render: () => (
          <div className={layout.rows}>
            <div className={layout.strip}>
              {(
                ['primary', 'accent', 'secondary', 'ghost', 'dark', 'tint', 'darkOutline'] as const
              ).map((variant) => (
                <Button key={variant} appearance="hud" variant={variant}>
                  {variant}
                </Button>
              ))}
              <Button appearance="hud" disabled>
                Disabled
              </Button>
            </div>
            <div className={layout.strip}>
              {(
                [
                  'sm',
                  'md',
                  'lg',
                  'row',
                  'card',
                  'header',
                  'modal',
                  'dialog',
                  'cta',
                  'start'
                ] as const
              ).map((size) => (
                <Button key={size} appearance="hud" size={size}>
                  {size}
                </Button>
              ))}
            </div>
            <div className={layout.strip}>
              <Button appearance="hud" variant="light">
                light
              </Button>
              <Button appearance="hud" variant="outline">
                outline
              </Button>
              <Button appearance="hud" variant="whisper" size="start">
                whisper
              </Button>
              <Button appearance="hud" variant="method" size="start">
                method
              </Button>
              <Button appearance="hud" size="row" variant="secondary">
                row
              </Button>
              <Button appearance="hud" size="sm" radius="md">
                radius md
              </Button>
              <Button appearance="hud" size="card">
                Buy
              </Button>
              <Button
                appearance="hud"
                variant="secondary"
                size="cardIcon"
                href="#item"
                aria-label="Open the item on the web"
              >
                <GeneralExternalLink size={20} />
              </Button>
            </div>
            <div className={layout.strip}>
              {(
                [
                  'scrim',
                  'faint',
                  'veil',
                  'glass',
                  'shade',
                  'primary',
                  'clear',
                  'navigate',
                  'navigateExit'
                ] as const
              ).map((variant) => (
                <Button
                  key={variant}
                  appearance="hud"
                  size="bare"
                  variant={variant}
                  style={{ height: 46, padding: '0 20px' }}
                >
                  {variant}
                </Button>
              ))}
            </div>
          </div>
        )
      },
      {
        id: 'hud-controls',
        title: 'Explorer HUD controls',
        render: () => (
          <div className={layout.rows}>
            <div className={layout.strip}>
              {(['ghost', 'solid', 'dark', 'faint'] as const).map((variant) => (
                <Button
                  key={variant}
                  appearance="hud"
                  control="square"
                  variant={variant}
                  aria-label={`${variant} control`}
                >
                  ×
                </Button>
              ))}
              <Button appearance="hud" control="square" variant="solid" active aria-label="Active">
                ×
              </Button>
              <Button appearance="hud" control="square" disabled aria-label="Disabled">
                ×
              </Button>
            </div>
            <div className={layout.strip}>
              {(['xs', 'sm', 'md', 'lg'] as const).map((size) => (
                <Button
                  key={size}
                  appearance="hud"
                  control="circle"
                  variant="solid"
                  size={size}
                  aria-label={`${size} circle`}
                >
                  ×
                </Button>
              ))}
              <Button appearance="hud" control="pill" variant="dark">
                12 online
              </Button>
            </div>
            <div className={layout.strip}>
              <Button appearance="hud" control="header" aria-label="Close">
                ×
              </Button>
              <Button appearance="hud" control="headerPill" style={{ padding: '0 16px' }}>
                Ada
              </Button>
            </div>
          </div>
        )
      },
      {
        id: 'content',
        title: 'Icons, links and icon-only',
        render: () => (
          <div className={layout.stack}>
            <div className={layout.row}>
              <Button
                variant="secondaryLight"
                size="md"
                leadingIcon={<GeneralBell size={20} aria-hidden="true" />}
              >
                Remind me
              </Button>
              <Button size="md" leadingIcon={<GeneralAdd size={20} aria-hidden="true" />}>
                Leading icon
              </Button>
              <Button
                size="md"
                variant="secondary"
                trailingIcon={<GeneralRightArrow size={20} aria-hidden="true" />}
              >
                Trailing icon
              </Button>
              <Button size="md" variant="outline" href="#docs">
                Link
              </Button>
              <Button size="md" variant="iconOnly" aria-label="Share">
                <MenusShare size={20} aria-hidden="true" />
              </Button>
            </div>
            <div className={layout.narrow}>
              <Button
                size="md"
                contentLayout="fill"
                style={{ width: '100%' }}
                leadingIcon={<GeneralStar size={20} aria-hidden="true" />}
                trailingIcon={<GeneralRightArrow size={20} aria-hidden="true" />}
              >
                Fill layout
              </Button>
            </div>
          </div>
        )
      }
    ]
  },
  {
    name: 'ButtonSplit',
    group: 'Actions',
    summary: 'A main action and a chevron that opens a menu of related actions.',
    components: ['ButtonSplit'],
    examples: [
      ...(['primary', 'secondary'] as const).map((variant) => ({
        id: `${variant}-sizes`,
        title: `${variant === 'primary' ? 'Primary' : 'Secondary'} · sizes, desktop and mobile`,
        render: () => (
          <div className={layout.stack}>
            {(['desktop', 'mobile'] as const).map((viewport) => (
              <div key={viewport} className={layout.row}>
                {sizes.map((size) => (
                  <ButtonSplit
                    key={size}
                    variant={variant}
                    size={size}
                    viewport={viewport}
                    label={`${size} ${viewport}`}
                    menuLabel={`More ${size} ${viewport} actions`}
                    items={splitItems}
                  />
                ))}
              </div>
            ))}
          </div>
        )
      })),
      {
        id: 'icon',
        title: 'With an icon · sizes',
        render: () => (
          <div className={layout.stack}>
            {(['primary', 'secondary'] as const).map((variant) => (
              <div key={variant} className={layout.row}>
                {sizes.map((size) => (
                  <ButtonSplit
                    key={size}
                    variant={variant}
                    size={size}
                    icon={<JumpInIcon />}
                    label={`Jump in ${size}`}
                    menuLabel={`More ${variant} ${size} jump options`}
                    items={splitItems}
                  />
                ))}
              </div>
            ))}
          </div>
        )
      },
      ...(['primary', 'secondary'] as const).map((variant) => ({
        id: `${variant}-states`,
        title: `${variant === 'primary' ? 'Primary' : 'Secondary'} · states`,
        note: 'Hover and pressed are forced on one part. Press the chevron of the last one to see the open state.',
        render: () => (
          <div className={layout.row}>
            {(['main', 'menu'] as const).flatMap((part) =>
              (['hover', 'pressed'] as const).map((state) => (
                <ButtonSplit
                  key={`${part}-${state}`}
                  variant={variant}
                  size="md"
                  label={`${part} ${state}`}
                  menuLabel={`More actions (${part} ${state})`}
                  items={splitItems}
                  forceState={{ part, state }}
                />
              ))
            )}
            <ButtonSplit
              variant={variant}
              size="md"
              label="Disabled"
              menuLabel="More actions (disabled)"
              items={splitItems}
              disabled
            />
            <ButtonSplit
              variant={variant}
              size="md"
              label="No entries"
              menuLabel="More actions (none)"
              items={[]}
            />
            <ButtonSplit
              variant={variant}
              size="md"
              label="Default"
              menuLabel="More actions"
              items={splitItems}
            />
          </div>
        )
      }))
    ]
  },
  {
    name: 'Chip',
    group: 'Actions',
    summary: 'A filter chip: a toggle with an optional icon and an optional clear button.',
    components: ['Chip'],
    examples: [
      {
        id: 'variants',
        title:
          'Light and dark, at rest, selected, and selected with a clear button; then dark pills with the plain label',
        render: () => (
          <div className={layout.rows}>
            <div className={layout.strip}>
              <Chip label="All" />
              <Chip label="Hats" selected />
              <Chip label="Hats" selected onClear={() => {}} clearLabel="Clear Hats" />
              <Chip
                label="Starred"
                icon={<GeneralStar size={24} aria-hidden="true" />}
                selected
                onClear={() => {}}
                clearLabel="Clear Starred"
              />
            </div>
            <div className={layout.strip}>
              <Chip variant="dark" label="Wearables" />
              <Chip
                variant="dark"
                label="Emotes"
                icon={<GeneralStar size={24} aria-hidden="true" />}
                selected
              />
            </div>
            <div className={layout.strip}>
              <Chip variant="dark" labelStyle="plain" label="All" selected />
              <Chip variant="dark" labelStyle="plain" label="Explorer" />
              <Chip variant="dark" labelStyle="plain" label="Collector" />
            </div>
          </div>
        )
      }
    ]
  },
  {
    name: 'BarButton',
    group: 'Actions',
    summary: 'A button of the Explorer HUD top bar, over a scene or a backdrop.',
    components: ['BarButton'],
    examples: [
      {
        id: 'shapes',
        title: 'Pill, round, open with a badge, large round and disabled',
        render: () => (
          <div className={layout.row}>
            <BarButton>Map</BarButton>
            <BarButton shape="round" aria-label="Share">
              <MenusShare size={24} />
            </BarButton>
            <BarButton
              shape="round"
              open
              badge={3}
              aria-label="Notifications, 3 unread"
              aria-expanded
            >
              <MenusShare size={24} />
            </BarButton>
            <BarButton shape="round" size="lg" aria-label="Close">
              <MenusShare size={24} />
            </BarButton>
            <BarButton disabled>Places</BarButton>
          </div>
        )
      }
    ]
  },
  {
    name: 'RailButton',
    group: 'Actions',
    summary:
      'A round button of the Explorer HUD navigation rail, with a selected ring, a count, a status dot and a tip.',
    components: ['RailButton'],
    examples: [
      {
        id: 'states',
        title:
          'Rest with a shortcut, a count, a lavender count above its maximum, selected, a status dot, a corner picture, a portrait and disabled',
        note: 'Point at a button for its tip. The selected one is quiet: its panel would stand where the tip does.',
        render: () => (
          <div
            className={`${layout.row} ${layout.tooltipHost} ${layout.tooltipRoom} ${layout.tooltipClip}`}
          >
            <RailButton icon={<MenusPlayers size={24} />} label="Friends" shortcut="L" />
            <RailButton icon={<MenusNotifications size={24} />} label="Notifications" badge={3} />
            <RailButton
              icon={<MenusShare size={24} />}
              label="Hangouts"
              badge={12}
              badgeMax={9}
              badgeTone="lavender"
            />
            <RailButton icon={<MenusSettings size={24} />} label="Settings" active quiet />
            <RailButton
              icon={<MenusPlayers size={24} />}
              label="Nearby voice"
              tooltip="Connected, 3 people nearby"
              indicator
            />
            <RailButton
              icon={<MenusShare size={24} />}
              label="Communities"
              cornerArt={{ src: people.grace.picture, label: 'A community stream is live' }}
            />
            <RailButton
              portrait
              icon={
                <ProfilePic
                  appearance="hud"
                  name={people.ada.name}
                  src={people.ada.picture}
                  nameColor={people.ada.color}
                  size={42}
                  framed
                />
              }
              label="Me"
            />
            <RailButton icon={<MenusSettings size={24} />} label="Shop" disabled />
          </div>
        )
      }
    ]
  },
  {
    name: 'HintsButton',
    group: 'Actions',
    summary:
      'A dark square button that opens a list of control hints above it, and the key outline its rows show.',
    components: ['HintsButton', 'KeyCap'],
    minHeight: 320,
    examples: [
      {
        id: 'hints',
        title: 'Press it for its hints; a press outside closes them',
        render: () => (
          <div className={layout.row} style={{ paddingTop: 140 }}>
            <HintsButton
              hints={[
                { icon: <KeyCap label="1" />, text: 'Press a number key to pick a slot.' },
                { icon: <KeyCap label="E" />, text: 'Press E to open the emote wheel.' }
              ]}
            />
            <HintsButton
              label="Camera hints"
              icon={<GeneralStar size={22} aria-hidden="true" />}
              hints={[{ icon: <KeyCap label="V" />, text: 'Press V to change the camera.' }]}
            />
          </div>
        )
      },
      {
        id: 'keycap',
        title: 'KeyCap alone, in a line of text',
        render: () => (
          <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
            Press <KeyCap label="U" /> to hide the interface.
          </span>
        )
      }
    ]
  },
  {
    name: 'CardActionButton',
    group: 'Actions',
    summary: 'The icon action on a card, as a button or a link, with the toggle appearance.',
    components: ['CardActionButton', 'CardActionLink'],
    examples: [
      {
        id: 'states',
        title: 'Default glyph, custom glyph, disabled and small',
        render: () => (
          <div className={layout.row}>
            <CardActionButton aria-label="Like" />
            <CardActionButton aria-label="Share" icon={<MenusShare size={24} />} />
            <CardActionButton aria-label="Like" disabled />
            <CardActionButton aria-label="Share" size="sm" icon={<MenusShare size={24} />} />
          </div>
        )
      },
      {
        id: 'toggle-sizes',
        title: 'Toggle appearance: xl, lg, md and sm',
        render: () => (
          <div className={layout.row}>
            {(['xl', 'lg', 'md', 'sm'] as const).map((size) => (
              <CardActionButton
                key={size}
                appearance="toggle"
                size={size}
                aria-label={`Like ${size}`}
              />
            ))}
          </div>
        )
      },
      {
        id: 'toggle-states',
        title:
          'Toggle appearance: off, on, disabled, without container, mobile and a calendar link',
        render: () => (
          <div className={layout.row}>
            <CardActionButton appearance="toggle" aria-label="Like" aria-pressed={false} />
            <CardActionButton appearance="toggle" aria-label="Like" aria-pressed />
            <CardActionButton appearance="toggle" aria-label="Like" disabled />
            <CardActionButton
              appearance="toggle"
              container={false}
              aria-label="Share"
              icon={<MenusShare size={24} />}
            />
            <CardActionButton
              appearance="toggle"
              viewport="mobile"
              aria-label="Share"
              icon={<MenusShare size={24} />}
            />
            <CardActionLink
              appearance="toggle"
              href="https://calendar.google.com/"
              target="_blank"
              rel="noopener noreferrer"
              aria-label="Add to calendar"
              icon={<GeneralAddToCalendar size={24} aria-hidden="true" />}
            />
          </div>
        )
      },
      {
        id: 'toggle-event-card',
        title: "Toggle appearance: the event card's sm actions with a 24px glyph (iconSize)",
        render: () => (
          <div className={layout.row}>
            <CardActionButton appearance="toggle" size="sm" iconSize={24} aria-label="Like" />
            <CardActionButton
              appearance="toggle"
              size="sm"
              iconSize={24}
              aria-label="Share"
              icon={<MenusShare size={24} />}
            />
            <CardActionLink
              appearance="toggle"
              size="sm"
              iconSize={24}
              href="https://calendar.google.com/"
              target="_blank"
              rel="noopener noreferrer"
              aria-label="Add to calendar"
              icon={<GeneralAddToCalendar size={24} aria-hidden="true" />}
            />
          </div>
        )
      }
    ]
  },
  {
    name: 'MarkAsFavorite',
    group: 'Actions',
    summary:
      'The favorite toggle (heart): default, selected and blocked, in four sizes on desktop and mobile.',
    components: ['MarkAsFavorite'],
    examples: [
      ...(['desktop', 'mobile'] as const).map((viewport) => ({
        id: `${viewport}-states`,
        title: `${viewport === 'desktop' ? 'Desktop' : 'Mobile'}: default, selected and blocked in xl, lg, md and sm`,
        render: () => (
          <div className={layout.stack}>
            {(['default', 'selected', 'blocked'] as const).map((state) => (
              <div key={state} className={layout.row}>
                {favoriteSizes.map((size) => (
                  <MarkAsFavorite
                    key={size}
                    size={size}
                    viewport={viewport}
                    selected={state === 'selected'}
                    blocked={state === 'blocked'}
                    aria-label={`${state} ${size}`}
                  />
                ))}
              </div>
            ))}
          </div>
        )
      })),
      {
        id: 'interactive',
        title:
          'Interactive: click to toggle, busy for 800ms while a fake request runs (desktop, mobile and responsive lg)',
        render: () => (
          <div className={layout.row}>
            <FavoriteToggle viewport="desktop" label="Favorite Hat (desktop)" />
            <FavoriteToggle viewport="mobile" label="Favorite Hat (mobile)" />
            <FavoriteToggle viewport="responsive" label="Favorite Hat (responsive)" />
          </div>
        )
      }
    ]
  },
  {
    name: 'FavoriteCounter',
    group: 'Actions',
    summary:
      'The favorite heart with the saves in one pill: light (card hover) and dark (product page), md and sm, default and selected.',
    components: ['FavoriteCounter'],
    examples: [
      ...(['light', 'dark'] as const).map((theme) => ({
        id: `${theme}-states`,
        title: `${theme === 'light' ? 'Light' : 'Dark'}: default and selected in md and sm`,
        render: () => (
          <div className={layout.stack}>
            {(['md', 'sm'] as const).map((size) => (
              <div key={size} className={layout.row}>
                <FavoriteCounter
                  theme={theme}
                  size={size}
                  selected={false}
                  aria-label={`Favorite ${size}`}
                  count={{ text: '12' }}
                  onToggle={() => {}}
                />
                <FavoriteCounter
                  theme={theme}
                  size={size}
                  selected
                  aria-label={`Unfavorite ${size}`}
                  count={{ text: '12' }}
                  onToggle={() => {}}
                />
              </div>
            ))}
          </div>
        )
      })),
      {
        id: 'interactive',
        title:
          'Interactive: press anywhere on the pill to toggle, busy for 800ms while a fake request runs',
        render: () => (
          <div className={layout.row}>
            <FavoriteCounterToggle theme="light" />
            <FavoriteCounterToggle theme="dark" />
          </div>
        )
      }
    ]
  },
  {
    name: 'CloseButton',
    group: 'Actions',
    summary: 'The icon-only close control.',
    components: ['CloseButton'],
    examples: [
      {
        id: 'variants',
        title: 'Variants',
        render: () => (
          <div className={layout.row}>
            <CloseButton variant="solid" />
            <CloseButton variant="filled" />
            <CloseButton variant="plain" aria-label="Dismiss" />
            <CloseButton variant="thick" />
            <CloseButton variant="thick" size="lg" />
          </div>
        )
      },
      {
        id: 'cover',
        title: 'The cover control: at every width, and from 768px only',
        render: () => (
          <div className={layout.row}>
            <CloseButton variant="filled" appearance="cover" />
            <CloseButton variant="filled" appearance="desktop-cover" />
          </div>
        )
      },
      {
        id: 'light',
        title: 'On a light surface',
        surface: 'light',
        render: () => (
          <div className={layout.row}>
            <CloseButton variant="solid" />
            <CloseButton variant="filled" />
            <CloseButton variant="plain" />
            <CloseButton variant="thick" />
          </div>
        )
      }
    ]
  },
  {
    name: 'ButtonDownload',
    group: 'Actions',
    summary: 'The download call to action: an installer per platform, or the Epic Games store.',
    components: ['ButtonDownload'],
    examples: [
      {
        id: 'primary',
        title: 'Primary, one per platform',
        render: () => (
          <div className={layout.row}>
            <ButtonDownload platform="apple" />
            <ButtonDownload platform="windows" />
            <ButtonDownload platform="google-play" />
          </div>
        )
      },
      {
        id: 'secondary',
        title: 'Secondary (Epic Games)',
        render: () => (
          <div className={layout.row}>
            <ButtonDownload variant="secondary" />
          </div>
        )
      },
      {
        id: 'sizes',
        title: 'Sizes (taller below 768px)',
        render: () => (
          <div className={layout.row}>
            {sizes.map((size) => (
              <ButtonDownload key={size} size={size} platform="apple" />
            ))}
            {sizes.map((size) => (
              <ButtonDownload key={`s-${size}`} size={size} variant="secondary" />
            ))}
          </div>
        )
      },
      {
        id: 'states',
        title: 'Link, disabled and loading',
        render: () => (
          <div className={layout.row}>
            <ButtonDownload href="#download" platform="windows" />
            <ButtonDownload disabled platform="windows" />
            <ButtonDownload loading platform="windows" />
            <ButtonDownload disabled variant="secondary" />
            <ButtonDownload loading variant="secondary" />
          </div>
        )
      }
    ]
  },
  {
    name: 'CreditsButton',
    group: 'Actions',
    summary:
      'The call to buy Shop credits: a gradient face in a 4px frame, ringed on hover and press.',
    components: ['CreditsButton'],
    examples: [
      {
        id: 'default',
        title: 'Default (hover or press it for the ring; 48px tall below 768px)',
        render: () => (
          <div className={layout.row}>
            <CreditsButton />
            <CreditsButton href="#credits" />
          </div>
        )
      },
      {
        id: 'states',
        title: 'Disabled and loading',
        render: () => (
          <div className={layout.row}>
            <CreditsButton disabled />
            <CreditsButton loading />
          </div>
        )
      }
    ]
  },
  {
    name: 'JumpInCTA',
    group: 'Actions',
    summary: 'JUMP IN as a button or a link, and its icon.',
    components: ['JumpInCTA', 'JumpInIcon'],
    examples: [
      {
        id: 'sizes',
        title: 'Sizes',
        render: () => (
          <div className={layout.row}>
            {sizes.map((size) => (
              <JumpInCTA key={size} size={size} />
            ))}
          </div>
        )
      },
      {
        id: 'hud',
        title: 'Explorer HUD appearance, large and small',
        render: () => (
          <div className={layout.row}>
            <JumpInCTA appearance="hud" size="xl" label="JUMP IN" style={{ width: 240 }} />
            <JumpInCTA appearance="hud" size="md" label="JUMP IN" style={{ width: 200 }} />
          </div>
        )
      },
      {
        id: 'states',
        title: 'Link, disabled and loading',
        render: () => (
          <div className={layout.row}>
            <JumpInCTA size="md" href="#jump" label="Jump in" />
            <JumpInCTA size="md" disabled />
            <JumpInCTA size="md" loading />
          </div>
        )
      },
      {
        id: 'icon',
        title: 'JumpInIcon',
        render: () => (
          <div className={layout.row}>
            <JumpInIcon />
          </div>
        )
      }
    ]
  },
  {
    name: 'FriendCTA',
    group: 'Actions',
    summary: 'The friendship action, one look per status.',
    components: ['FriendCTA'],
    examples: [
      {
        id: 'statuses',
        title: 'Statuses (desktop)',
        render: () => (
          <div className={layout.row}>
            {friendStatuses.map((status) => (
              <FriendCTA key={status} status={status} />
            ))}
          </div>
        )
      },
      {
        id: 'mobile',
        title: 'Mobile size and loading',
        render: () => (
          <div className={layout.row}>
            <FriendCTA status="add" viewport="mobile" />
            <FriendCTA status="sent" viewport="mobile" loading />
          </div>
        )
      },
      {
        id: 'fixed-width',
        title: 'Fixed width',
        note: 'Stays 170px when hover or focus shows the longer text, so nothing beside it moves.',
        render: () => (
          <div className={layout.row}>
            <FriendCTA status="sent" fixedWidth />
            <FriendCTA status="friend" fixedWidth />
          </div>
        )
      }
    ]
  },
  {
    name: 'CopyFeedback',
    group: 'Actions',
    summary: 'Copies a value and reports the outcome: a tooltip, an inline swap or the label.',
    components: ['CopyFeedback'],
    examples: [
      {
        id: 'tooltip',
        title: 'Tooltip feedback',
        note: 'Press the control; the result depends on the browser clipboard permission.',
        render: () => (
          <CopyFeedback value="0x0000000000000000000000000000000000000000">
            {(copy) => (
              <Button
                size="md"
                variant="secondary"
                onClick={copy}
                leadingIcon={<GeneralCopy size={20} aria-hidden="true" />}
              >
                Copy address
              </Button>
            )}
          </CopyFeedback>
        )
      },
      {
        id: 'inline',
        title: 'Inline value',
        render: () => (
          <CopyFeedback value="0x1234" inlineValue={<span>0x1234…abcd</span>}>
            {(copy) => (
              <Button size="sm" variant="iconOnly" aria-label="Copy user ID" onClick={copy}>
                <GeneralCopy size={20} aria-hidden="true" />
              </Button>
            )}
          </CopyFeedback>
        )
      },
      {
        id: 'label',
        title: 'Feedback through the label',
        render: () => (
          <CopyFeedback value="https://example.com/place" showTooltip={false}>
            {(copy, state) => (
              <Button size="md" variant="outline" onClick={copy}>
                {state === 'copied' ? 'Copied' : state === 'failed' ? 'Copy failed' : 'Copy link'}
              </Button>
            )}
          </CopyFeedback>
        )
      }
    ]
  },
  {
    name: 'ToggleIconTextButton',
    group: 'Actions',
    summary: 'A selectable rectangular button with an icon, for tabs, filters and title bars.',
    components: ['ToggleIconTextButton'],
    examples: (['web', 'explorer'] as const).flatMap((product) =>
      (['desktop', 'mobile'] as const).map((viewport) => ({
        id: `${product}-${viewport}`,
        title: `${product === 'web' ? 'Web' : 'Explorer'} · ${viewport}`,
        note:
          viewport === 'desktop'
            ? 'Click a button in the first column to select its size; hover the others.'
            : 'The mobile button is taller and has no hover state.',
        render: () => <ToggleIconTextButtonExample product={product} viewport={viewport} />
      }))
    )
  }
]
