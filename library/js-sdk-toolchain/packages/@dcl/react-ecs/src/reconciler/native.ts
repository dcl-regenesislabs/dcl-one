import type {
  Entity,
  IEngine,
  NativeCore,
  NativeUi,
  NativeUiHost,
  PBUiDropdownResult,
  PBUiInputResult,
  PointerEventsSystem
} from '@dcl/ecs'
import { InputAction } from '@dcl/ecs'
import * as components from '@dcl/ecs/dist/components'
import type { ReactEcs } from '../react-ecs'

// What a hook tells the core about the component being rendered (`NativeUi.mark`).
const HAS_HOOKS = 1
const HAS_EFFECT_TO_RUN = 2

type Deps = ReadonlyArray<unknown> | null | undefined

type StateHook = { value: unknown; queue: unknown[]; dispatch: (action: unknown) => void }
type EffectHook = { create?: () => unknown; destroy?: () => void; deps: Deps; pending: boolean; ran: boolean }
type MemoHook = { value: unknown; deps: Deps }

function sameDeps(next: Deps, previous: Deps): boolean {
  if (!next || !previous) return false
  for (let index = 0; index < previous.length && index < next.length; index++) {
    if (!Object.is(next[index], previous[index])) return false
  }
  return true
}

/**
 * What the renderer is given of the React and the react-ecs whose elements it renders. They are
 * this SDK's own (`./native-sdk`) for a scene built with it, and a scene's own where the
 * renderer is put under a scene that carries another build of them.
 * @internal
 */
export type NativeRendererOf = {
  /**
   * That React's `ReactCurrentDispatcher`: its hooks call whichever dispatcher is there.
   */
  dispatchers: { current: unknown }
  /**
   * The components the core reads the props of and does not call: `UiEntity`, `Label`,
   * `Button`, `Input`, `Dropdown`, `ScreenInsetArea` and `InteractableArea`, in that order. One
   * that is left undefined is called, as any other component is.
   */
  components: unknown[]
  /**
   * What those components read of the screen as they run, written into `into` for a render:
   * the scale factor; the canvas's width and height (NaN without a canvas); the top, left,
   * right and bottom of the screen inset area, and of the interactable area.
   */
  screen(into: number[]): void
}

/**
 * The renderer for a host whose native core renders the user interface (`NativeUi`), or
 * undefined when the host has none: on this engine's `UiTransform`, which is where a core that
 * the engine accepted is found.
 *
 * The core takes the place of React's reconciler and of the adapter in `./index`. A scene still
 * builds its elements with React, and its hooks are still React's functions: those call
 * whichever dispatcher React is pointed at, which is the one here for as long as the core is
 * rendering. A hook's state is kept under the core's number for the component instance.
 *
 * Where this differs from React: a state change shows at the next render (the UI system's, once
 * a tick) rather than at once, unless it was made by the component as it rendered; effects run
 * at the end of the render that brought them, not later; and a component function runs once a
 * render.
 *
 * The SDK's own components (`of.components`) are handed to the core, which does not call
 * them: it reads an element's props as the creator gave them and writes what the component
 * would have made of them. What those components read of the screen as they run (the scale
 * factor, the canvas, the two areas) goes to the core with each render instead.
 *
 * With a `rootEntity`, every entity the renderer makes is a child of it: a `UiCanvas` on that
 * entity then has the tree rendered to a texture and not to the screen.
 * @internal
 */
export function createNativeRenderer(
  engine: Pick<IEngine, 'getComponent' | 'addEntity' | 'removeEntity' | 'defineComponentFromSchema'>,
  pointerEvents: PointerEventsSystem,
  of: NativeRendererOf,
  rootEntity?: Entity
) {
  const UiTransform = components.UiTransform(engine)
  const UiText = components.UiText(engine)
  const UiBackground = components.UiBackground(engine)
  const UiInput = components.UiInput(engine)
  const UiInputResult = components.UiInputResult(engine)
  const UiDropdown = components.UiDropdown(engine)
  const UiDropdownResult = components.UiDropdownResult(engine)
  const UiInputBinding = components.UiInputBinding(engine)
  const Transform = components.Transform(engine)

  const found = (UiTransform as { __nativeCore?(): NativeCore | undefined }).__nativeCore?.()?.ui
  if (!found) return undefined
  const ui: NativeUi = found

  const entities = new Set<Entity>()

  // Hooks, by the core's number for the component instance they belong to.
  const hooks = new Map<number, unknown[]>()
  // the instance being rendered (0: none), its hooks once one has been asked for, and the next
  let rendering = 0
  let list: unknown[] | undefined
  let cursor = 0
  let toldOfEffect = false
  // the instance being rendered changed its own state, so it is rendered again
  let again = false

  function hook<T>(make: () => T): T {
    if (!rendering) {
      throw new Error('Invalid hook call. Hooks can only be called inside of the body of a function component.')
    }
    if (!list) {
      list = hooks.get(rendering)
      if (!list) {
        list = []
        hooks.set(rendering, list)
        ui.mark(HAS_HOOKS)
      }
    }
    if (cursor === list.length) list.push(make())
    return list[cursor++] as T
  }

  function useReducer(
    reducer: (state: any, action: any) => unknown,
    initialArg: unknown,
    init?: (arg: any) => unknown
  ) {
    const owner = rendering
    const state = hook<StateHook>(() => {
      const made: StateHook = {
        value: init ? init(initialArg) : initialArg,
        queue: [],
        // Applied the next time the component renders, in the order they were made.
        dispatch(action) {
          made.queue.push(action)
          if (rendering === owner) again = true
        }
      }
      return made
    })
    if (state.queue.length) {
      const queue = state.queue
      state.queue = []
      for (const action of queue) state.value = reducer(state.value, action)
    }
    return [state.value, state.dispatch]
  }

  const setTo = (state: unknown, action: unknown) => (typeof action === 'function' ? action(state) : action)
  const firstState = (initial: unknown) => (typeof initial === 'function' ? initial() : initial)

  function useMemo(create: () => unknown, deps: Deps) {
    let made = false
    const memo = hook<MemoHook>(() => {
      made = true
      return { value: create(), deps }
    })
    if (!made && !sameDeps(deps, memo.deps)) {
      memo.value = create()
    }
    memo.deps = deps
    return memo.value
  }

  const refuse = (name: string) => () => {
    throw new Error(`${name} is not supported by the native UI`)
  }

  const dispatcher = {
    useReducer,
    useState: (initial: unknown) => useReducer(setTo, initial, firstState),
    useEffect(create: () => unknown, deps: Deps) {
      const effect = hook<EffectHook>(() => ({ deps: undefined, pending: false, ran: false }))
      if (!effect.ran || !sameDeps(deps, effect.deps)) {
        effect.ran = true
        effect.create = create
        effect.pending = true
        if (!toldOfEffect) {
          toldOfEffect = true
          ui.mark(HAS_EFFECT_TO_RUN)
        }
      }
      effect.deps = deps
    },
    useRef: (initial: unknown) => hook(() => ({ current: initial })),
    useMemo,
    useCallback: (callback: unknown, deps: Deps) => useMemo(() => callback, deps),
    // a provider's value is put there as the core renders what is under it (`provide`)
    useContext: (context: { _currentValue: unknown }) => context._currentValue,
    readContext: (context: { _currentValue: unknown }) => context._currentValue,
    useDebugValue() {},
    useLayoutEffect: refuse('useLayoutEffect'),
    useInsertionEffect: refuse('useInsertionEffect'),
    useImperativeHandle: refuse('useImperativeHandle'),
    useId: refuse('useId'),
    useTransition: refuse('useTransition'),
    useDeferredValue: refuse('useDeferredValue'),
    useSyncExternalStore: refuse('useSyncExternalStore'),
    useMutableSource: refuse('useMutableSource')
  }

  // a listener is given the event, as the engine reported it
  function callbackOf(entity: number, name: string) {
    return (event: unknown) => {
      const callback = ui.callback(entity, name)
      if (callback) callback(event)
    }
  }

  const host: NativeUiHost = {
    call(type, props, id) {
      rendering = id
      list = undefined
      cursor = 0
      toldOfEffect = false
      again = false
      let returned = type(props)
      // A component that sets its own state as it renders is rendered again with it.
      for (let times = 0; again; times++) {
        if (times === 25) {
          throw new Error('Too many re-renders. React limits the number of renders to prevent an infinite loop.')
        }
        again = false
        cursor = 0
        returned = type(props)
      }
      rendering = 0
      return returned
    },
    addEntity() {
      const entity = engine.addEntity()
      if (rootEntity !== undefined) {
        Transform.createOrReplace(entity, { parent: rootEntity })
      }
      entities.add(entity)
      return entity
    },
    removeEntity(entity) {
      entities.delete(entity as Entity)
      engine.removeEntity(entity as Entity)
    },
    listen(entity, listener, on) {
      const opts = {
        button: InputAction.IA_POINTER,
        // We add this showFeedBack so the pointerEventSystem creates a PointerEvent component with our entity
        // This is needed for the renderer to know which entities are clickeables
        showFeedback: true
      }
      const pointerData = { entity: entity as Entity, opts }
      if (listener === 0) {
        if (on) pointerEvents.onPointerDown(pointerData, callbackOf(entity, 'onMouseDown'))
        else pointerEvents.removeOnPointerDown(entity as Entity)
      } else if (listener === 1) {
        if (on) pointerEvents.onPointerUp(pointerData, callbackOf(entity, 'onMouseUp'))
        else pointerEvents.removeOnPointerUp(entity as Entity)
      } else if (listener === 2) {
        if (on) pointerEvents.onPointerHoverEnter(pointerData, callbackOf(entity, 'onMouseEnter'))
        else pointerEvents.removeOnPointerHoverEnter(entity as Entity)
      } else if (listener === 3) {
        if (on) pointerEvents.onPointerHoverLeave(pointerData, callbackOf(entity, 'onMouseLeave'))
        else pointerEvents.removeOnPointerHoverLeave(entity as Entity)
      } else if (listener === 4) {
        if (on) pointerEvents.onPointerDrag(pointerData, callbackOf(entity, 'onMouseDrag'))
        else pointerEvents.removeOnPointerDrag(entity as Entity)
      } else if (listener === 5) {
        if (on) pointerEvents.onPointerDragLocked(pointerData, callbackOf(entity, 'onMouseDragLocked'))
        else pointerEvents.removeOnPointerDragLocked(entity as Entity)
      } else {
        if (on) pointerEvents.onPointerDragEnd(pointerData, callbackOf(entity, 'onMouseDragEnd'))
        else pointerEvents.removeOnPointerDragEnd(entity as Entity)
      }
    },
    results(entity, dropdown) {
      const of = dropdown ? 'uiDropdown' : 'uiInput'
      const resultComponentId = dropdown ? UiDropdownResult.componentId : UiInputResult.componentId
      engine
        .getComponent<PBUiInputResult | PBUiDropdownResult>(resultComponentId)
        .onChange(entity as Entity, (value) => {
          // an input is not sent back the value the renderer reported, which would drop keystrokes
          if (!dropdown) ui.reported(entity, value?.value as string | undefined)
          if ((value as PBUiInputResult)?.isSubmit) {
            const onSubmit = ui.callback(entity, 'onSubmit', of)
            if (onSubmit) onSubmit(value?.value)
          }
          const onChange = ui.callback(entity, 'onChange', of)
          if (onChange) onChange(value?.value)
        })
    },
    provide(provider, value) {
      const context = (provider as { _context: { _currentValue: unknown } })._context
      const before = context._currentValue
      context._currentValue = value
      return before
    },
    restore(provider, value) {
      ;(provider as { _context: { _currentValue: unknown } })._context._currentValue = value
    },
    effects(before, after) {
      rendering = 0
      // cleanups first: every effect of a component that is gone, and those about to run again
      for (const id of before) {
        const gone = id < 0
        const all = hooks.get(gone ? -id : id) as EffectHook[] | undefined
        if (!all) continue
        if (gone) hooks.delete(-id)
        for (const effect of all) {
          if (effect.destroy && (gone || effect.pending)) {
            const destroy = effect.destroy
            effect.destroy = undefined
            destroy()
          }
        }
      }
      for (const id of after) {
        for (const effect of (hooks.get(id) ?? []) as EffectHook[]) {
          if (effect.pending) {
            effect.pending = false
            const destroy = effect.create!()
            effect.destroy = typeof destroy === 'function' ? (destroy as () => void) : undefined
          }
        }
      }
    }
  }

  const renderer = ui.start(
    [
      UiTransform.componentId,
      UiText.componentId,
      UiBackground.componentId,
      UiInput.componentId,
      UiDropdown.componentId,
      UiInputBinding.componentId
    ],
    host,
    of.components
  )
  if (renderer === undefined) return undefined
  // a UI entity's value of these is the core's from here on, and is read from it
  for (const component of [UiTransform, UiText, UiBackground, UiInput, UiDropdown, UiInputBinding]) {
    ;(component as { __nativeCoreHoldsValues?(): void }).__nativeCoreHoldsValues?.()
  }

  // React's hooks call the dispatcher its internals point at, which is how the reconciler
  // itself gives them a component to work on.
  const dispatchers = of.dispatchers

  // What the core is told of the screen with each render: one array, filled again each time.
  const screen: number[] = [1, NaN, NaN, 0, 0, 0, 0, 0, 0, 0, 0]

  return {
    update: function (component: ReactEcs.JSX.ReactNode) {
      of.screen(screen)
      const before = dispatchers.current
      dispatchers.current = dispatcher
      try {
        ui.render(renderer, component, screen)
      } catch (error) {
        // the core has unmounted everything: no component is left to have hooks
        hooks.clear()
        throw error
      } finally {
        dispatchers.current = before
        rendering = 0
      }
    },
    getEntities: () => Array.from(entities)
  }
}
