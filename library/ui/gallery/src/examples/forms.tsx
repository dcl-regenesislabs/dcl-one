import { useState, type ReactNode } from 'react'
import {
  Button,
  Checkbox,
  CoverUploader,
  CheckboxLabel,
  Dropdown,
  LanguageDropdown,
  GeneralSearch,
  InputExplorerNames,
  InputWebCreatorTools,
  DateCalendarDay,
  DatePresetItem,
  DateRangeDropdown,
  formatDateRange,
  DateRangePicker,
  DateRangePickerMobile,
  DateRangeTrigger,
  NotificationsPanel,
  SpecialNotification,
  QuantityButton,
  QuantityStepper,
  PaymentOption,
  type PaymentOptionProps,
  CreditsPack,
  Radio,
  RadioLabel,
  ResultsBlogEntry,
  SearchBar,
  Step,
  StepConnector,
  StepIndicator,
  Stepper,
  SegmentedSwitchIcon,
  SegmentedSwitchText,
  Switch,
  WebSelect,
  GeneralGrid,
  GeneralMapPin,
  GeneralMana,
  BackpackGenderMale,
  BackpackGenderFemale,
  WebTextarea,
  type InputWebCreatorToolsProps,
  CharCounter,
  CodeInput,
  ColorPicker,
  DateField,
  FieldError,
  FieldLabel,
  SubmitField,
  ShopCredits,
  PriceRange,
  RangeSlider,
  Slider
} from '@dcl/one-ui'
import type { GalleryEntry } from '../registry'
import flagEn from '../../../assets/flags/1f1ec-1f1e7.svg'
import flagEs from '../../../assets/flags/1f1ea-1f1f8.svg'
import flagFr from '../../../assets/flags/1f1eb-1f1f7.svg'
import flagZh from '../../../assets/flags/1f1e8-1f1f3.svg'
import flagKo from '../../../assets/flags/1f1f0-1f1f7.svg'
import flagJa from '../../../assets/flags/1f1ef-1f1f5.svg'
import { covers } from './data'
import layout from './layout.module.css'

function QuantityExamples({ size }: { size: 'md' | 'sm' }) {
  const [value, setValue] = useState(2)
  const labels = { label: 'Quantity', decreaseLabel: 'Fewer items', increaseLabel: 'More items' }
  return (
    <div className={layout.row}>
      <QuantityStepper {...labels} size={size} value={value} max={5} onChange={setValue} />
      <QuantityStepper {...labels} size={size} value={2} onChange={() => {}} disabled />
    </div>
  )
}

function SearchBarDemo({ initial }: { initial: string }) {
  const [value, setValue] = useState(initial)
  return (
    <div className={layout.field}>
      <SearchBar
        label="Search places"
        placeholder="Search places"
        value={value}
        onValueChange={setValue}
        onClear={() => setValue('')}
        clearLabel="Clear search"
      />
    </div>
  )
}

/** Figma's searchbar-semi-transparent in one of its sizes. */
function SemiTransparentSearchBarDemo({
  initial,
  fieldSize
}: {
  initial: string
  fieldSize?: 'lg' | 'md' | 'sm' | 'xs'
}) {
  const [value, setValue] = useState(initial)
  return (
    <SearchBar
      appearance="semiTransparent"
      fieldSize={fieldSize}
      role="searchbox"
      label="Search places"
      placeholder="Search places"
      value={value}
      onValueChange={setValue}
      onClear={() => setValue('')}
      leading={<GeneralSearch />}
    />
  )
}

function HudSearchBarDemo({
  variant,
  fieldSize,
  initial
}: {
  variant: 'dark' | 'light'
  fieldSize: 'md' | 'sm'
  initial: string
}) {
  const [value, setValue] = useState(initial)
  return (
    <SearchBar
      appearance="hud"
      variant={variant}
      fieldSize={fieldSize}
      label="Search places"
      placeholder="Search places"
      value={value}
      onValueChange={setValue}
      onClear={() => setValue('')}
      clearIcon={
        <svg viewBox="0 0 10 10" width="10" height="10">
          <path
            d="M1.5 1.5l7 7M8.5 1.5l-7 7"
            stroke="currentColor"
            strokeWidth="1.6"
            strokeLinecap="round"
          />
        </svg>
      }
      leading={
        <svg viewBox="0 0 16 16" width="15" height="15">
          <circle cx="7" cy="7" r="5" fill="none" stroke="currentColor" strokeWidth="1.6" />
          <path d="M11 11l3.5 3.5" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" />
        </svg>
      }
    />
  )
}

const networks = [
  { value: 'ethereum', label: 'Ethereum' },
  { value: 'polygon', label: 'Polygon' },
  { value: 'testnet', label: 'Testnet', disabled: true }
] as const
type Network = (typeof networks)[number]['value']

function SingleDropdownDemo({
  initial,
  variant,
  description
}: {
  initial: Network | null
  variant?: 'light' | 'dark' | 'secondary' | 'white' | 'semiTransparent'
  description?: string
}) {
  const [value, setValue] = useState<Network | null>(initial)
  return (
    <div className={layout.field}>
      <Dropdown
        variant={variant}
        label="Network"
        placeholder="Choose a network"
        options={networks}
        value={value}
        onChange={setValue}
        help="Where the purchase is paid."
        description={description}
      />
    </div>
  )
}

const languages = [
  { code: 'en', label: 'English', flag: flagEn },
  { code: 'es', label: 'Español', flag: flagEs },
  { code: 'fr', label: 'Français', flag: flagFr },
  { code: 'zh', label: '中文', flag: flagZh },
  { code: 'ko', label: '한국어', flag: flagKo },
  { code: 'ja', label: '日本語', flag: flagJa }
]

function LanguageDropdownDemo() {
  const [value, setValue] = useState('en')
  return (
    <div className={layout.languageRoom}>
      <LanguageDropdown
        languages={languages}
        value={value}
        onChange={setValue}
        label={(current) => `Change language: ${current}`}
      />
    </div>
  )
}

function HudDropdownDemo({ variant }: { variant: 'dark' | 'light' }) {
  const [value, setValue] = useState<string>('ethereum')
  return (
    <Dropdown
      appearance="hud"
      variant={variant}
      label="Network"
      value={value}
      options={networks}
      onChange={setValue}
    />
  )
}

function MultipleDropdownDemo() {
  const [value, setValue] = useState<Network[]>(['polygon'])
  return (
    <div className={layout.field}>
      <Dropdown
        label="Networks"
        multiple
        options={networks}
        value={value}
        onChange={setValue}
        valueText={(chosen) => `${chosen.length} selected`}
      />
    </div>
  )
}

type InputComponent = (props: InputWebCreatorToolsProps) => ReactNode

// Both input surfaces take the same props; only their look differs.
function inputExamples(Input: InputComponent): GalleryEntry['examples'] {
  return [
    {
      id: 'states',
      title: 'Empty, filled and disabled',
      render: () => (
        <div className={layout.stack}>
          <div className={layout.field}>
            <Input label="Scene name" placeholder="My scene" />
          </div>
          <div className={layout.field}>
            <Input label="Scene name" defaultValue="Genesis Plaza" />
          </div>
          <div className={layout.field}>
            <Input label="Scene name" defaultValue="Read only" disabled />
          </div>
        </div>
      )
    },
    {
      id: 'details',
      title: 'Hint, description, counter and suffix',
      render: () => (
        <div className={layout.stack}>
          <div className={layout.field}>
            <Input
              label="Display name"
              defaultValue="Ada"
              hint="Optional"
              description="Shown to other players."
              counter="3/15"
            />
          </div>
          <div className={layout.field}>
            <Input label="Price" defaultValue="12" suffix="MANA" />
          </div>
        </div>
      )
    },
    {
      id: 'error',
      title: 'Error, icons and password reveal',
      render: () => (
        <div className={layout.stack}>
          <div className={layout.field}>
            <Input label="Email" defaultValue="ada@" error="Enter a valid email address." />
          </div>
          <div className={layout.field}>
            <Input
              label="Search"
              placeholder="Search"
              leadingIcon={<GeneralSearch size={20} aria-hidden="true" />}
            />
          </div>
          <div className={layout.field}>
            <Input
              label="Password"
              type="password"
              defaultValue="not-a-secret"
              allowPasswordReveal
            />
          </div>
        </div>
      )
    }
  ]
}

const sampleDateRange = { start: '2026-09-27', end: '2026-10-26' }
const rangePresets = [
  { id: 'last-week', label: 'Last 7 days', range: { start: '2026-10-20', end: '2026-10-26' } },
  { id: 'last-month', label: 'Last 30 days', range: sampleDateRange },
  { id: 'this-year', label: 'This year', range: { start: '2026-01-01', end: '2026-10-26' } }
]

function DateRangeDemo() {
  const [range, setRange] = useState(sampleDateRange)
  const selected = rangePresets.find(
    ({ range: preset }) => preset.start === range.start && preset.end === range.end
  )
  return (
    <DateRangeDropdown
      triggerLabel={selected?.label ?? 'Custom'}
      value={range}
      max="2026-10-26"
      presets={rangePresets}
      onApply={setRange}
      onCancel={() => undefined}
    />
  )
}

function StartingDayDemo() {
  const [value, setValue] = useState('2026-10-26')
  // As Sites' All Events names it: the trigger is an icon on phones, so its name carries the chosen day.
  return (
    <DateRangeDropdown
      selection="day"
      value={value}
      today="2026-10-26"
      todayLabel="Today"
      min="2026-10-26"
      max="2027-10-26"
      locale="en-US"
      triggerLabel={`Starting day, ${formatDateRange({ start: value, end: value }, 'en-US')}`}
      labels={{
        previousMonth: 'Previous month',
        nextMonth: 'Next month',
        keyboardHint:
          'Arrow keys move between days, Home and End to the start and end of the week, Page Up and Page Down between months.'
      }}
      onSelect={setValue}
    />
  )
}

type SegmentedSize = 'lg' | 'md' | 'sm' | 'xs' | 'xxs'
const segmentedSizes: SegmentedSize[] = ['lg', 'md', 'sm', 'xs', 'xxs']

function DensityDemo({ size, disabled }: { size: SegmentedSize; disabled?: boolean }) {
  const [value, setValue] = useState<'x2' | 'x3'>('x2')
  return (
    <SegmentedSwitchText
      aria-label={`Grid density, ${size}`}
      options={[
        { value: 'x2', label: 'x2' },
        { value: 'x3', label: 'x3' }
      ]}
      value={value}
      onChange={setValue}
      size={size}
      device={size === 'xs' || size === 'xxs' ? undefined : 'desktop'}
      disabled={disabled}
    />
  )
}

function ViewDemo({ size, display }: { size: SegmentedSize; display?: 'icon' | 'label' | 'both' }) {
  const [value, setValue] = useState<'grid' | 'map'>('grid')
  return (
    <SegmentedSwitchIcon
      aria-label={`View, ${size}`}
      options={[
        { value: 'grid', label: 'Grid', icon: <GeneralGrid /> },
        { value: 'map', label: 'Map', icon: <GeneralMapPin /> }
      ]}
      value={value}
      onChange={setValue}
      size={size}
      display={display}
    />
  )
}

function CurrencyDemo() {
  const [value, setValue] = useState<'mana' | 'usd'>('mana')
  return (
    <SegmentedSwitchIcon
      aria-label="Currency"
      options={[
        { value: 'mana', label: 'MANA', icon: <GeneralMana /> },
        { value: 'usd', label: 'USD', icon: <span>$</span> }
      ]}
      value={value}
      onChange={setValue}
      display="both"
    />
  )
}

function BodyShapeDemo({ device }: { device: 'mobile' | 'desktop' }) {
  const [value, setValue] = useState<'a' | 'b'>('a')
  return (
    <SegmentedSwitchIcon
      aria-label={`Body shape, ${device}`}
      options={[
        { value: 'a', label: 'Body shape A', icon: <BackpackGenderMale /> },
        { value: 'b', label: 'Body shape B', icon: <BackpackGenderFemale /> }
      ]}
      value={value}
      onChange={setValue}
      device={device}
    />
  )
}

type PaymentRow = Omit<PaymentOptionProps, 'name' | 'checked' | 'onSelect'>

const paymentRows: PaymentRow[] = [
  {
    value: 'credits',
    currency: 'credits',
    label: 'Credits',
    balanceLabel: 'Credits Balance:',
    balance: '30',
    price: '97',
    disabled: true,
    unavailableText: 'Not enough Credits'
  },
  {
    value: 'mana',
    currency: 'mana',
    label: 'Ethereum MANA',
    balanceLabel: 'MANA Balance:',
    balance: '1,000',
    price: '970',
    rate: '1 Credit = 10 MANA'
  }
]

// The rows are one choice: the arrow keys move it, and the disabled row can't be picked.
function PaymentChoice() {
  const [picked, setPicked] = useState('mana')
  return (
    <fieldset
      aria-label="Payment method"
      className={layout.purchaseSurface}
      style={{ border: 0, margin: 0 }}
    >
      {paymentRows.map((row) => (
        <PaymentOption
          key={row.value}
          {...row}
          name="payment-gallery"
          checked={picked === row.value}
          onSelect={setPicked}
        />
      ))}
    </fieldset>
  )
}

const galleryPacks = [
  { value: 'pack_5', credits: '40', usd: '$5.99' },
  { value: 'pack_10', credits: '100', usd: '$11.99' },
  { value: 'pack_25', credits: '260', usd: '$29.99' },
  { value: 'pack_50', credits: '540', usd: '$59.99' }
]

// The packs are one choice: the arrow keys move it.
function PackChoice() {
  const [picked, setPicked] = useState('pack_10')
  return (
    <div className={layout.purchaseSurface}>
      <fieldset aria-label="Choose a Credits pack" className={layout.packGrid}>
        {galleryPacks.map((pack) => (
          <CreditsPack
            key={pack.value}
            {...pack}
            name="packs-gallery"
            checked={picked === pack.value}
            onSelect={setPicked}
          />
        ))}
      </fieldset>
    </div>
  )
}

export const formEntries: GalleryEntry[] = [
  {
    name: 'CreditsPack',
    group: 'Forms',
    summary:
      'A Credits pack to pick in a purchase dialog, as a radio; the packs are one choice. Desktop, and the mobile size below 600px.',
    components: ['CreditsPack'],
    examples: [
      {
        id: 'choice',
        title: 'Four packs, 100 Credits picked',
        render: () => <PackChoice />
      }
    ]
  },
  {
    name: 'PaymentOption',
    group: 'Forms',
    summary:
      'One way to pay in a checkout, as a radio worn as a checkbox; the rows are one choice. Desktop, and the mobile layout below 600px.',
    components: ['PaymentOption'],
    examples: [
      {
        id: 'choice',
        title: 'Credits (not enough) and Ethereum MANA (picked)',
        render: () => <PaymentChoice />
      }
    ]
  },
  {
    name: 'Checkbox',
    group: 'Forms',
    summary: 'The bare checkbox control; it needs an accessible name.',
    components: ['Checkbox'],
    examples: [
      {
        id: 'sizes',
        title: 'Sizes and variants',
        render: () => (
          <div className={layout.stack}>
            {(['outline', 'filled'] as const).map((variant) => (
              <div key={variant} className={layout.row}>
                {(['sm', 'md', 'lg'] as const).map((size) => (
                  <Checkbox
                    key={size}
                    aria-label={`${variant} ${size}`}
                    variant={variant}
                    size={size}
                    defaultChecked={size !== 'sm'}
                  />
                ))}
              </div>
            ))}
            <div className={layout.row}>
              <Checkbox aria-label="hud" appearance="hud" defaultChecked />
              <Checkbox aria-label="hud off" appearance="hud" />
            </div>
          </div>
        )
      },
      {
        id: 'states',
        title: 'Unchecked, checked, mixed and disabled',
        render: () => (
          <div className={layout.row}>
            <Checkbox aria-label="Unchecked" />
            <Checkbox aria-label="Checked" defaultChecked />
            <Checkbox aria-label="Mixed" indeterminate />
            <Checkbox aria-label="Disabled" disabled />
            <Checkbox aria-label="Disabled checked" disabled defaultChecked />
          </div>
        )
      }
    ]
  },
  {
    name: 'CheckboxLabel',
    group: 'Forms',
    summary: 'A checkbox with its visible label and optional help.',
    components: ['CheckboxLabel'],
    examples: [
      {
        id: 'positions',
        title: 'Label after and before the box',
        render: () => (
          <div className={layout.stack}>
            <CheckboxLabel label="Remember me" defaultChecked />
            <CheckboxLabel label="Label first" labelPosition="start" />
            <CheckboxLabel label="Disabled" disabled />
          </div>
        )
      },
      {
        id: 'help',
        title: 'With help text',
        render: () => (
          <CheckboxLabel
            label="Share my location"
            help="Friends see the parcel you are in."
            helpLabel="About location sharing"
          />
        )
      }
    ]
  },
  {
    name: 'Radio',
    group: 'Forms',
    summary: 'A native, single-choice control.',
    components: ['Radio'],
    examples: [
      {
        id: 'variants',
        title: 'Outline, filled and disabled',
        render: () => (
          <div className={layout.row}>
            <Radio aria-label="Outline" variant="outline" size="sm" />
            <Radio aria-label="Filled" variant="filled" defaultChecked />
            <Radio aria-label="Unavailable" size="lg" disabled />
          </div>
        )
      },
      {
        id: 'check-look',
        title: 'The check look: a single choice drawn with checkboxes (payment-option)',
        render: () => (
          <div className={layout.row} role="radiogroup" aria-label="Payment method">
            <Radio
              aria-label="Credits"
              name="look-gallery"
              look="check"
              variant="filled"
              defaultChecked
            />
            <Radio aria-label="MANA" name="look-gallery" look="check" variant="filled" />
            <Radio
              aria-label="Outline"
              name="look-gallery-2"
              look="check"
              size="sm"
              defaultChecked
            />
            <Radio
              aria-label="Unavailable"
              name="look-gallery"
              look="check"
              variant="filled"
              disabled
            />
          </div>
        )
      }
    ]
  },
  {
    name: 'RadioLabel',
    group: 'Forms',
    summary: 'A radio with a label before or after the control.',
    components: ['RadioLabel'],
    examples: [
      {
        id: 'positions',
        title: 'Label positions',
        render: () => (
          <div aria-label="Visibility" role="radiogroup" className={layout.stack}>
            <RadioLabel name="visibility-gallery" value="public" label="Public" defaultChecked />
            <RadioLabel
              name="visibility-gallery"
              value="private"
              label="Private"
              labelPosition="start"
            />
          </div>
        )
      }
    ]
  },
  {
    name: 'QuantityButton',
    group: 'Forms',
    summary: 'An increment or decrement button for a quantity.',
    components: ['QuantityButton'],
    examples: (['md', 'sm'] as const).map((size) => ({
      id: size,
      title: size === 'md' ? 'Medium' : 'Small',
      render: () => (
        <div className={layout.row}>
          <QuantityButton size={size} direction="increase" label="Increase" onClick={() => {}} />
          <QuantityButton
            size={size}
            direction="increase"
            label="Increase, hover"
            forceState="hover"
            onClick={() => {}}
          />
          <QuantityButton
            size={size}
            direction="increase"
            label="Increase, pressed"
            forceState="pressed"
            onClick={() => {}}
          />
          <QuantityButton
            size={size}
            direction="increase"
            label="Increase, disabled"
            disabled
            onClick={() => {}}
          />
        </div>
      )
    }))
  },
  {
    name: 'QuantityStepper',
    group: 'Forms',
    summary: 'Changes a controlled quantity within bounds.',
    components: ['QuantityStepper'],
    examples: (['md', 'sm'] as const).map((size) => ({
      id: size,
      title: size === 'md' ? 'Medium' : 'Small',
      render: () => <QuantityExamples size={size} />
    }))
  },
  {
    name: 'Stepper',
    group: 'Forms',
    summary: 'Shows completion and the current step of a multi-step activity.',
    components: ['Step', 'StepConnector', 'StepIndicator', 'Stepper'],
    examples: [
      {
        id: 'progress',
        title: 'Current step',
        render: () => (
          <Stepper
            steps={['Details', 'Media', 'Budget', 'Review']}
            current={2}
            label="Step 2 of 4"
            summary="Step 2 of 4 · Media"
          />
        )
      },
      {
        id: 'parts',
        title: 'Steps, markers and connectors',
        render: () => (
          <div className={layout.stack}>
            <ol
              aria-label="Step 2 of 3"
              style={{ display: 'flex', gap: 8, margin: 0, padding: 0, listStyle: 'none' }}
            >
              <Step number={1} state="done" label="Details" connector />
              <Step number={2} state="current" label="Media" connector />
              <Step number={3} state="todo" label="Review" />
            </ol>
            <div className={layout.row}>
              <StepIndicator number={1} state="done" />
              <StepConnector reached />
              <StepIndicator number={2} state="current" />
              <StepConnector />
              <StepIndicator number={3} state="todo" />
            </div>
          </div>
        )
      }
    ]
  },
  {
    name: 'DateRangeDropdown',
    group: 'Forms',
    summary: 'Selects an inclusive date interval or a preset, with a compact calendar on phones.',
    components: [
      'DateRangeDropdown',
      'DateRangeTrigger',
      'DateRangePicker',
      'DateRangePickerMobile',
      'DateCalendarDay',
      'DatePresetItem'
    ],
    minHeight: 600,
    examples: [
      { id: 'choose', title: 'Pick an interval', render: () => <DateRangeDemo /> },
      { id: 'starting-day', title: 'Pick a starting day', render: () => <StartingDayDemo /> },
      {
        id: 'parts',
        title: 'Trigger, preset, day and the open pickers',
        render: () => (
          <div className={layout.stack}>
            <div className={layout.row}>
              <DateRangeTrigger
                expanded={false}
                controls="gallery-date-range"
                onClick={() => undefined}
              >
                Last 30 days
              </DateRangeTrigger>
              <DatePresetItem selected onClick={() => undefined}>
                Last 30 days
              </DatePresetItem>
              <DateCalendarDay
                date="2026-10-12"
                name="Monday, October 12, 2026"
                selected
                endpoint="start"
                inRange
                onPick={() => undefined}
              />
            </div>
            <div className={layout.strip}>
              <DateRangePicker
                value={sampleDateRange}
                max="2026-10-26"
                presets={rangePresets}
                onApply={() => undefined}
                onCancel={() => undefined}
              />
            </div>
            <DateRangePickerMobile
              value={sampleDateRange}
              max="2026-10-26"
              presets={rangePresets}
              onApply={() => undefined}
              onCancel={() => undefined}
            />
          </div>
        )
      }
    ]
  },
  {
    name: 'NotificationsPanel',
    group: 'Forms',
    summary: 'The shared heading and content structure for the notification inbox.',
    components: ['NotificationsPanel'],
    examples: [
      {
        id: 'empty',
        title: 'Web and Explorer',
        render: () => (
          <div className={layout.stack}>
            <NotificationsPanel product="web" title="Notifications">
              <p>No notifications yet.</p>
            </NotificationsPanel>
            <NotificationsPanel product="explorer" title="Notifications">
              <p>No notifications yet.</p>
            </NotificationsPanel>
          </div>
        )
      }
    ]
  },
  {
    name: 'SpecialNotification',
    group: 'Forms',
    summary: 'A celebration message with optional artwork and action.',
    components: ['SpecialNotification'],
    examples: [
      {
        id: 'copy',
        title: 'Badge, gift and credits messages',
        render: () => (
          <div className={layout.stack}>
            <SpecialNotification
              title="New badge unlocked!"
              description="Welcome to Decentraland"
            />
            <SpecialNotification title="A friend sent you a gift!" />
            <SpecialNotification
              title="Weekly goal completed!"
              description="Claim your Credits to unlock them"
            />
          </div>
        )
      }
    ]
  },
  {
    name: 'SegmentedSwitch',
    group: 'Forms',
    summary: 'A two-option switch, as a radio group: text labels, or icons and/or labels.',
    components: ['SegmentedSwitchText', 'SegmentedSwitchIcon'],
    examples: [
      {
        id: 'text-sizes',
        title: 'Text: lg, md, sm, xs, xxs and disabled',
        render: () => (
          <div className={layout.row}>
            {segmentedSizes.map((size) => (
              <DensityDemo key={size} size={size} />
            ))}
            <DensityDemo size="lg" disabled />
          </div>
        )
      },
      {
        id: 'icon-sizes',
        title: 'Icon: lg, md, sm, xs, xxs',
        render: () => (
          <div className={layout.row}>
            {segmentedSizes.map((size) => (
              <ViewDemo key={size} size={size} />
            ))}
          </div>
        )
      },
      {
        id: 'icon-display',
        title: 'Icon with labels: label only, icon and label',
        render: () => (
          <div className={layout.row}>
            <ViewDemo size="lg" display="label" />
            <CurrencyDemo />
          </div>
        )
      },
      {
        id: 'mobile',
        title: 'Desktop and mobile heights (lg 48 and 52)',
        render: () => (
          <div className={layout.row}>
            <BodyShapeDemo device="desktop" />
            <BodyShapeDemo device="mobile" />
          </div>
        )
      }
    ]
  },
  {
    name: 'Switch',
    group: 'Forms',
    summary: 'An on/off switch with its label.',
    components: ['Switch'],
    examples: [
      {
        id: 'states',
        title: 'Off, on, disabled and hidden label',
        render: () => (
          <div className={layout.stack}>
            <Switch label="Notifications" />
            <Switch label="Background music" defaultChecked />
            <Switch label="Unavailable" disabled />
            <Switch label="Voice chat" labelHidden defaultChecked />
          </div>
        )
      },
      {
        id: 'hud',
        title: 'Explorer HUD appearance: default, small and small on a light panel',
        render: () => (
          <div className={layout.row}>
            <Switch appearance="hud" label="Fullscreen" labelHidden defaultChecked />
            <Switch appearance="hud" label="Fullscreen off" labelHidden />
            <Switch appearance="hud" size="sm" label="Hear others" labelHidden defaultChecked />
            <Switch appearance="hud" size="sm" label="Hear others off" labelHidden />
            <span style={{ padding: 8, borderRadius: 8, background: '#fcfcfc' }}>
              <Switch appearance="hud" size="sm" surface="light" label="Map layer" labelHidden />
            </span>
            <Switch appearance="hud" label="Unavailable" labelHidden disabled />
          </div>
        )
      }
    ]
  },
  {
    name: 'InputExplorerNames',
    group: 'Forms',
    summary: 'The text field on the Explorer surface.',
    components: ['InputExplorerNames'],
    examples: [
      ...inputExamples(InputExplorerNames),
      {
        id: 'textarea',
        title: 'textarea-white: empty, with a description, and with an error',
        render: () => (
          <div className={`${layout.stack} ${layout.field}`}>
            <InputExplorerNames multiline label="Description" placeholder="Write here" />
            <InputExplorerNames
              multiline
              label="Description"
              description="Be as descriptive as you can"
              defaultValue="Complete the parkour challenge"
            />
            <InputExplorerNames multiline label="Description" error="Add a description" />
          </div>
        )
      },
      {
        id: 'hud',
        title:
          "Explorer HUD: the dark field, the light field, an invalid value, an action, the large field, a multi-line one, the field and the multi-line one at the Dropdown control's size, and a bare multi-line one, whose box is its host's",
        render: () => (
          <div className={`${layout.stack} ${layout.field}`}>
            <InputExplorerNames appearance="hud" label="Name" defaultValue="robtfm" />
            <InputExplorerNames
              appearance="hud"
              variant="light"
              label="Name"
              placeholder="Your name"
            />
            <InputExplorerNames appearance="hud" invalid label="Link" defaultValue="not-a-url" />
            <InputExplorerNames
              appearance="hud"
              label="Name"
              defaultValue="robtfm"
              fieldAction={{
                icon: <GeneralSearch size={18} aria-hidden="true" />,
                label: 'Search',
                onClick: () => {}
              }}
            />
            <InputExplorerNames
              appearance="hud"
              fieldSize="lg"
              label="Name"
              defaultValue="robtfm"
            />
            <InputExplorerNames
              appearance="hud"
              multiline
              label="About me"
              placeholder="Tell people about yourself"
            />
            <InputExplorerNames
              appearance="hud"
              variant="light"
              fieldSize="control"
              label="Profession"
              placeholder="Write here"
            />
            <InputExplorerNames
              appearance="hud"
              multiline
              variant="light"
              fieldSize="control"
              resize="none"
              label="About me"
              placeholder="Write about you"
            />
            <InputExplorerNames
              appearance="hud"
              multiline
              variant="bare"
              resize="none"
              rows={2}
              label="New announcement"
              placeholder="Any Announcement to share with your Community?"
            />
          </div>
        )
      }
    ]
  },
  {
    name: 'CoverUploader',
    group: 'Forms',
    summary: "Figma's cover-uploader, vertical: picks or takes a dropped picture.",
    components: ['CoverUploader'],
    examples: [
      {
        id: 'states',
        title: 'Empty, error, and empty with the edit button at 200px',
        render: () => (
          <div className={layout.row}>
            <CoverUploader
              label="Choose a cover"
              title="Select an event cover"
              description="Choose a picture from your gallery or drop it here"
              sizeHint="Recommended size: 1340 × 670"
              onSelect={() => {}}
            />
            <CoverUploader
              label="Choose a cover"
              title="Select an event cover"
              description="Choose a picture from your gallery or drop it here"
              error="The file is too large. Max 500kb."
              onSelect={() => {}}
            />
            <CoverUploader
              label="Choose a picture"
              editLabel="Edit picture"
              className={layout.square200}
              onSelect={() => {}}
            />
          </div>
        )
      },
      {
        id: 'filled',
        title: 'Filled, and filled with an error',
        render: () => (
          <div className={layout.row}>
            <CoverUploader
              label="Choose a cover"
              editLabel="Edit cover"
              image={covers.plaza}
              onSelect={() => {}}
            />
            <CoverUploader
              label="Choose a cover"
              editLabel="Edit cover"
              image={covers.plaza}
              error="The file is too large. Max 500kb."
              onSelect={() => {}}
            />
          </div>
        )
      }
    ]
  },
  {
    name: 'InputWebCreatorTools',
    group: 'Forms',
    summary: 'The text field on the web surface.',
    components: ['InputWebCreatorTools'],
    examples: inputExamples(InputWebCreatorTools)
  },
  {
    name: 'WebSelect',
    group: 'Forms',
    summary: 'The native select styled for the web surface.',
    components: ['WebSelect'],
    examples: [
      {
        id: 'states',
        title: 'Enabled and disabled',
        render: () => (
          <div className={layout.stack}>
            <WebSelect aria-label="Network" defaultValue="polygon">
              <option value="ethereum">Ethereum</option>
              <option value="polygon">Polygon</option>
            </WebSelect>
            <WebSelect aria-label="Network (disabled)" disabled defaultValue="ethereum">
              <option value="ethereum">Ethereum</option>
            </WebSelect>
          </div>
        )
      },
      {
        id: 'labelled',
        title: 'Label, description and error',
        render: () => (
          <div className={layout.stack}>
            <WebSelect
              label="Network"
              description="Where the item is minted."
              defaultValue="polygon"
            >
              <option value="ethereum">Ethereum</option>
              <option value="polygon">Polygon</option>
            </WebSelect>
            <WebSelect
              label={
                <span>
                  Reason <span aria-hidden="true">*</span>
                </span>
              }
              error="Choose a reason"
              defaultValue=""
              required
            >
              <option value="" disabled>
                Choose a reason
              </option>
              <option value="spam">Spam</option>
            </WebSelect>
          </div>
        )
      }
    ]
  },
  {
    name: 'WebTextarea',
    group: 'Forms',
    summary: 'The native textarea styled for the web surface.',
    components: ['WebTextarea'],
    examples: [
      {
        id: 'states',
        title: 'Empty, filled and disabled',
        render: () => (
          <div className={layout.stack}>
            <WebTextarea aria-label="Description" placeholder="Describe your scene" rows={3} />
            <WebTextarea
              aria-label="Description (filled)"
              defaultValue="A plaza with a stage and a gallery."
              rows={3}
            />
            <WebTextarea aria-label="Description (disabled)" disabled rows={2} />
          </div>
        )
      },
      {
        id: 'labelled',
        title: 'Label, hint and error',
        render: () => (
          <div className={layout.stack}>
            <WebTextarea label="Description" hint="Up to 500 characters." rows={3} />
            <WebTextarea label="Details" error="Add a few words" rows={3} />
          </div>
        )
      }
    ]
  },
  {
    name: 'FieldError',
    group: 'Forms',
    summary: 'The shared fields’ error line, for a control without a shared field around it.',
    components: ['FieldError'],
    examples: [
      {
        id: 'surfaces',
        title: 'Web and Explorer, on one line and wrapping',
        render: () => (
          <div className={`${layout.stack} ${layout.narrow}`}>
            <FieldError>Please upload the evidence of your issue</FieldError>
            <FieldError>
              You must confirm this information is accurate before you submit the report
            </FieldError>
            <FieldError surface="explorer">Name taken</FieldError>
            <FieldError surface="explorer">
              This name is already claimed by another player in this world
            </FieldError>
          </div>
        )
      },
      {
        id: 'checkbox',
        title: 'Under a checkbox that it describes',
        render: () => (
          <div className={`${layout.stack} ${layout.narrow}`}>
            <CheckboxLabel
              label="I confirm this report is accurate."
              aria-invalid
              aria-describedby="gallery-confirm-error"
            />
            <FieldError id="gallery-confirm-error">
              You must confirm this information is accurate
            </FieldError>
          </div>
        )
      }
    ]
  },
  {
    name: 'Dropdown',
    group: 'Forms',
    summary: 'A single or multiple choice list with its label and optional help.',
    components: ['Dropdown'],
    minHeight: 420,
    examples: [
      {
        id: 'empty',
        title: 'Single, nothing chosen',
        render: () => <SingleDropdownDemo initial={null} />
      },
      {
        id: 'chosen',
        title: 'Single, chosen',
        render: () => <SingleDropdownDemo initial="ethereum" />
      },
      {
        id: 'dark',
        title: 'Dark, chosen (the Places filters)',
        render: () => <SingleDropdownDemo initial="ethereum" variant="dark" />
      },
      {
        id: 'secondary',
        title: 'Secondary (the Shop results bar)',
        note: "Figma's dropdown-secondary: the label inside the trigger, no container until hovered or open, and its dropdown-panel.",
        render: () => <SingleDropdownDemo initial="ethereum" variant="secondary" />
      },
      {
        id: 'white',
        title: 'White (the Explorer dropdown-field)',
        note: "Figma's dropdown-field (title, description and info) over a White dropdown-trigger, and the White dropdown-panel.",
        render: () => (
          <SingleDropdownDemo
            initial="ethereum"
            variant="white"
            description="The network the purchase settles on."
          />
        )
      },
      {
        id: 'semi-transparent',
        title: 'Semi-transparent (the item page activity sort)',
        note: "Figma's dropdown-trigger in its Semi-transparent theme: a White 5 field in a White 40 border, over the dark list.",
        render: () => <SingleDropdownDemo initial="ethereum" variant="semiTransparent" />
      },
      { id: 'multiple', title: 'Multiple', render: () => <MultipleDropdownDemo /> },
      {
        id: 'disabled',
        title: 'Disabled, nothing chosen and no placeholder',
        render: () => (
          <div className={layout.field}>
            <Dropdown
              label="Network"
              options={networks}
              value={null}
              onChange={() => {}}
              disabled
            />
          </div>
        )
      },
      {
        id: 'disabled-chosen',
        title: 'Disabled, chosen (White)',
        note: "Figma's White Disabled dropdown-trigger: the chosen value stays visible.",
        render: () => (
          <div className={layout.field}>
            <Dropdown
              variant="white"
              label="Network"
              options={networks}
              value="ethereum"
              onChange={() => {}}
              disabled
            />
          </div>
        )
      },
      {
        id: 'hud',
        title: 'Explorer HUD: the dark field, the light field, a disabled one and the sort list',
        render: () => (
          <div className={`${layout.row} ${layout.selectRoom}`}>
            <HudDropdownDemo variant="dark" />
            <HudDropdownDemo variant="light" />
            <Dropdown
              appearance="hud"
              label="Network"
              value="ethereum"
              options={networks}
              onChange={() => {}}
              disabled
            />
            <div className={layout.narrow}>
              <Dropdown
                appearance="hud"
                kind="sort"
                options={['Recently listed', 'Cheapest', 'Newest']}
              />
            </div>
          </div>
        )
      }
    ]
  },
  {
    name: 'LanguageDropdown',
    group: 'Forms',
    summary:
      'The Sites footer language selector: the current flag and name, opening the supported languages above it.',
    components: ['LanguageDropdown'],
    minHeight: 360,
    examples: [
      { id: 'footer', title: 'Footer language selector', render: () => <LanguageDropdownDemo /> }
    ]
  },
  {
    name: 'SearchBar',
    group: 'Forms',
    summary: 'A controlled search field with an optional clear button.',
    components: ['SearchBar'],
    examples: [
      { id: 'empty', title: 'Empty', render: () => <SearchBarDemo initial="" /> },
      {
        id: 'value',
        title: 'With a value and the clear button',
        render: () => <SearchBarDemo initial="Genesis" />
      },
      {
        id: 'semi-transparent',
        title:
          'Semi-transparent (Figma searchbar-semi-transparent): lg empty and with a value, then md/mobile, sm and xs with a value',
        render: () => (
          <div className={`${layout.stack} ${layout.field}`}>
            <SemiTransparentSearchBarDemo initial="" />
            <SemiTransparentSearchBarDemo initial="Genesis" />
            <SemiTransparentSearchBarDemo initial="Genesis" fieldSize="md" />
            <SemiTransparentSearchBarDemo initial="Genesis" fieldSize="sm" />
            <SemiTransparentSearchBarDemo initial="Genesis" fieldSize="xs" />
          </div>
        )
      },
      {
        id: 'hud',
        title: 'Explorer HUD: the dark pill, the light field and the small field',
        render: () => (
          <div className={`${layout.stack} ${layout.field}`}>
            <HudSearchBarDemo variant="dark" fieldSize="md" initial="Genesis" />
            <HudSearchBarDemo variant="light" fieldSize="md" initial="Genesis" />
            <HudSearchBarDemo variant="dark" fieldSize="sm" initial="" />
          </div>
        )
      }
    ]
  },
  {
    name: 'ResultsBlogEntry',
    group: 'Forms',
    summary:
      'A blog search result: the article picture, a one-line title and a two-line summary, the words the search term starts drawn bold.',
    components: ['ResultsBlogEntry'],
    examples: [
      {
        id: 'web',
        title: 'Web (dark background): default, hover (keyboard selection), no picture, long text',
        render: () => (
          <div className={layout.entries}>
            <ResultsBlogEntry
              product="web"
              title="Spot Scams & Stay Safe in Decentraland"
              summary="Learn how to spot scams in Decentraland. Protect your wallet, NAMEs, and assets with tips on impersonation, phishing, fake giveaways and more."
              term="decentraland"
              image={covers.plaza}
            />
            <ResultsBlogEntry
              product="web"
              active
              title="Spot Scams & Stay Safe in Decentraland"
              summary="Learn how to spot scams in Decentraland."
              term="scam"
              image={covers.plaza}
            />
            <ResultsBlogEntry
              product="web"
              title="Genesis Plaza relaunched"
              summary="No picture: the placeholder gradient is painted."
              term="genesis"
            />
            <ResultsBlogEntry
              product="web"
              title="A very long title that does not fit on a single line of the result and is cut with an ellipsis"
              summary="A very long summary that keeps going well past two lines so the clamp has something to cut, with the term decentraland near the end of the text where it is no longer visible."
              term="decentraland"
              image={covers.plaza}
            />
          </div>
        )
      },
      {
        id: 'explorer',
        title: 'Explorer (light background): default and hover',
        render: () => (
          <div className={`${layout.entries} ${layout.lightRoom}`}>
            <ResultsBlogEntry
              title="Spot Scams & Stay Safe in Decentraland"
              summary="Learn how to spot scams in Decentraland. Protect your wallet, NAMEs, and assets with tips on impersonation, phishing, fake giveaways and more."
              term="decentraland"
              image={covers.plaza}
            />
            <ResultsBlogEntry
              active
              title="Spot Scams & Stay Safe in Decentraland"
              summary="Learn how to spot scams in Decentraland."
              term="decentraland"
            />
          </div>
        )
      }
    ]
  },
  {
    name: 'FieldLabel',
    group: 'Forms',
    summary:
      'A field label with an optional mark, notice and helper line, plain or in small capitals.',
    components: ['FieldLabel'],
    examples: [
      {
        id: 'forms',
        title: 'Plain, and with a notice and a helper line',
        render: () => (
          <div className={layout.stack}>
            <FieldLabel>Name</FieldLabel>
            <FieldLabel notice="Optional" sublabel="Shown on your passport">
              Country
            </FieldLabel>
          </div>
        )
      },
      {
        id: 'caps',
        title: 'In small capitals, with a mark before the text',
        render: () => (
          <div className={layout.stack}>
            <FieldLabel variant="caps" icon={<GeneralSearch size={20} />}>
              Favorite hobby
            </FieldLabel>
            <FieldLabel variant="caps">Real name</FieldLabel>
          </div>
        )
      }
    ]
  },
  {
    name: 'CharCounter',
    group: 'Forms',
    summary: 'The current/max readout under a text field.',
    components: ['CharCounter'],
    examples: [
      {
        id: 'formats',
        title: 'The three formats, and a count above its maximum',
        render: () => (
          <div className={layout.narrow}>
            <CharCounter current={3} max={10} />
            <CharCounter current={3} max={10} format="spaced" />
            <CharCounter current={3} max={10} format="words" />
            <CharCounter current={12} max={10} />
          </div>
        )
      }
    ]
  },
  {
    name: 'CodeInput',
    group: 'Forms',
    summary: 'A one-time code typed into a row of slots.',
    components: ['CodeInput'],
    examples: [
      {
        id: 'states',
        title: 'Typing, accepted and refused',
        render: () => <CodeInputExample />
      }
    ]
  },
  {
    name: 'ColorPicker',
    group: 'Forms',
    summary:
      'A button showing a colour that opens preset toggles and hue, saturation and brightness bars.',
    components: ['ColorPicker'],
    minHeight: 640,
    examples: [
      {
        id: 'full',
        title: 'The COLOR button: presets and the three bars',
        render: () => <ColorPickerExample />
      },
      {
        id: 'trigger',
        title: 'The hue bar only, opened by a button of the page beside a name',
        render: () => <ColorPickerExample trigger />
      }
    ]
  },
  {
    name: 'DateField',
    group: 'Forms',
    summary:
      'A date entered as three lists, day, month and year, or typed into one field, with no native date picker.',
    components: ['DateField'],
    minHeight: 420,
    examples: [
      {
        id: 'dark',
        title: 'Unset, then chosen part by part',
        render: () => <DateFieldExample initial="" />
      },
      {
        id: 'light',
        title: 'The light variant, with a date',
        surface: 'light',
        render: () => <DateFieldExample initial="1995-02-28" variant="light" />
      },
      {
        id: 'disabled',
        title: 'Disabled',
        render: () => <DateFieldExample initial="2001-07-04" disabled />
      },
      {
        id: 'text',
        title:
          "Typed into one field as DD/MM/YYYY, at the Dropdown control's size, saying so under a date that is not one",
        surface: 'light',
        render: () => <DateFieldExample initial="1995-11-09" variant="light" entry="text" />
      }
    ]
  },
  {
    name: 'Slider',
    group: 'Forms',
    summary: 'A range input with a ruby fill, in four tracks, with optional steppers.',
    components: ['Slider'],
    examples: [
      {
        id: 'variants',
        title: 'Thin, thick with steppers, pin with steppers, rail, and disabled',
        render: () => <SliderExample />
      }
    ]
  },
  {
    name: 'RangeSlider',
    group: 'Forms',
    summary:
      "Figma's slider-range-bar: two handles over one track, the range between them in action/primary.",
    components: ['RangeSlider'],
    examples: [
      {
        id: 'range',
        title: 'A range, and disabled',
        render: () => <RangeSliderExample />
      }
    ]
  },
  {
    name: 'PriceRange',
    group: 'Forms',
    summary:
      'Figma\'s price-range (product=web): Min and Max fields either side of "to", over RangeSlider and the range\'s two ends.',
    components: ['PriceRange'],
    examples: [
      {
        id: 'web',
        title: 'Credits, with bounds the caller refuses, and the slider alone',
        render: () => <PriceRangeExample />
      }
    ]
  },
  {
    name: 'SubmitField',
    group: 'Forms',
    summary: 'A light text field with its submit button inside it.',
    components: ['SubmitField'],
    examples: [
      {
        id: 'states',
        title: 'Ready, held, busy and with an error',
        render: () => <SubmitFieldExample />
      }
    ]
  }
]

function CodeInputExample() {
  const [code, setCode] = useState('12')
  return (
    <div className={layout.strip}>
      <div className={layout.stack}>
        <CodeInput value={code} onChange={setCode} />
        <CodeInput
          value="123456"
          onChange={() => {}}
          state="success"
          disabled
          aria-label="Accepted code"
        />
        <CodeInput
          value="123456"
          onChange={() => {}}
          state="error"
          disabled
          aria-label="Refused code"
        />
      </div>
    </div>
  )
}

function SubmitFieldExample() {
  const [email, setEmail] = useState('ada@example.com')
  const noop = () => {}
  return (
    <div className={layout.ringRoom}>
      <SubmitField
        aria-label="Email"
        type="email"
        placeholder="your@email.com"
        value={email}
        onChange={setEmail}
        onSubmit={noop}
        submitLabel="NEXT"
        canSubmit
      />
      <SubmitField
        aria-label="Email, held"
        value=""
        placeholder="your@email.com"
        onChange={noop}
        onSubmit={noop}
        submitLabel="NEXT"
        canSubmit={false}
      />
      <SubmitField
        aria-label="Email, busy"
        value="ada@example.com"
        onChange={noop}
        onSubmit={noop}
        submitLabel="NEXT"
        canSubmit
        busy
      />
      <SubmitField
        aria-label="Email, invalid"
        value="ada@"
        onChange={noop}
        onSubmit={noop}
        submitLabel="NEXT"
        canSubmit={false}
        error="Invalid email"
      />
    </div>
  )
}

const HAIR_COLORS = [
  '#1c1c1c',
  '#3c210b',
  '#5b310f',
  '#7b4818',
  '#985f37',
  '#8c2014',
  '#e98234',
  '#ffbe28'
]
const NAME_COLORS = ['#a140ff', '#ff40ad', '#ff9840', '#ffe340', '#40ff45', '#40eaff']

function ColorPickerExample({ trigger = false }: { trigger?: boolean }) {
  const [color, setColor] = useState(trigger ? '#40eaff' : '#5b310f')
  if (!trigger)
    return (
      <ColorPicker label="Hair color" value={color} presets={HAIR_COLORS} onChange={setColor} />
    )
  return (
    <span style={{ display: 'inline-flex', alignItems: 'center', gap: 8, color }}>
      Ada
      <ColorPicker
        label="Name color"
        value={color}
        presets={NAME_COLORS}
        hueOnly
        trigger={(button) => (
          <Button
            appearance="hud"
            control="pill"
            variant="solid"
            aria-pressed={undefined}
            {...button}
          >
            Color
          </Button>
        )}
        onChange={setColor}
      />
    </span>
  )
}

function DateFieldExample({
  initial,
  variant,
  disabled,
  entry
}: {
  initial: string
  variant?: 'light'
  disabled?: boolean
  entry?: 'text'
}) {
  const [date, setDate] = useState(initial)
  return (
    <div className={layout.field}>
      <DateField
        label="Birth date"
        value={date}
        onChange={setDate}
        variant={variant}
        disabled={disabled}
        entry={entry}
        fieldSize={entry === 'text' ? 'control' : undefined}
        error={entry === 'text' ? 'Enter a date as DD/MM/YYYY' : undefined}
      />
      <p>{date === '' ? 'No date yet' : date}</p>
    </div>
  )
}

function PriceRangeExample() {
  const [range, setRange] = useState({ low: 100, high: 800 })
  const [distance, setDistance] = useState({ low: 2, high: 6 })
  const [min, setMin] = useState('100')
  const [max, setMax] = useState('800')
  const lo = Number(min)
  const hi = Number(max)
  const refused = min !== '' && max !== '' && (Number.isNaN(lo) || Number.isNaN(hi) || lo > hi)
  const problem = !refused
    ? undefined
    : Number.isNaN(lo) || Number.isNaN(hi)
      ? 'Enter an amount, such as 10.'
      : 'The minimum is above the maximum.'
  const end = (amount: number) => (
    <>
      <ShopCredits size={16} aria-hidden="true" />
      {amount.toLocaleString('en-US')}
    </>
  )
  // A typed amount moves its handle once it is a number on the scale; anything else stays in the field alone.
  const type = (handle: 'low' | 'high', set: (value: string) => void) => (value: string) => {
    set(value)
    const amount = Number(value)
    if (value !== '' && Number.isFinite(amount) && amount >= 0 && amount <= 1000)
      // The handles never cross: a refused pair stays in the fields and stops the handle at the other one.
      setRange((current) =>
        handle === 'low'
          ? { ...current, low: Math.min(amount, current.high) }
          : { ...current, high: Math.max(amount, current.low) }
      )
  }
  const slider = {
    low: range.low,
    high: range.high,
    max: 1000,
    lowLabel: 'Minimum price slider',
    highLabel: 'Maximum price slider',
    onChange: (handle: 'low' | 'high', value: number) => {
      setRange((current) => ({ ...current, [handle]: value }))
      if (handle === 'low') setMin(String(value))
      else setMax(String(value))
    }
  }
  return (
    <div className={layout.narrow}>
      <div className={layout.priceRanges}>
        <PriceRange
          min={{
            label: 'Min',
            'aria-label': 'Minimum price',
            value: min,
            onChange: type('low', setMin)
          }}
          max={{
            label: 'Max',
            'aria-label': 'Maximum price',
            value: max,
            onChange: type('high', setMax)
          }}
          to="to"
          error={problem}
          slider={slider}
          ends={[end(0), end(1000)]}
        />
        <PriceRange
          min={{
            label: 'Min',
            'aria-label': 'Minimum price, refused',
            value: '900',
            onChange: () => {}
          }}
          max={{
            label: 'Max',
            'aria-label': 'Maximum price, refused',
            value: '200',
            onChange: () => {}
          }}
          to="to"
          error="The minimum is above the maximum."
          slider={{
            ...slider,
            low: 200,
            high: 900,
            lowLabel: 'Minimum, refused',
            highLabel: 'Maximum, refused',
            onChange: () => {}
          }}
          ends={[end(0), end(1000)]}
        />
        <PriceRange
          slider={{
            low: distance.low,
            high: distance.high,
            max: 10,
            lowLabel: 'Minimum distance',
            highLabel: 'Maximum distance',
            onChange: (handle, value) => setDistance((current) => ({ ...current, [handle]: value }))
          }}
          ends={['0', '10']}
        />
      </div>
    </div>
  )
}

function RangeSliderExample() {
  const [range, setRange] = useState({ low: 20, high: 70 })
  return (
    <div className={layout.narrow}>
      <div className={layout.stack}>
        <RangeSlider
          low={range.low}
          high={range.high}
          lowLabel="Minimum"
          highLabel="Maximum"
          onChange={(handle, value) => setRange((current) => ({ ...current, [handle]: value }))}
        />
        <RangeSlider
          low={20}
          high={70}
          disabled
          lowLabel="Minimum, disabled"
          highLabel="Maximum, disabled"
          onChange={() => {}}
        />
      </div>
    </div>
  )
}

function SliderExample() {
  const [value, setValue] = useState(40)
  return (
    <div className={layout.narrow}>
      <div className={layout.stack}>
        <Slider value={value} onChange={setValue} aria-label="Thin" />
        <Slider variant="thick" arrows value={value} onChange={setValue} aria-label="Thick" />
        <Slider variant="pin" arrows value={value} onChange={setValue} aria-label="Pin" />
        <Slider variant="rail" value={value} onChange={setValue} aria-label="Rail" />
        <Slider value={value} disabled onChange={setValue} aria-label="Disabled" />
      </div>
    </div>
  )
}
