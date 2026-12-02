import { createContext, useContext, useEffect, useMemo, useRef, useState } from 'react'
import type { ComponentType, PointerEvent, ReactNode } from 'react'
import { Button } from '../../../components/Button/Button'
import { Tooltip } from '../../../components/Tooltip/Tooltip'

import type {
  FlowEdge,
  FlowNode,
  FlowSection,
  FlowStats,
  Track
} from '../../../../web-core/flow-map'
import styles from './FlowMapPage.module.css'

export type LinkComponentProps = {
  to: string
  className?: string
  title?: string
  'aria-label'?: string
  children?: ReactNode
  onMouseEnter?: () => void
  onMouseLeave?: () => void
  onFocus?: () => void
  onBlur?: () => void
}

const LinkCtx = createContext<ComponentType<LinkComponentProps> | undefined>(undefined)

const ChainCtx = createContext<{
  active: string | null
  setActive: (c: string | null) => void
}>({ active: null, setActive: () => {} })

function useChain(chains: string[], demo?: boolean) {
  const { active, setActive } = useContext(ChainCtx)
  const primary = chains[0] ?? null
  const lit = !demo && active !== null && chains.includes(active)
  const handlers =
    !demo && primary
      ? {
          onMouseEnter: () => setActive(primary),
          onMouseLeave: () => setActive(null),
          onFocus: () => setActive(primary),
          onBlur: () => setActive(null)
        }
      : {}
  return { lit, handlers }
}

const cx = (...names: (string | false | undefined)[]) => names.filter(Boolean).join(' ')
const itemClass = (lit: boolean, ...names: (string | false | undefined)[]) =>
  cx(styles.item, ...names, lit && styles.lit)

const EDGE_CLASS: Record<FlowEdge['kind'], string | undefined> = {
  click: styles.edgeClick,
  load: styles.edgeLoad,
  auto: styles.edgeAuto,
  reversible: styles.edgeReversible,
  step: styles.edgeStep
}
const NODE_CLASS: Record<FlowNode['kind'], string | undefined> = {
  route: styles.nodeRoute,
  state: styles.nodeState,
  modal: styles.nodeModal,
  outcome: styles.nodeOutcome,
  chip: styles.nodeChip,
  external: styles.nodeExternal,
  jump: styles.nodeJump,
  end: styles.nodeEnd,
  sep: undefined
}

export function Hourglass({ className }: { className?: string }) {
  return (
    <svg
      className={className}
      viewBox="0 0 10 12"
      width="9"
      height="11"
      aria-hidden="true"
      focusable="false"
    >
      <path
        d="M1 1h8M1 11h8M2 1c0 3 2.4 3.6 3 5-.6 1.4-3 2-3 5M8 1c0 3-2.4 3.6-3 5 .6 1.4 3 2 3 5"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.2"
        strokeLinecap="round"
      />
    </svg>
  )
}

const Arrow = () => <i className={styles.arrow} aria-hidden="true" />
const Seg = ({ dash, long }: { dash?: boolean; long?: boolean }) => (
  <i
    className={cx(styles.seg, dash && styles.segDash, long && styles.segLong)}
    aria-hidden="true"
  />
)

function edgeAria(e: FlowEdge): string {
  switch (e.kind) {
    case 'click':
      return `Click: ${e.label}`
    case 'load':
      return e.label
        ? `Click: ${e.label} \u{2014} then a load over 100 milliseconds: ${e.work ?? 'loading'}`
        : `Load over 100 milliseconds: ${e.work ?? 'loading'}`
    case 'auto':
      return `Condition: ${e.label}`
    case 'reversible':
      return `Reversible click pair: ${e.label}`
    case 'step':
      return 'Next step (one click)'
  }
}

function EdgeView({ edge, chains, demo }: { edge: FlowEdge; chains: string[]; demo?: boolean }) {
  const { lit, handlers } = useChain(chains, demo)
  const kind = edge.kind

  return (
    <span
      className={itemClass(lit, styles.edge, EDGE_CLASS[kind])}
      tabIndex={demo ? -1 : 0}
      aria-label={demo ? undefined : edgeAria(edge)}
      aria-hidden={demo || undefined}
      {...handlers}
    >
      {edge.label &&
        (kind === 'auto' ? (
          <span className={styles.cond}>{edge.label}</span>
        ) : kind === 'reversible' ? (
          <span className={cx(styles.key, styles.keyReversible)}>{edge.label}</span>
        ) : (
          <span className={styles.key}>{edge.label}</span>
        ))}
      <span className={styles.wire} aria-hidden="true">
        {kind === 'reversible' && <i className={cx(styles.arrow, styles.arrowBack)} />}
        {kind === 'load' ? (
          <>
            <Seg dash />
            <span className={styles.hourglass}>
              <Hourglass />
            </span>
            <Seg dash />
          </>
        ) : (
          <Seg long={kind !== 'step'} />
        )}
        <Arrow />
      </span>
      {kind === 'load' && edge.work && <span className={styles.copy}>{edge.work}</span>}
    </span>
  )
}

const KIND_NAME: Record<FlowNode['kind'], string> = {
  route: 'Route',
  state: 'Machine state',
  modal: 'Modal',
  outcome: 'Outcome',
  chip: 'Affordance',
  external: 'External tab',
  jump: 'Jump to',
  end: 'Terminus',
  sep: ''
}

function NodeView({ node, chains, demo }: { node: FlowNode; chains: string[]; demo?: boolean }) {
  const { lit, handlers } = useChain(chains, demo)
  const LinkComponent = useContext(LinkCtx)

  if (node.kind === 'sep') {
    return (
      <span className={cx(styles.item, styles.sepDot)} aria-hidden="true">
        &#xB7;
      </span>
    )
  }
  if (node.kind === 'end') {
    return (
      <span
        className={itemClass(lit, styles.node, styles.nodeEnd)}
        aria-label="outcome as in product"
        title="outcome as in product"
        {...handlers}
      />
    )
  }

  const aria = `${KIND_NAME[node.kind]}: ${node.label}${
    node.href && node.kind !== 'jump' ? ` \u{2014} opens ${node.href}` : ''
  }`
  const cls = itemClass(lit, styles.node, NODE_CLASS[node.kind])
  const body = (
    <>
      <span className={styles.label}>
        {node.busy && (
          <span className={cx(styles.hourglass, styles.hourglassIn)} aria-hidden="true">
            <Hourglass />
          </span>
        )}
        {node.label}
        {node.kind === 'external' && (
          <span className={styles.ext} aria-hidden="true">
            {' '}
            &#x2197;
          </span>
        )}
        {node.kind === 'jump' && (
          <span className={styles.ext} aria-hidden="true">
            {' '}
            &#xBB;
          </span>
        )}
      </span>
      {node.sub && <span className={styles.sub}>{node.sub}</span>}
    </>
  )

  if (node.href && node.href.startsWith('#')) {
    return (
      <a className={cls} href={node.href} aria-label={aria} title={node.title} {...handlers}>
        {body}
      </a>
    )
  }
  if (node.href) {
    if (LinkComponent && !node.plain) {
      return (
        <LinkComponent
          className={cls}
          to={node.href}
          aria-label={aria}
          title={node.title ?? node.href}
          {...handlers}
        >
          {body}
        </LinkComponent>
      )
    }
    return (
      <a
        className={cls}
        href={node.href}
        aria-label={aria}
        title={node.title ?? node.href}
        {...handlers}
      >
        {body}
      </a>
    )
  }
  return (
    <span
      className={cls}
      tabIndex={demo ? -1 : 0}
      aria-label={demo ? undefined : aria}
      aria-hidden={demo || undefined}
      title={node.title}
      {...handlers}
    >
      {body}
    </span>
  )
}

function TrackView({ track, depth = 0 }: { track: Track; depth?: number }) {
  return (
    <div className={cx(styles.trackRow, depth > 0 && styles.branch)}>
      <div className={styles.track}>
        {track.items.map((it, i) => {
          const chains = [...(it.chains ?? []), ...(track.chain ? [track.chain] : [])]
          const el =
            it.t === 'node' ? (
              <NodeView key={i} node={it} chains={chains} />
            ) : (
              <EdgeView key={i} edge={it} chains={chains} />
            )
          if (track.chips && i > 0) {
            return (
              <span key={i} className={styles.chipCell}>
                <span className={styles.sepDot} aria-hidden="true">
                  &#xB7;
                </span>
                {el}
              </span>
            )
          }
          return el
        })}
        {track.note && <span className={styles.note}>&#x2014; {track.note}</span>}
      </div>
      {track.branches && track.branches.length > 0 && (
        <div className={styles.branches}>
          {track.branches.map((b, i) => (
            <TrackView key={i} track={b} depth={depth + 1} />
          ))}
        </div>
      )}
    </div>
  )
}

function SectionView({
  section,
  machineTitle,
  openTip,
  onTipChange
}: {
  section: FlowSection
  machineTitle?: (m: string) => string
  openTip: string | null
  onTipChange: (id: string, open: boolean) => void
}) {
  return (
    <section className={styles.section} id={section.id} aria-labelledby={`${section.id}-h`}>
      <span className={styles.ghostNum} aria-hidden="true">
        {section.num}
      </span>
      <header className={styles.secHead}>
        <span className={styles.secNum}>{section.num}</span>
        <h2 id={`${section.id}-h`} className={styles.secTitle}>
          {section.title}
        </h2>
        {section.machines && (
          <span className={styles.machines}>
            {section.machines.map((m) => {
              const id = `${section.id}/${m}`
              return (
                <Tooltip
                  key={m}
                  open={openTip === id}
                  onOpenChange={(open) => onTipChange(id, open)}
                  content={
                    <code className={styles.machineTip}>{machineTitle ? machineTitle(m) : m}</code>
                  }
                  side="bottom"
                  portal
                  keepInViewport
                  maxWidth={420}
                >
                  <code className={styles.machine} tabIndex={0} data-machine-tip={id}>
                    {m}
                  </code>
                </Tooltip>
              )
            })}
          </span>
        )}
      </header>
      <p className={styles.blurb}>{section.blurb}</p>
      <div className={styles.tracks}>
        {section.tracks.map((t, i) => (
          <TrackView key={i} track={t} />
        ))}
      </div>
    </section>
  )
}

function Legend() {
  return (
    <div className={styles.legend} aria-label="Legend">
      <div className={styles.legendItem}>
        <EdgeView edge={{ t: 'edge', kind: 'click', label: 'click' }} chains={[]} demo />
        <span className={styles.legendText}>one user click</span>
      </div>
      <div className={styles.legendItem}>
        <EdgeView
          edge={{
            t: 'edge',
            kind: 'load',
            label: 'click',
            work: '\u{201C}Loading\u{2026}\u{201D}'
          }}
          chains={[]}
          demo
        />
        <span className={styles.legendText}>
          click, then <em>&gt;100&thinsp;ms</em> of invoked work &#x2014; the spinner copy shown
          in-product
        </span>
      </div>
      <div className={styles.legendItem}>
        <EdgeView edge={{ t: 'edge', kind: 'auto', label: 'condition' }} chains={[]} demo />
        <span className={styles.legendText}>automatic &#x2014; no click</span>
      </div>
      <div className={styles.legendItem}>
        <EdgeView edge={{ t: 'edge', kind: 'reversible', label: 'toggle' }} chains={[]} demo />
        <span className={styles.legendText}>reversible pair</span>
      </div>
      <div className={styles.legendItem}>
        <NodeView node={{ t: 'node', kind: 'route', label: '/route' }} chains={[]} demo />
        <span className={styles.legendText}>route &#x2014; click to open it</span>
      </div>
      <div className={styles.legendItem}>
        <NodeView node={{ t: 'node', kind: 'state', label: 'STATE' }} chains={[]} demo />
        <span className={styles.legendText}>machine state</span>
      </div>
      <div className={styles.legendItem}>
        <NodeView node={{ t: 'node', kind: 'modal', label: 'MODAL' }} chains={[]} demo />
        <span className={styles.legendText}>overlay</span>
      </div>
      <div className={styles.legendItem}>
        <NodeView node={{ t: 'node', kind: 'external', label: 'external' }} chains={[]} demo />
        <span className={styles.legendText}>external tab</span>
      </div>
    </div>
  )
}

function AsciiDetails({ source, label }: { source: string; label: string }) {
  const [copied, setCopied] = useState(false)
  const copy = () => {
    if (typeof navigator !== 'undefined' && navigator.clipboard) {
      navigator.clipboard.writeText(source).then(
        () => {
          setCopied(true)
          setTimeout(() => setCopied(false), 1600)
        },
        () => {}
      )
    }
  }
  return (
    <details className={styles.ascii}>
      <summary>View as text &#x2014; the ascii original, for copy-paste</summary>
      <div className={styles.asciiBody}>
        <Button variant="secondary" size="sm" className={styles.copyButton} onClick={copy}>
          {copied ? 'Copied \u{2713}' : 'Copy'}
        </Button>
        <pre tabIndex={0} aria-label={label}>
          {source}
        </pre>
      </div>
    </details>
  )
}

/** Marks the edges of a sideways scroller that have more content beyond them, for the stylesheet to fade. */
function useEdgeFades() {
  const ref = useRef<HTMLDivElement>(null)
  useEffect(() => {
    const el = ref.current
    if (!el) return
    const update = () => {
      const hidden = el.scrollWidth - el.clientWidth
      el.toggleAttribute('data-fade-start', el.scrollLeft > 1)
      el.toggleAttribute('data-fade-end', hidden - el.scrollLeft > 1)
    }
    update()
    el.addEventListener('scroll', update, { passive: true })
    const observer = typeof ResizeObserver === 'function' ? new ResizeObserver(update) : null
    observer?.observe(el)
    return () => {
      el.removeEventListener('scroll', update)
      observer?.disconnect()
    }
  }, [])
  return ref
}

function SectionNav({ sections }: { sections: FlowSection[] }) {
  const scroller = useEdgeFades()
  return (
    <nav className={styles.toc} aria-label="Flow families">
      <div className={styles.tocColumn}>
        <div className={styles.tocScroll} ref={scroller}>
          {sections.map((s) => (
            <Button key={s.id} variant="text" size="sm" href={`#${s.id}`}>
              <span className={styles.tocNum}>{s.num}</span> {s.title}
            </Button>
          ))}
        </div>
      </div>
    </nav>
  )
}

type FlowMapCopy = {
  backHref: string
  backLabel: string
  crumb: string
  lede: ReactNode
  machineTitle?: (m: string) => string
  asciiLabel: string
  honesty: ReactNode
}

type FlowMapPageProps = {
  LinkComponent?: ComponentType<LinkComponentProps>
  sections: FlowSection[]
  stats: FlowStats
  ascii: string
  copy: FlowMapCopy
}

export default function FlowMapPage({
  LinkComponent = undefined,
  sections,
  stats,
  ascii,
  copy
}: FlowMapPageProps) {
  const [active, setActive] = useState<string | null>(null)
  const [openTip, setOpenTip] = useState<string | null>(null)
  const keyboardChip = useRef<HTMLElement | null>(null)
  const onTipChange = (id: string, open: boolean) => {
    if (open) setOpenTip(id)
    else {
      if (keyboardChip.current?.dataset.machineTip === id) keyboardChip.current = null
      setOpenTip((current) => (current === id ? null : current))
    }
  }
  function restoreFocusedTip(event: PointerEvent<HTMLElement>) {
    const chip = event.target
    if (!(chip instanceof HTMLElement) || !chip.dataset.machineTip) return
    const focused = keyboardChip.current
    if (!focused || focused !== document.activeElement) return
    const restore = focused.dataset.machineTip
    const leaving = chip.dataset.machineTip
    if (restore && restore !== leaving)
      setOpenTip((current) => (current === leaving ? restore : current))
  }
  const ctx = useMemo(() => ({ active, setActive }), [active])

  return (
    <LinkCtx.Provider value={LinkComponent}>
      <ChainCtx.Provider value={ctx}>
        <div className={cx(styles.root, active !== null && styles.dim)}>
          <div className={styles.dots} aria-hidden="true" />

          <header className={styles.hero}>
            <div className={styles.heroTop}>
              <Button variant="outline" size="sm" href={copy.backHref}>
                {copy.backLabel}
              </Button>
              <span className={styles.crumb}>{copy.crumb}</span>
            </div>

            <p className={styles.eyebrow}>Decentraland &#xB7; interaction topology</p>
            <h1 className={styles.title}>
              Every <span className={styles.titleClick}>click</span>. Every{' '}
              <span className={styles.titleWait}>
                <Hourglass className={styles.titleHourglass} /> wait
              </span>
              . One map.
            </h1>
            <p className={styles.lede}>{copy.lede}</p>

            <dl className={styles.stats}>
              <div>
                <dd>{stats.routes}</dd>
                <dt>route nodes</dt>
              </div>
              <div>
                <dd>{stats.states}</dd>
                <dt>machine states</dt>
              </div>
              <div>
                <dd>{stats.clicks}</dd>
                <dt>click edges</dt>
              </div>
              <div>
                <dd className={styles.statLoad}>{stats.loads}</dd>
                <dt>
                  <Hourglass className={styles.inlineHourglass} /> loads &gt;100 ms
                </dt>
              </div>
            </dl>

            <Legend />
          </header>

          <SectionNav sections={sections} />

          <main
            className={styles.map}
            onFocus={(event) => {
              keyboardChip.current = event.target.matches(':focus-visible') ? event.target : null
            }}
            onKeyDown={(event) => {
              if (event.key === 'Escape') keyboardChip.current = null
            }}
            onPointerOut={restoreFocusedTip}
          >
            {sections.map((s) => (
              <SectionView
                key={s.id}
                section={s}
                machineTitle={copy.machineTitle}
                openTip={openTip}
                onTipChange={onTipChange}
              />
            ))}
          </main>

          <footer className={styles.foot}>
            <AsciiDetails source={ascii} label={copy.asciiLabel} />
            <p className={styles.honesty}>{copy.honesty}</p>
          </footer>
        </div>
      </ChainCtx.Provider>
    </LinkCtx.Provider>
  )
}
