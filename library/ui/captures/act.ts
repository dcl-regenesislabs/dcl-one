// A step's action, done as a user does it: the target found by its role and accessible name in the accessibility tree,
// the one match in every shown region of its scope, scrolled into view, checked to be the one thing there that takes
// the input, then pressed, tapped or typed into through the browser's input pipeline, so hover, press, focus and pointer
// handlers behave as for a person.
import type { CaptureAction, CaptureName, CaptureStep } from './flow'
import { describeTarget, nameMatches, scopeOn } from './flow'

type Session = { send: (method: string, params?: Record<string, unknown>) => Promise<unknown> }
type AXNode = {
  ignored: boolean
  role?: { value: string }
  name?: { value: string }
  properties?: { name: string; value: { value: unknown } }[]
  backendDOMNodeId?: number
}
type Point = { x: number; y: number }

const POLL = 100

/**
 * The protocol's answers for a node the page replaced or took out while it was looked up (a re-render between two of the
 * lookup's calls): the lookup starts over. Any other failure is the page's, or the browser's, and is not retried.
 */
const REPLACED =
  /no node with given id|no node found for given backend id|could not find node with given id|node is detached|node with given id does not belong to the document/i

function replacedNode(error: unknown): boolean {
  const cdp = (error as { cdp?: { message?: unknown } } | null)?.cdp?.message
  return REPLACED.test(
    typeof cdp === 'string' ? cdp : error instanceof Error ? error.message : String(error)
  )
}

/** Why the target is not ready for input yet, or where to give it. */
type Found = { point: Point; objectId: string } | { not: string }

/** The one node of `role` named `name` in every shown region of `within`, or why there is not one. */
async function match(
  session: Session,
  role: string,
  name: CaptureName,
  within: string | undefined
): Promise<{ node: AXNode } | { not: string }> {
  const { root } = (await session.send('DOM.getDocument', { depth: 0 })) as {
    root: { nodeId: number }
  }
  let scopes = [root.nodeId]
  if (within) {
    const { nodeIds } = (await session.send('DOM.querySelectorAll', {
      nodeId: root.nodeId,
      selector: within
    })) as { nodeIds: number[] }
    scopes = []
    for (const nodeId of nodeIds)
      if (
        await session.send('DOM.getBoxModel', { nodeId }).then(
          () => true,
          () => false
        )
      )
        scopes.push(nodeId)
    if (!scopes.length) return { not: `has no ${within} shown` }
  }
  // Every shown region is looked in, and one target in all of them is required: with two (a pinned bar and the panel it
  // stands for), nothing is pressed until the flow names which, by viewport. A region inside another is the same targets.
  const matches = new Map<number, AXNode>()
  for (const scope of scopes) {
    const { nodes } = (await session.send('Accessibility.queryAXTree', {
      nodeId: scope,
      role
    })) as {
      nodes: AXNode[]
    }
    for (const node of nodes)
      if (!node.ignored && node.backendDOMNodeId && nameMatches(node.name?.value ?? '', name))
        matches.set(node.backendDOMNodeId, node)
  }
  if (!matches.size) return { not: 'is missing' }
  if (matches.size > 1) return { not: `matches ${matches.size} elements` }
  return { node: [...matches.values()][0]! }
}

/** Where the one node of `role` named `name` in `within` takes input, or why it does not yet. */
async function find(
  session: Session,
  role: string,
  name: CaptureName,
  within: string | undefined
): Promise<Found> {
  const matched = await match(session, role, name, within)
  if ('not' in matched) return matched
  const { node } = matched
  if (
    node.properties?.some(
      (property) => property.name === 'disabled' && property.value.value === true
    )
  )
    return { not: 'is disabled' }
  const backendNodeId = node.backendDOMNodeId!
  await session.send('DOM.scrollIntoViewIfNeeded', { backendNodeId })
  const box = (await session.send('DOM.getBoxModel', { backendNodeId }).catch(() => null)) as {
    model: { border: number[] }
  } | null
  if (!box) return { not: 'is not shown' }
  const quad = box.model.border
  const point = { x: (quad[0]! + quad[4]!) / 2, y: (quad[1]! + quad[5]!) / 2 }
  const {
    object: { objectId }
  } = (await session.send('DOM.resolveNode', { backendNodeId })) as { object: { objectId: string } }
  // What the input would land on at that point: the target, or something drawn over it.
  const { result } = (await session.send('Runtime.callFunctionOn', {
    objectId,
    functionDeclaration: `function (x, y) {
      const hit = document.elementFromPoint(x, y)
      if (hit && (hit === this || this.contains(hit))) return null
      return hit ? hit.tagName.toLowerCase() + (hit.id ? '#' + hit.id : '') + (hit.getAttribute('data-testid') ? '[data-testid=' + hit.getAttribute('data-testid') + ']' : '') : 'nothing'
    }`,
    arguments: [{ value: point.x }, { value: point.y }],
    returnByValue: true
  })) as { result: { value: string | null } }
  if (result.value) return { not: `is covered by ${result.value}` }
  return { point, objectId }
}

/**
 * Finds the target, retrying while the page settles (a node replaced as it was looked up too), until `timeout` ms pass;
 * then names what is wrong with it. Only the lookup is retried: no input is sent until it is found.
 */
async function target(
  session: Session,
  role: string,
  name: CaptureName,
  within: string | undefined,
  timeout: number
): Promise<{ point: Point; objectId: string }> {
  const end = Date.now() + timeout
  for (;;) {
    const found = await find(session, role, name, within).catch((error: unknown): Found => {
      if (replacedNode(error)) return { not: 'was replaced while it was looked up' }
      throw error
    })
    if ('point' in found) return found
    if (Date.now() >= end)
      throw new Error(`${describeTarget(role, name)}${within ? ` in ${within}` : ''} ${found.not}`)
    await new Promise((resolve) => setTimeout(resolve, POLL))
  }
}

type CheckedControl = NonNullable<CaptureStep['checked']>

/** Why the one node `control` names in `within` is not checked now, or null when it is (as aria-checked or a checkbox's own). */
async function uncheckedNow(
  session: Session,
  control: CheckedControl,
  within: string | undefined
): Promise<string | null> {
  const matched = await match(session, control.role, control.name, within).catch(
    (error: unknown): { not: string } => {
      if (replacedNode(error)) return { not: 'was replaced while it was looked up' }
      throw error
    }
  )
  if ('not' in matched) return matched.not
  const state = matched.node.properties?.find((property) => property.name === 'checked')?.value
    .value
  if (String(state) === 'true') return null
  return state === 'mixed' ? 'is partly checked' : 'is not checked'
}

const describeControl = (control: CheckedControl, within: string | undefined) =>
  `${describeTarget(control.role, control.name)}${within ? ` in ${within}` : ''}`

/**
 * Waits, while the page settles, until the one node of `control`'s role and name in its scope is checked; then, once
 * `timeout` ms pass, names what is wrong with it.
 */
export async function whenChecked(
  session: Session,
  control: CheckedControl,
  { timeout, viewport }: { timeout: number; viewport: string }
): Promise<void> {
  const within = scopeOn(control.within, viewport)
  const end = Date.now() + timeout
  for (;;) {
    const unchecked = await uncheckedNow(session, control, within)
    if (unchecked === null) return
    if (Date.now() >= end) throw new Error(`${describeControl(control, within)} ${unchecked}`)
    await new Promise((resolve) => setTimeout(resolve, POLL))
  }
}

/**
 * Reads `control` once more, as the settled frame is about to be taken: settling (a late picture, an animation's end) may
 * have unchecked it since `whenChecked` saw it checked. Null when it still is, or what is wrong with it, named.
 */
export async function stillChecked(
  session: Session,
  control: CheckedControl,
  { viewport }: { viewport: string }
): Promise<string | null> {
  const within = scopeOn(control.within, viewport)
  const unchecked = await uncheckedNow(session, control, within)
  return unchecked === null
    ? null
    : `${describeControl(control, within)} ${unchecked} once the page settled`
}

/** How long a tapped control may stay drawn pressed after the touch ends, and how often that is looked at. */
const RELEASE_TIMEOUT = 2_000
const RELEASE_POLL = 20

/**
 * Waits until nothing is drawn pressed (`:active`). After a tap the browser keeps the tapped control pressed for a moment
 * (its minimum active interval), so an image taken in it draws the control pressed and one taken after it does not. It
 * is waited out, with no other input: no move, no second touch, nothing that could press or hover another control.
 */
async function released(session: Session, tapped: string): Promise<void> {
  const end = Date.now() + RELEASE_TIMEOUT
  for (;;) {
    const { result } = (await session.send('Runtime.evaluate', {
      expression: `document.querySelector(':active') === null`,
      returnByValue: true
    })) as { result?: { value?: unknown } }
    if (result?.value === true) return
    if (Date.now() >= end)
      throw new Error(
        `${tapped} stayed drawn pressed (:active) ${RELEASE_TIMEOUT} ms after the tap`
      )
    await new Promise((resolve) => setTimeout(resolve, RELEASE_POLL))
  }
}

async function press(session: Session, point: Point, touch: boolean, tapped: string) {
  if (touch) {
    await session.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [point] })
    await session.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
    await released(session, tapped)
    return
  }
  await session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', ...point })
  for (const type of ['mousePressed', 'mouseReleased'])
    await session.send('Input.dispatchMouseEvent', {
      type,
      ...point,
      button: 'left',
      clickCount: 1
    })
}

const KEYS = {
  Enter: { key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13, text: '\r' },
  Escape: { key: 'Escape', code: 'Escape', windowsVirtualKeyCode: 27 },
  Tab: { key: 'Tab', code: 'Tab', windowsVirtualKeyCode: 9 },
  Space: { key: ' ', code: 'Space', windowsVirtualKeyCode: 32, text: ' ' }
} as const

/**
 * Does `action` once, on `viewport` (its name, for a scope by viewport). The target is looked up again until `timeout`
 * ms pass, but the input is sent once: a purchase is never pressed twice. `touch` taps instead of clicking, as on a phone.
 */
export async function act(
  session: Session,
  action: CaptureAction,
  { touch, timeout, viewport }: { touch: boolean; timeout: number; viewport: string }
): Promise<void> {
  if ('press' in action) {
    const key = KEYS[action.press]
    await session.send('Input.dispatchKeyEvent', { type: 'keyDown', ...key })
    await session.send('Input.dispatchKeyEvent', { type: 'keyUp', ...key, text: undefined })
    return
  }
  if ('click' in action) {
    const { role, name, within } = action.click
    const { point } = await target(session, role, name, scopeOn(within, viewport), timeout)
    await press(session, point, touch, describeTarget(role, name))
    return
  }
  const { role, name, within, text } = action.type
  const { point, objectId } = await target(session, role, name, scopeOn(within, viewport), timeout)
  await press(session, point, touch, describeTarget(role, name))
  const { result } = (await session.send('Runtime.callFunctionOn', {
    objectId,
    functionDeclaration:
      'function () { return this === document.activeElement || this.contains(document.activeElement) }',
    returnByValue: true
  })) as { result: { value: boolean } }
  if (!result.value)
    throw new Error(`${describeTarget(role, name)} did not take the focus to type in`)
  await session.send('Input.insertText', { text })
}
