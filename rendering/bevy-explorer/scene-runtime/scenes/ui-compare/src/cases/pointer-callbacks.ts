// Every kind of callback `pointerEventsSystem` takes, on entities of their own, with a button
// named and with the default (any). Nothing here changes after the first tick: what happens is
// the engine's to say, a result at a time (`tests/input.rs`).
//
// 512 a: down and up, the pointer button
// 513 b: down and up, any button
// 514 c: click, the primary button
// 515 d: click, any button
// 516 e: hover enter and leave, any button
// 517 f: hover enter and leave, the pointer button
// 518 g: the proximity four, and a cursor down beside the proximity down
// 519 h: every cursor callback at once, any button
// 520 i: down, by the older signature, the secondary button
// 521 j: nothing registered
import { InputAction, pointerEventsSystem } from '@dcl/sdk/ecs'
import { entities, hears } from '../input'

export function pointerCallbacks() {
  const [a, b, c, d, e, f, g, h, i] = entities(10)
  // `onClick` is internal to the SDK, and still what its own older scenes call
  const clicks = pointerEventsSystem as unknown as Pick<typeof pointerEventsSystem, 'onPointerDown'> & {
    onClick: (typeof pointerEventsSystem)['onPointerDown']
  }

  pointerEventsSystem.onPointerDown(
    { entity: a, opts: { button: InputAction.IA_POINTER, hoverText: 'a' } },
    hears('down', a)
  )
  pointerEventsSystem.onPointerUp({ entity: a, opts: { button: InputAction.IA_POINTER } }, hears('up', a))

  pointerEventsSystem.onPointerDown({ entity: b }, hears('down', b))
  pointerEventsSystem.onPointerUp({ entity: b }, hears('up', b))

  clicks.onClick({ entity: c, opts: { button: InputAction.IA_PRIMARY } }, hears('click', c))
  clicks.onClick({ entity: d }, hears('click', d))

  pointerEventsSystem.onPointerHoverEnter({ entity: e }, hears('enter', e))
  pointerEventsSystem.onPointerHoverLeave({ entity: e }, hears('leave', e))

  pointerEventsSystem.onPointerHoverEnter({ entity: f, opts: { button: InputAction.IA_POINTER } }, hears('enter', f))
  pointerEventsSystem.onPointerHoverLeave({ entity: f, opts: { button: InputAction.IA_POINTER } }, hears('leave', f))

  pointerEventsSystem.onProximityDown({ entity: g, opts: { button: InputAction.IA_PRIMARY } }, hears('near down', g))
  pointerEventsSystem.onProximityUp({ entity: g, opts: { button: InputAction.IA_PRIMARY } }, hears('near up', g))
  pointerEventsSystem.onProximityEnter({ entity: g }, hears('near enter', g))
  pointerEventsSystem.onProximityLeave({ entity: g }, hears('near leave', g))
  pointerEventsSystem.onPointerDown({ entity: g, opts: { button: InputAction.IA_PRIMARY } }, hears('down', g))

  clicks.onClick({ entity: h }, hears('click', h))
  pointerEventsSystem.onPointerHoverLeave({ entity: h }, hears('leave', h))
  pointerEventsSystem.onPointerUp({ entity: h }, hears('up', h))
  pointerEventsSystem.onPointerHoverEnter({ entity: h }, hears('enter', h))
  pointerEventsSystem.onPointerDown({ entity: h }, hears('down', h))

  pointerEventsSystem.onPointerDown(i, hears('down', i), { button: InputAction.IA_SECONDARY, maxDistance: 4 })
}
