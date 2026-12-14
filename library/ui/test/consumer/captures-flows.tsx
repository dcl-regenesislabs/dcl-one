// Flows for captures/capture.ts's test: `walk` and `focus` keep the runner's rules, each other one breaks one of them.
import { useLayoutEffect, useRef, useState, type FocusEvent, type ReactNode } from 'react'
import { createRoot } from 'react-dom/client'
import type { CaptureFlowInfo } from '../../captures/flow'

const DOCS = 'https://docs.example.com/guide?token=kept-out'

/** Gates a step releases, each opened once. */
const gates = new Map<string, () => void>()
const gate = (name: string) => new Promise<void>((resolve) => gates.set(name, resolve))
const handoffs: string[] = []
const effects: Record<string, unknown> = {}
/** What reading the effects does besides, on a page that sets it. */
let onEffects: (() => void) | undefined
const search = new URLSearchParams(location.search)
// With `?loud`, a flow's page logs an error as it loads, before the flow is drawn (the page that lists the flows does
// not: the window's name tells the two apart, as below).
if (search.has('loud') && window.name === 'listed') console.error('Loading broke something')
// With `?leave=listing` the page goes elsewhere as the runner lists its flows, its first load; with `?leave=load`, as a
// flow's page loads. The window's name outlives the page, so it tells the two apart.
if (search.get('leave') === (window.name === 'listed' ? 'load' : 'listing')) location.assign(DOCS)
window.name = 'listed'
// With `?write-on-leave`, every page of the origin writes to its storage as it is closed: the one that lists the flows
// too, which is closed before the first flow loads.
if (search.has('write-on-leave'))
  window.addEventListener('pagehide', () => localStorage.setItem('visited', 'late'))

function Walk() {
  const [name, setName] = useState('')
  const [answered, setAnswered] = useState<number | null>(null)
  const [confirm, setConfirm] = useState<'idle' | 'waiting' | 'done'>('idle')
  const [escaped, setEscaped] = useState(false)
  useLayoutEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return
      setEscaped(true)
      effects.escaped = true
    }
    document.addEventListener('keydown', onKey)
    return () => document.removeEventListener('keydown', onKey)
  }, [])
  return (
    <main>
      <h1>Start</h1>
      <input
        aria-label="Name"
        value={name}
        onChange={(event) => {
          setName(event.target.value)
          effects.typed = event.target.value
        }}
      />
      {name && <p>Hello {name}</p>}
      <button
        type="button"
        onClick={async () => {
          const { n } = (await (await fetch('/api/answer')).json()) as { n: number }
          setAnswered(n)
          effects.answered = n
        }}
      >
        Load
      </button>
      {answered !== null && <p>Answered {answered}</p>}
      <button
        type="button"
        onClick={async () => {
          setConfirm('waiting')
          await gate('wallet')
          setConfirm('done')
          effects.confirmed = true
        }}
      >
        Confirm
      </button>
      {confirm === 'waiting' && <p>Waiting</p>}
      {confirm === 'done' && <p>Confirmed</p>}
      {escaped && <p>Escaped</p>}
      <a href={DOCS}>Docs</a>
      <button type="button" onClick={() => handoffs.push('host:sign-in')}>
        Sign in
      </button>
    </main>
  )
}

/** The focus ring as each control reports it when focused: a click draws none, Tab does. */
function Focus() {
  const [said, setSaid] = useState('Nothing focused')
  const report = (label: string) => (event: FocusEvent<HTMLButtonElement>) =>
    setSaid(`${label} ${event.currentTarget.matches(':focus-visible') ? 'with' : 'without'} ring`)
  return (
    <main>
      <button type="button" onFocus={report('First')}>
        First
      </button>
      <button type="button" onFocus={report('Second')}>
        Second
      </button>
      <p>{said}</p>
    </main>
  )
}

/** Says how it was pressed: a phone's flow taps, a desktop's clicks. */
function Pointer() {
  const [by, setBy] = useState('')
  return (
    <main>
      <h1>Start</h1>
      <button type="button" onPointerDown={(event) => setBy(event.pointerType)}>
        Press
      </button>
      {by && <p>Pressed by {by}</p>}
    </main>
  )
}

/** What the page's origin kept from before: a flow starts with none. */
function Fresh() {
  const [before] = useState(() => localStorage.getItem('visited'))
  useLayoutEffect(() => localStorage.setItem('visited', 'yes'), [])
  return (
    <main>
      <h1>Start</h1>
      <p>{before ? 'Visited before' : 'First visit'}</p>
    </main>
  )
}

/** Fails as its gate is released, once its step is captured. */
function Late() {
  useLayoutEffect(() => {
    gates.set('late', () => console.error('The release broke something'))
  }, [])
  return (
    <main>
      <h1>Start</h1>
    </main>
  )
}

/** Calls a host callback as its gate is released, once its step is captured. */
function LeavingRelease() {
  useLayoutEffect(() => {
    gates.set('leave', () => void handoffs.push('host:sign-in'))
  }, [])
  return (
    <main>
      <h1>Start</h1>
    </main>
  )
}

/** Calls a host callback as its effects are read, after its step was checked. */
function LeavingEffects() {
  useLayoutEffect(() => {
    onEffects = () => void handoffs.push('host:sign-in')
  }, [])
  return (
    <main>
      <h1>Start</h1>
    </main>
  )
}

function NoisyEffects() {
  useLayoutEffect(() => {
    onEffects = () => console.error('Reading the effects broke something')
  }, [])
  return (
    <main>
      <h1>Start</h1>
    </main>
  )
}

/** A Buy in each of two regions: `tell` says which was pressed, by an error or in the effects. */
function Surfaces({ scope, tell }: { scope: [string, string]; tell: 'error' | 'effects' }) {
  const [from, setFrom] = useState('')
  const buy = (region: string) => () => {
    if (tell === 'error') console.error(`The Buy in ${region} was pressed`)
    effects.from = region
    setFrom(region)
  }
  return (
    <main>
      <h1>Start</h1>
      {scope.map((region) => (
        <section key={region} data-region={region}>
          <button type="button" onClick={buy(region)}>
            Buy
          </button>
        </section>
      ))}
      {from && <p>Bought in {from}</p>}
    </main>
  )
}

/** A picture far below the window, and a button under it that the step scrolls to. */
function FarPicture({ src }: { src?: string }) {
  const [shown, setShown] = useState(false)
  return (
    <main>
      <h1>Ready</h1>
      <div style={{ height: 8000 }} />
      {src === 'none' ? (
        <div style={{ width: 240, height: 120 }} />
      ) : (
        <img
          alt="Far"
          src={src}
          loading="lazy"
          width={240}
          height={120}
          style={{ display: 'block' }}
        />
      )}
      <button type="button" onClick={() => setShown(true)}>
        Show
      </button>
      {shown && <p>Shown</p>}
    </main>
  )
}

function Clicks({ children, onClick }: { children?: ReactNode; onClick?: () => void }) {
  const [clicked, setClicked] = useState(false)
  return (
    <main>
      <h1>Start</h1>
      <button
        type="button"
        onClick={() => {
          setClicked(true)
          effects.clicked = 1
          onClick?.()
        }}
      >
        Go
      </button>
      {clicked && <p>Elsewhere</p>}
      {children}
    </main>
  )
}

const leakPort = () => new URLSearchParams(location.search).get('leak')

/**
 * Waits for the test to open its gap (a request its server holds), once its step is checked, and then does `does` in
 * it: an error, a host callback, or leaving the app. Then it tells the test it did (captures-flows.browser.build.test.ts).
 */
function Gap({ does }: { does: 'error' | 'host' | 'leave' }) {
  useLayoutEffect(() => {
    void fetch('/gap/hold').then(() => {
      if (does === 'error') console.error('The gap broke something')
      else if (does === 'host') handoffs.push('host:sign-in')
      else location.assign(DOCS)
      // The handoff's request is under way before the test hears it is done.
      setTimeout(() => void fetch('/gap/done'), does === 'leave' ? 100 : 0)
    })
  }, [does])
  return (
    <main>
      <h1>Start</h1>
    </main>
  )
}

/** Asks for each of `paths` on Go, and shows what each answered, its status and its body. */
function Asks({ paths }: { paths: string[] }) {
  const [got, setGot] = useState<string | null>(null)
  const ask = () =>
    void Promise.all(
      paths.map(async (path) => {
        const answer = await fetch(path)
        return `${answer.status}:${await answer.text()}`
      })
    ).then(
      (answers) => setGot(answers.join(' ')),
      () => setGot('failed')
    )
  return (
    <main>
      <h1>Start</h1>
      <button type="button" onClick={ask}>
        Go
      </button>
      {got && <p>Answered {got}</p>}
    </main>
  )
}

/**
 * Opens a window of the page's origin, which says once it is there, and stays open. A window of its own, not a tab: a tab
 * would hide the page, whose frames then stop.
 */
function Opens({ onClose }: { onClose?: 'error' | 'host' }) {
  const [alive, setAlive] = useState(false)
  useLayoutEffect(() => {
    const listen = (event: MessageEvent) => {
      if (event.data !== 'alive') return
      setAlive(true)
      // With `onClose`, the page fails (`error`) or hands off to its host (`host`) as its window is closed: while the
      // runner closes its page, which is still live.
      if (onClose)
        (event.source as Window).addEventListener('pagehide', () => {
          if (onClose === 'error') console.error('Its window was closed')
          else handoffs.push('host:sign-in')
        })
    }
    window.addEventListener('message', listen)
    return () => window.removeEventListener('message', listen)
  }, [onClose])
  return (
    <Clicks onClick={() => void window.open('/popup/page', '_blank', 'popup,width=320,height=240')}>
      {alive && <p>Popup alive</p>}
    </Clicks>
  )
}

/** Writes to its storage as its page is closed. */
function WritesOnLeave() {
  useLayoutEffect(() => {
    const leave = () => localStorage.setItem('visited', 'late')
    window.addEventListener('pagehide', leave)
    return () => window.removeEventListener('pagehide', leave)
  }, [])
  return (
    <main>
      <h1>Start</h1>
    </main>
  )
}

/** Its effects: how many elements are drawn pressed (:active) once its last step is captured. */
function Pressed() {
  useLayoutEffect(() => {
    onEffects = () => {
      effects.pressed = document.querySelectorAll(':active').length
    }
  }, [])
  return <Clicks />
}

/** Whether the page's pointer can hover: a desktop's can, a phone's (touch input on) can't. */
function Hovers() {
  return (
    <main>
      <h1>Start</h1>
      <p>{matchMedia('(hover: hover)').matches ? 'Hover: yes' : 'Hover: no'}</p>
    </main>
  )
}

/** A row picked as a checkbox, as a payment row is: with `dead`, a press that never picks it (a swallowed click). */
function Picker({ dead = false }: { dead?: boolean }) {
  const [picked, setPicked] = useState(false)
  return (
    <main>
      <h1>Start</h1>
      <button
        type="button"
        role="checkbox"
        aria-checked={picked}
        onClick={() => dead || setPicked((was) => !was)}
      >
        MANA
      </button>
    </main>
  )
}

/** A box checked as the page opens, which a late picture unchecks as it loads: after its step's first check, as it settles. */
function LateUnpick() {
  const box = useRef<HTMLInputElement>(null)
  return (
    <main>
      <h1>Start</h1>
      <label>
        <input ref={box} type="checkbox" defaultChecked /> MANA
      </label>
      <img
        alt="Late"
        src="/late/picture.webp"
        width={20}
        height={20}
        onLoad={() => {
          if (box.current) box.current.checked = false
        }}
      />
    </main>
  )
}

const PAGES: Record<string, () => ReactNode> = {
  walk: () => <Walk />,
  focus: () => <Focus />,
  plain: () => <Clicks />,
  pointer: () => <Pointer />,
  fresh: () => <Fresh />,
  twins: () => (
    <Clicks>
      <button type="button">Twin</button>
      <button type="button">Twin</button>
    </Clicks>
  ),
  picker: () => <Picker />,
  pressed: () => <Pressed />,
  hovers: () => <Hovers />,
  'dead-picker': () => <Picker dead />,
  'late-unpick': () => <LateUnpick />,
  disabled: () => (
    <Clicks>
      <button type="button" disabled>
        Off
      </button>
    </Clicks>
  ),
  covered: () => (
    <Clicks>
      <button type="button">Under</button>
      <div data-testid="veil" style={{ position: 'fixed', inset: 0, background: 'transparent' }} />
    </Clicks>
  ),
  link: () => (
    <Clicks>
      <a href={DOCS}>Docs</a>
    </Clicks>
  ),
  unanswered: () => <Clicks onClick={() => void fetch('/api/unknown').catch(() => undefined)} />,
  leak: () => (
    <Clicks
      onClick={() =>
        void fetch(`http://127.0.0.1:${leakPort()}/hit`).catch(() => {
          effects.leak = 'failed'
          document.body.insertAdjacentHTML('beforeend', '<p>Leak failed</p>')
        })
      }
    />
  ),
  noisy: () => <Clicks onClick={() => console.error('The click broke something')} />,
  popup: () => <Clicks onClick={() => void window.open(DOCS, '_blank')} />,
  // A window of the page's own origin that asks another origin for something.
  'popup-leak': () => (
    <Clicks
      onClick={() =>
        void window
          .open('', '_blank')
          ?.fetch(`http://127.0.0.1:${leakPort()}/hit`)
          .catch(() => undefined)
      }
    />
  ),
  'popup-alive': () => <Opens />,
  gap: () => <Gap does="error" />,
  'gap-host': () => <Gap does="host" />,
  'gap-leave': () => <Gap does="leave" />,
  empty: () => <Asks paths={['/api/empty']} />,
  falsy: () => <Asks paths={['/api/null', '/api/false', '/api/zero']} />,
  unanswerable: () => <Asks paths={['/api/broken']} />,
  'late-write': () => <WritesOnLeave />,
  'closing-noisy': () => <Opens onClose="error" />,
  'closing-host': () => <Opens onClose="host" />,
  late: () => <Late />,
  'noisy-effects': () => <NoisyEffects />,
  'leaving-effects': () => <LeavingEffects />,
  'leaving-release': () => <LeavingRelease />,
  'two-regions': () => <Surfaces scope={['one', 'two']} tell="error" />,
  surfaces: () => <Surfaces scope={['panel', 'bar']} tell="effects" />,
  // A picture the test's server answers late (captures-flows.browser.build.test.ts).
  'far-picture': () => <FarPicture src="/late/picture.webp" />,
  'far-blank': () => <FarPicture src="none" />,
  'far-sourceless': () => <FarPicture />
}

const START = { id: 'start', title: 'The page', shows: ['Start'] }
/** The Buy of a page that has one in a panel and one in a bar: the panel's on a desktop, the bar's on a phone. */
const SURFACES = { desktop: '[data-region="panel"]', mobile: '[data-region="bar"]' }
const GO = { click: { role: 'button', name: 'Go' } }
const click = (name: string) => ({ click: { role: 'button', name } })
/** Picks the row: its text is on the page either way, so only the row's own state proves the press picked it. */
const PICK = {
  id: 'pick',
  title: 'Pick',
  act: { click: { role: 'checkbox', name: 'MANA' } },
  shows: ['MANA'],
  checked: { role: 'checkbox', name: 'MANA' }
}

const FLOWS: (CaptureFlowInfo & { page: string })[] = [
  {
    id: 'test/flow/walk',
    page: 'walk',
    title: 'Every kind of step',
    answers: [{ path: '/api/answer', body: { n: 7 } }],
    effects: { typed: 'Ada', answered: 7, confirmed: true, escaped: true },
    steps: [
      START,
      {
        id: 'typed',
        title: 'Typed',
        act: { type: { role: 'textbox', name: 'Name', text: 'Ada' } },
        shows: ['Hello Ada']
      },
      { id: 'answered', title: 'Answered', act: click('Load'), shows: ['Answered 7'] },
      {
        id: 'waiting',
        title: 'Held',
        act: click('Confirm'),
        shows: ['Waiting'],
        release: 'wallet'
      },
      { id: 'confirmed', title: 'Released', shows: ['Confirmed'] },
      { id: 'escaped', title: 'Escaped', act: { press: 'Escape' }, shows: ['Escaped'] },
      {
        id: 'left',
        title: 'Left',
        act: { click: { role: 'link', name: 'Docs' } },
        shows: ['Escaped'],
        handoff: 'https://docs.example.com/guide'
      }
    ]
  },
  {
    id: 'test/flow/host',
    page: 'walk',
    title: 'A host callback',
    steps: [
      START,
      {
        id: 'host',
        title: 'Host',
        act: click('Sign in'),
        shows: ['Start'],
        handoff: 'host:sign-in'
      }
    ]
  },
  {
    id: 'test/flow/focus',
    page: 'focus',
    title: 'Focus by pointer and by key',
    steps: [
      { id: 'start', title: 'The page', shows: ['Nothing focused'] },
      { id: 'clicked', title: 'Clicked', act: click('First'), shows: ['First without ring'] },
      { id: 'tabbed', title: 'Tabbed', act: { press: 'Tab' }, shows: ['Second with ring'] }
    ]
  },
  {
    id: 'test/flow/tapped',
    page: 'pointer',
    title: 'Pressed on a phone',
    steps: [
      START,
      { id: 'pressed', title: 'Pressed', act: click('Press'), shows: ['Pressed by touch'] }
    ]
  },
  {
    id: 'test/flow/clicked',
    page: 'pointer',
    title: 'Pressed on a desktop',
    steps: [
      START,
      { id: 'pressed', title: 'Pressed', act: click('Press'), shows: ['Pressed by mouse'] }
    ]
  },
  // Before `fresh`, which a test runs after each (flows run in this list's order).
  {
    id: 'test/flow/popup-alive',
    page: 'popup-alive',
    title: 'A window of the page that stays open',
    steps: [START, { id: 'go', title: 'Go', act: GO, shows: ['Popup alive'] }]
  },
  {
    id: 'test/flow/late-write',
    page: 'late-write',
    title: 'A write as its page is closed',
    steps: [START]
  },
  {
    id: 'test/flow/fresh',
    page: 'fresh',
    title: 'A page with nothing kept',
    steps: [{ id: 'start', title: 'The page', shows: ['First visit'] }]
  },
  {
    id: 'test/flow/popup',
    page: 'popup',
    title: 'A window the page opens',
    steps: [
      START,
      {
        id: 'go',
        title: 'Go',
        act: GO,
        shows: ['Elsewhere'],
        handoff: 'https://docs.example.com/guide'
      }
    ]
  },
  {
    id: 'test/flow/missing-target',
    page: 'plain',
    title: 'A target the page lacks',
    steps: [START, { id: 'nowhere', title: 'Nowhere', act: click('Nowhere'), shows: ['Start'] }]
  },
  {
    id: 'test/flow/ambiguous',
    page: 'twins',
    title: 'Two targets of one name',
    steps: [START, { id: 'twin', title: 'Twin', act: click('Twin'), shows: ['Start'] }]
  },
  // Not tapped on any viewport, so it can hover on each: on a desktop after a phone too.
  {
    id: 'test/flow/hovers',
    page: 'hovers',
    title: 'A view that hovers',
    view: true,
    steps: [{ ...START, shows: ['Hover: yes'] }]
  },
  {
    id: 'test/flow/pressed',
    page: 'pressed',
    title: 'A press, then nothing drawn pressed',
    effects: { clicked: 1, pressed: 0 },
    steps: [START, { id: 'go', title: 'Go', act: GO, shows: ['Elsewhere'] }]
  },
  {
    id: 'test/flow/checked',
    page: 'picker',
    title: 'A row a press picks',
    steps: [START, PICK]
  },
  {
    id: 'test/flow/unchecked',
    page: 'dead-picker',
    title: 'A row a press never picks',
    steps: [START, PICK]
  },
  {
    id: 'test/flow/unpicked-late',
    page: 'late-unpick',
    title: 'A row checked until a late picture unchecks it',
    steps: [{ ...START, checked: { role: 'checkbox', name: 'MANA' } }]
  },
  {
    id: 'test/flow/disabled',
    page: 'disabled',
    title: 'A disabled target',
    steps: [START, { id: 'off', title: 'Off', act: click('Off'), shows: ['Start'] }]
  },
  {
    id: 'test/flow/covered',
    page: 'covered',
    title: 'A target under something else',
    steps: [START, { id: 'under', title: 'Under', act: click('Under'), shows: ['Start'] }]
  },
  {
    id: 'test/flow/never-shown',
    page: 'plain',
    title: 'A text the step never shows',
    steps: [START, { id: 'go', title: 'Go', act: GO, shows: ['Arrived'] }]
  },
  {
    id: 'test/flow/early-handoff',
    page: 'link',
    title: 'Leaving the app on a step that does not hand off',
    steps: [
      START,
      {
        id: 'docs',
        title: 'Docs',
        act: { click: { role: 'link', name: 'Docs' } },
        shows: ['Start']
      }
    ]
  },
  {
    id: 'test/flow/wrong-handoff',
    page: 'link',
    title: 'Leaving for another place than the step says',
    steps: [
      START,
      {
        id: 'docs',
        title: 'Docs',
        act: { click: { role: 'link', name: 'Docs' } },
        shows: ['Start'],
        handoff: 'https://docs.example.com/other'
      }
    ]
  },
  {
    id: 'test/flow/no-handoff',
    page: 'plain',
    title: 'A step that says it hands off and stays',
    steps: [
      START,
      {
        id: 'go',
        title: 'Go',
        act: GO,
        shows: ['Elsewhere'],
        handoff: 'https://docs.example.com/guide'
      }
    ]
  },
  {
    id: 'test/flow/unanswered',
    page: 'unanswered',
    title: 'A request the scenario does not answer',
    steps: [START, { id: 'go', title: 'Go', act: GO, shows: ['Elsewhere'] }]
  },
  {
    id: 'test/flow/leak',
    page: 'leak',
    title: 'A request to another origin',
    steps: [START, { id: 'go', title: 'Go', act: GO, shows: ['Leak failed'] }]
  },
  {
    id: 'test/flow/popup-leak',
    page: 'popup-leak',
    title: 'A window of the page that asks another origin',
    steps: [START, { id: 'go', title: 'Go', act: GO, shows: ['Elsewhere'] }]
  },
  {
    id: 'test/flow/gap',
    page: 'gap',
    title: 'An error once a step is captured, before a step with no action',
    steps: [START, { id: 'still', title: 'Still', shows: ['Start'] }]
  },
  {
    id: 'test/flow/gap-last',
    page: 'gap',
    title: 'An error once the last step is captured',
    steps: [START]
  },
  {
    id: 'test/flow/gap-host',
    page: 'gap-host',
    title: 'A host callback once the last step is captured',
    steps: [START]
  },
  {
    id: 'test/flow/gap-leave',
    page: 'gap-leave',
    title: 'Leaving the app once the last step is captured',
    steps: [START]
  },
  {
    id: 'test/flow/empty',
    page: 'empty',
    title: 'An answer with no body',
    answers: [{ path: '/api/empty', status: 204 }],
    steps: [START, { id: 'go', title: 'Go', act: GO, shows: ['Answered 204:'] }]
  },
  {
    id: 'test/flow/falsy',
    page: 'falsy',
    title: 'Answers of null, false and 0',
    answers: [
      { path: '/api/null', body: null },
      { path: '/api/false', body: false },
      { path: '/api/zero', body: 0 }
    ],
    steps: [START, { id: 'go', title: 'Go', act: GO, shows: ['Answered 200:null 200:false 200:0'] }]
  },
  {
    id: 'test/flow/unanswerable',
    page: 'unanswerable',
    title: 'An answer the browser cannot give',
    answers: [{ path: '/api/broken', status: 299 }],
    steps: [START, { id: 'go', title: 'Go', act: GO, shows: ['Answered failed'] }]
  },
  // A view and a flow whose first step write one file: the view's path is the flow's first step's.
  { id: 'test/flow/collide/01-start', page: 'plain', title: 'A view', view: true, steps: [START] },
  { id: 'test/flow/collide', page: 'plain', title: 'A flow', steps: [START] },
  {
    id: 'test/flow/closing-noisy',
    page: 'closing-noisy',
    title: 'An error as its page is closed, when its window is',
    steps: [START, { id: 'go', title: 'Go', act: GO, shows: ['Popup alive'] }]
  },
  {
    id: 'test/flow/closing-host',
    page: 'closing-host',
    title: 'A host callback as its page is closed, when its window is',
    steps: [START, { id: 'go', title: 'Go', act: GO, shows: ['Popup alive'] }]
  },
  {
    id: 'test/flow/noisy',
    page: 'noisy',
    title: 'A console error',
    steps: [START, { id: 'go', title: 'Go', act: GO, shows: ['Elsewhere'] }]
  },
  {
    id: 'test/flow/late',
    page: 'late',
    title: 'An error once the last step is captured',
    steps: [{ ...START, release: 'late' }]
  },
  {
    id: 'test/flow/noisy-effects',
    page: 'noisy-effects',
    title: 'An error as its effects are read',
    steps: [START],
    effects: {}
  },
  {
    id: 'test/flow/leaving-effects',
    page: 'leaving-effects',
    title: 'Leaving the app as its effects are read',
    steps: [START],
    effects: {}
  },
  {
    id: 'test/flow/leaving-release',
    page: 'leaving-release',
    title: 'Leaving the app as its last gate is released',
    steps: [{ ...START, release: 'leave' }]
  },
  {
    id: 'test/flow/two-regions',
    page: 'two-regions',
    title: 'A target in each of two shown regions',
    steps: [
      START,
      {
        id: 'buy',
        title: 'Buy',
        act: { click: { role: 'button', name: 'Buy', within: '[data-region]' } },
        shows: ['Bought']
      }
    ]
  },
  ...(['desktop', 'mobile'] as const).map((viewport) => ({
    id: `test/flow/surface-${viewport}`,
    page: 'surfaces',
    title: `The region a target is in, by viewport, on ${viewport}`,
    effects: { from: viewport === 'desktop' ? 'panel' : 'bar' },
    steps: [
      START,
      {
        id: 'buy',
        title: 'Buy',
        act: { click: { role: 'button', name: 'Buy', within: SURFACES } },
        shows: ['Bought']
      }
    ]
  })),
  {
    id: 'test/flow/surface-unnamed',
    page: 'surfaces',
    title: 'A region by viewport that leaves one out',
    steps: [
      START,
      {
        id: 'buy',
        title: 'Buy',
        act: {
          click: { role: 'button', name: 'Buy', within: { desktop: '[data-region="panel"]' } }
        },
        shows: ['Bought']
      }
    ]
  },
  ...(['picture', 'blank', 'sourceless'] as const).map((kind) => ({
    id: `test/flow/far-${kind}`,
    page: `far-${kind}`,
    title: `A ${kind} picture below the window, scrolled to`,
    steps: [
      { id: 'ready', title: 'The page', shows: ['Ready'] },
      { id: 'shown', title: 'Scrolled to', act: click('Show'), shows: ['Shown'] }
    ]
  })),
  {
    id: 'test/flow/wrong-effects',
    page: 'plain',
    title: 'Doing other than the flow says',
    effects: { clicked: 2 },
    steps: [START, { id: 'go', title: 'Go', act: GO, shows: ['Elsewhere'] }]
  }
]

function Mounted({ children, onMounted }: { children: ReactNode; onMounted: () => void }) {
  useLayoutEffect(onMounted, [onMounted])
  return children
}

const root = createRoot(document.getElementById('root')!)
// The flows as the runner reads them: without the page each one mounts.
window.captureFlows = () =>
  FLOWS.map(({ id, title, view, steps, answers, effects: expected }) => ({
    id,
    title,
    view,
    steps,
    answers,
    effects: expected
  }))
// With `?broken-list`, the page can't list its flows: a failure of the flows' list, not of any flow.
if (search.has('broken-list'))
  window.captureFlows = () => {
    throw new Error('The flows could not be listed')
  }
window.captureMount = (id) => {
  const flow = FLOWS.find((candidate) => candidate.id === id)
  if (!flow) return Promise.reject(new Error(`No capture flow ${id}`))
  return new Promise((resolve) =>
    root.render(<Mounted onMounted={() => resolve()}>{PAGES[flow.page]!()}</Mounted>)
  )
}
window.captureRelease = (name) => {
  gates.get(name)?.()
  gates.delete(name)
}
window.captureHandoffs = () => [...handoffs]
window.captureEffects = () => {
  onEffects?.()
  return effects
}
