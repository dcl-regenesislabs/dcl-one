// A capture flow: a page as a user walks it, one image per step. Shared by the page that mounts flows (C1's views,
// Sites' buy flows) and captures/runner.ts, which drives them; plain data both ways, so it imports nothing.

/** An accessible name: the exact text, whitespace collapsed, or a pattern the runner applies (the protocol takes text). */
export type CaptureName = string | { pattern: string; flags?: string }

/**
 * The region a target is looked up in: a CSS selector, every shown match of it, or one per viewport (by its name) where
 * the page puts the control somewhere else on each, as a phone's bar pinned to the bottom.
 */
export type CaptureScope = string | Readonly<Record<string, string>>

/** What the user does to reach a step, through real input. `within` scopes the target to a region. */
export type CaptureAction =
  | { click: { role: string; name: CaptureName; within?: CaptureScope } }
  | { type: { role: string; name: CaptureName; text: string; within?: CaptureScope } }
  | { press: 'Enter' | 'Escape' | 'Tab' | 'Space' }

export type CaptureStep = {
  /** Lowercase words joined by hyphens; the image is `<NN>-<id>`. */
  id: string
  title: string
  /** None for the page as it opens, and for a step the page reaches on its own. */
  act?: CaptureAction
  /** Texts that prove the page is at this step, read in `within` when given. */
  shows: readonly string[]
  /** The region `shows` is read in (a CSS selector; its last visible match), so text behind a dialog proves nothing. */
  within?: string
  /**
   * A control the step leaves checked, found as an action's target is (the one match in every shown region of its scope):
   * a change only a control's state shows, as a picked payment row, which the texts of `shows` cannot prove.
   */
  checked?: { role: string; name: CaptureName; within?: CaptureScope }
  /** A gate the page holds a response at (a wallet's prompt, a relay's answer): opened once this step is captured. */
  release?: string
  /**
   * Where this step's action leaves the app: `<origin><path>` of a page it opens or goes to, or `host:<callback>` of a
   * host callback it calls. Only the last step has one, and its image is the app as it hands off.
   */
  handoff?: string
}

/**
 * A same-origin request the flow's page makes that the scenario answers (an endpoint the app reads directly), as JSON.
 * With no body, the answer is empty (a 204's); null, false and 0 are bodies of their own.
 */
export type CaptureAnswer = { path: string; status?: number; body?: unknown }

export type CaptureFlowInfo = {
  /** `<area>/<flow>/<variant>`. */
  id: string
  title: string
  /** A one-step view of C1: its image keeps the view's path, `<viewport>/<id>`. */
  view?: boolean
  steps: readonly CaptureStep[]
  answers?: readonly CaptureAnswer[]
  /** What the flow must have done once its last step is captured, as the page's `captureEffects()` reports it. */
  effects?: unknown
}

declare global {
  interface Window {
    /** Every flow the page can mount, in order. */
    captureFlows(): CaptureFlowInfo[]
    /** Mounts the flow `id` on this (fresh) page; resolves once it is committed. Rejects for an unknown id. */
    captureMount(id: string): Promise<void>
    /** Opens a gate a step named in `release`. */
    captureRelease?(gate: string): void
    /** The host callbacks the mounted flow called, as `host:<callback>` and `<origin><path>` for an external URL. */
    captureHandoffs?(): string[]
    /** What the mounted flow did (sends, relays, receipts), compared with the flow's `effects`. */
    captureEffects?(): unknown
  }
}

const WORDS = /^[a-z0-9]+(?:-[a-z0-9]+)*$/

/** Throws when a flow is malformed: steps are named, one gate is released once, and only the last step hands off. */
export function checkFlow(flow: CaptureFlowInfo): void {
  const where = `Capture flow ${flow.id}`
  if (!flow.steps.length) throw new Error(`${where} has no steps`)
  if (flow.view && flow.steps.length !== 1)
    throw new Error(`${where} is a view with more than one step`)
  if (flow.steps[0]!.act)
    throw new Error(`${where} starts with an action: its first step is the page as it opens`)
  const ids = new Set<string>()
  for (const [index, step] of flow.steps.entries()) {
    if (!WORDS.test(step.id))
      throw new Error(`${where}: step ${JSON.stringify(step.id)} is not lowercase words`)
    if (ids.has(step.id)) throw new Error(`${where}: step ${step.id} is used twice`)
    ids.add(step.id)
    if (step.handoff && index !== flow.steps.length - 1)
      throw new Error(`${where}: step ${step.id} hands off, so it must be the last`)
    if (step.handoff && !step.act)
      throw new Error(`${where}: step ${step.id} hands off without an action`)
  }
}

/** The scope an action's target is looked up in on `viewport`; throws when a scope by viewport names none for it. */
export function scopeOn(scope: CaptureScope | undefined, viewport: string): string | undefined {
  if (scope === undefined || typeof scope === 'string') return scope
  const selector = scope[viewport]
  if (!selector) throw new Error(`names no scope for ${viewport}`)
  return selector
}

/** Throws when an action or checked control of `flow` names its scope by viewport and leaves out one of `viewports`. */
export function checkScopes(flow: CaptureFlowInfo, viewports: readonly string[]): void {
  for (const step of flow.steps) {
    const target =
      step.act &&
      ('click' in step.act ? step.act.click : 'type' in step.act ? step.act.type : undefined)
    for (const viewport of viewports)
      try {
        scopeOn(target?.within, viewport)
        scopeOn(step.checked?.within, viewport)
      } catch (error) {
        throw new Error(
          `Capture flow ${flow.id}: step ${step.id} ${error instanceof Error ? error.message : String(error)}`,
          { cause: error }
        )
      }
  }
}

/** Whether `name` (an accessible name) is `expected`. */
export function nameMatches(name: string, expected: CaptureName): boolean {
  const normal = name.replace(/\s+/g, ' ').trim()
  return typeof expected === 'string'
    ? normal === expected.replace(/\s+/g, ' ').trim()
    : new RegExp(expected.pattern, expected.flags).test(normal)
}

/** How a step's target reads in a failure: `button "Buy now"`, `button /^Buy/i`. */
export function describeTarget(role: string, name: CaptureName): string {
  return typeof name === 'string'
    ? `${role} ${JSON.stringify(name)}`
    : `${role} /${name.pattern}/${name.flags ?? ''}`
}

/** The stable part of a URL a flow hands off to: its origin and path, without the query or fragment that carry tokens. */
export function handoffOf(url: string): string {
  const parsed = new URL(url)
  return `${parsed.origin}${parsed.pathname}`
}
