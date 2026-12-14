import type { CrdtMessageBody, CrdtNetworkMessageBody } from '../../serialization/crdt/types'

/**
 * @public
 */
export type ReceiveMessage = CrdtMessageBody & {
  transportId?: number
  messageBuffer: Uint8Array
}

/**
 * @public
 */
export type ReceiveNetworkMessage = CrdtNetworkMessageBody & {
  transportId?: number
  messageBuffer: Uint8Array
}

/**
 * @public
 */
export type TransportMessage = Omit<ReceiveMessage, 'data'>

/**
 * What the SDK a scene was built with does that this one does not, for an engine that is given
 * to a bundle of that SDK in place of the bundle's own and is to do as that one did.
 * @public
 */
export type BuiltWith = {
  /**
   * The SDK is the one for scenes with an authoritative server, whose engine takes that
   * server's puts and leaves everything else about peers to the SDK's code outside the engine:
   *
   * - a message of type 8 (`AUTHORITATIVE_PUT_COMPONENT`) sets a component's value and its
   *   timestamp whatever the timestamp here is;
   * - messages of types 5 to 7, which name an entity as peers do, are passed over as unknown.
   *   The engine's crdt system defines no `NetworkEntity` or `NetworkParent` of its own, maps
   *   no entity, fixes no parent, and hands every transport one `Uint8Array`, of any length;
   * - what applying a message throws is logged, and the next message is gone on to;
   * - a value that arrives is not kept as what was last sent, so the same value set here
   *   afterwards is sent.
   */
  authoritativePuts?: boolean
}

/**
 * A native implementation of the bookkeeping behind last-write-wins components, which a host
 * may offer with its renderer transport. The components keep their values and their accessors;
 * the core keeps what was last sent and the timestamps, writes the values as bytes and, when
 * nothing else needs the messages, sends them.
 * @alpha
 */
export type NativeCore = {
  /**
   * The scene was built with an SDK that sent every component it took to change, changed or
   * not: with this, taking a component to change it forgets what was last sent of it, so that
   * it is sent again. For a bundle of such an SDK that is given this engine.
   */
  sendTouched?: boolean
  /**
   * Take over a component. `kind` is `'transform'` or the name of the component's protobuf
   * message. The three collections are the component's own: its values, the entities changed
   * since the last tick, and those whose next value is to be sent even if its bytes are the
   * ones sent last. False when the core cannot write that kind, and the component stays as
   * it is.
   */
  component(
    componentId: number,
    kind: string,
    data: Map<number, unknown>,
    dirty: Set<number>,
    resend: Set<number>
  ): boolean
  /**
   * The component's changes since they were last taken, as `getCrdtUpdates` yields them. With
   * `only`, the changes of those entities alone; the rest stay for `flush`.
   */
  updates(componentId: number, only?: Set<number>): CrdtMessageBody[]
  /**
   * The last-write-wins rule for a message that arrived. `[0]`: nothing changes. `[1]`: it
   * wins, and the caller stores its value. `[2, timestamp, data]`: it loses to what is here,
   * and that is what to answer with (no data: the component is not there).
   */
  receive(
    componentId: number,
    put: boolean,
    entity: number,
    timestamp: number,
    data: Uint8Array | undefined
  ): [number, number?, Uint8Array?]
  /** `[entity, timestamp]` for every entity the component has been written or told about. */
  timestamps(componentId: number): [number, number][]
  /** Have `flush` report what it writes for this component. */
  notify(componentId: number): void
  /**
   * Write the changes of every component the core has, then `extra` (messages the caller
   * wrote itself), then a delete for each of `deleted`, and send them. `received` is what the
   * engine sent back; `written` is `componentId, entity, 1 for a put or 0 for a delete` for
   * each message of a component asked about with `notify`.
   */
  flush(deleted: number[], extra: Uint8Array): { received: Promise<Uint8Array>; written: number[] }
  /**
   * Write the changes of every component the core has now, and keep them: the next `flush`
   * sends those as they are and looks for no others. For when there is something to wait for
   * between working out a tick's messages and sending the engine its own, during which a
   * scene may change more: that is the next tick's. The answer is what `flush` would have
   * given as `written`.
   *
   * It stops after the first component it has something to report of, for that component's
   * callbacks to be called before a later component is written. An answer that is not empty
   * is to be followed by `hold(true)`, which goes on from the next component; an empty one
   * is the end.
   *
   * With `only`, the one component's changes are written and kept with whatever is held: for
   * when some of every component is written by the caller, component by component.
   */
  hold?(resume?: boolean, only?: number): number[]
  /**
   * The numbers of the components the core writes that have anything to tell: one of any other
   * has no `updates` and nothing for `hold` to write. For going through the components one by
   * one without asking each.
   *
   * With `holding`, the next `flush` sends what is held and looks for no others even if
   * nothing has been held yet, as after a `hold` of one component that had nothing to write.
   */
  pending?(holding?: boolean): number[]
  /**
   * What the component's value for `entity` is written as, as it is now, whether the value is
   * the component's or one the core wrote itself. Undefined: it has none. The entity is the
   * key the component has the value under, which a scene can make something other than a
   * number.
   */
  bytes(componentId: number, entity: number): Uint8Array | undefined
  /** Whether that is anything other than `bytes`. */
  differs(componentId: number, entity: number, bytes: Uint8Array): boolean
  /**
   * The engine is one for a bundle of another SDK, and this is what that SDK does. With
   * `authoritativePuts`, a value that arrives and wins is no longer kept as what was last sent:
   * when the core stores the value itself it forgets what was, and otherwise that is the
   * caller's to say (`resend`). And a message the core was dealing with itself when something
   * threw (`NativeReceiving.next`) is handed back as if the core had not looked at it, for
   * the caller to fail on and log as that SDK does, where otherwise `next` throws.
   * An engine that is this SDK's in everything never calls it.
   */
  builtWith?(sdk: BuiltWith): void
  /**
   * An authoritative put for the entity is being applied: the entity's timestamp is the
   * message's from now on, whatever it was. The value is the caller's to store, and what was
   * last sent stays as it is. `data` is the value's bytes.
   */
  force?(componentId: number, entity: number, timestamp: number, data: Uint8Array): void
  /** The user interface rendered by the core, when it can do that too. */
  ui?: NativeUi
  /** The pointer results counted by the core as they arrive, when it can do that too. */
  input?: NativeInput
  /** Which tweens a tween system has anything to look at, when it can say that too. */
  tween?: NativeTween
  /**
   * The components' values and changed sets kept by the core, when it can do that too. A core
   * that has this is handed each component through `store.take`, and `component` is not asked.
   */
  store?: NativeStore
  /** What the engine sends back, dealt with by the core as far as it can, when it can do that too. */
  receiving?: NativeReceiving
}

/**
 * A native reader of what the engine sends back. Without it every message of a reply is read
 * into an object here and worked through at the start of the next tick. With it the reply to
 * the core's own send stays in the core, which deals with a message itself when everything
 * about it is the core's already: a put or a delete of a component the core writes, with no
 * `onChange` callback waiting, for an entity that is in use and that no other peer knows of,
 * while nothing but the network transport is beside the engine's. Any other message it hands
 * back as the bytes it arrived in, and this SDK's own code reads it and acts on it as it does
 * without a core. Messages are dealt with in the order they arrived, whoever deals with them.
 *
 * What a scene can tell: nothing, unless it replaces a component's `updateFromCrdt` or its
 * schema's `deserialize`, which are then not called for a message the core deals with.
 * @alpha
 */
export type NativeReceiving = {
  /**
   * From now on `flush` keeps the engine's reply, and `received` is empty. The two numbers are
   * those of the components that make an entity one other peers know of (`NetworkEntity` and
   * `SyncComponents`), whether or not the engine has them yet.
   */
  start(networkEntity: number, syncComponents: number): void
  /** How a value of a component the core writes is made from its bytes. */
  decoder(componentId: number, decode: (bytes: Uint8Array) => unknown): void
  /**
   * That many messages were read here (another transport's, or the engine's when they came
   * some other way) and wait in this SDK's own queue: `next` says when their turn is.
   */
  mark(count: number): void
  /**
   * `entity` is in use, as the entity container has it. The core deals with no message for an
   * entity it has not been told this of, so the first for any entity is handed back.
   */
  used(entity: number): void
  /** `entity` is no longer in use, nor is any earlier version of it. */
  removed(entity: number): void
  /**
   * Go on through what has arrived. A number: that many of the messages `mark` counted come
   * next. Bytes: messages of the engine's to read and deal with here. Undefined: that is all.
   * `alone` is whether nothing but the network transport is beside the engine's.
   */
  next(alone: boolean): number | Uint8Array | undefined
}

/**
 * A native home for what every last-write-wins component keeps: its values by entity and the
 * entities changed since the last tick. With it the accessors a scene calls most (`has`, `get`,
 * `getOrNull`, `getMutable`, `getMutableOrNull`, `iterator`, `dirtyIterator`, and the engine's
 * `getEntitiesWith`) are the core's own functions. Nothing a scene can see changes: a table is
 * in a `Map`'s order and is changed while it is being gone through as a `Map` is, the values
 * are the very objects the component stored, and `get` answers with the copy this SDK makes.
 *
 * It takes every last-write-wins component, whoever writes it: one the core cannot write as
 * bytes (a scene's own) is still written by its schema here, from the table.
 * @alpha
 */
export type NativeStore = {
  /** What a table's `get` and `getOrNull` answer with when the answer is not theirs to give. */
  absent: unknown
  /**
   * Take a component's store over. `data` and `dirty` are its own `Map` and `Set`, whose
   * entries become the table's, in their order. `kind` is `'transform'` or the name of the
   * component's protobuf message when the core may also write the component, as it does one
   * handed over with `NativeCore.component`: `written` in the answer says whether it will.
   * `definition` is the component's own `iterator`, `has` and `get`, by which `query` knows
   * the component again, and `copy` makes what `get` answers with from a stored value.
   *
   * Undefined when the core already has a component of that number, which then stays as it is.
   */
  take(
    componentId: number,
    kind: string | undefined,
    data: Map<number, unknown>,
    dirty: Set<number>,
    definition: { iterator: unknown; has: unknown; get: unknown },
    copy: (value: any) => unknown
  ): NativeTable | undefined
  /**
   * `engine.getEntitiesWith(...components)`, when every one of `components` is a component the
   * core has taken and still has the `iterator`, `has` and `get` it was taken with. Undefined
   * otherwise (a grow-only component among them, say), and the caller goes through them itself.
   */
  query(components: unknown[]): Iterable<[number, ...unknown[]]> | undefined
  /**
   * The entity a loop over `query([component])` comes to first whose value has `value` under
   * `name` (`===`), or null when it comes to none. Undefined when that query is not the core's
   * to answer, and the caller goes through the entities itself.
   */
  first?(component: unknown, name: string, value: unknown): number | null | undefined
}

/**
 * A component's store in the core.
 * @alpha
 */
export type NativeTable = {
  /** The core also writes the component, and is its `NativeCore` in every other way. */
  written: boolean
  /** The values: a `Map`'s `has`, `get`, `set`, `delete` and iterator, and no more of one. */
  data: Map<number, unknown>
  /** The changed entities: a `Set`'s `add`, `clear` and iterator, and no more of one. */
  dirty: Set<number>
  /** The entities whose next value is to be sent whatever its bytes: a `Set`'s `add`. */
  resend: Set<number>
  /** Whether the entity has a value, the component's or one the core holds as bytes. */
  has(entity: number): boolean
  /**
   * The copy of the entity's value. `absent` when the component has none: the caller looks for
   * one the core holds as bytes, and throws.
   */
  get(entity: number): unknown
  /** As `get`; null when there is no value at all, `absent` when the core holds one as bytes. */
  getOrNull(entity: number): unknown
  /** The value itself, the entity marked as changed; null when the component has none. */
  getMutableOrNull(entity: number): unknown
  /** `[entity, value]` for every value, the values as they are stored. */
  iterator(): Iterable<[number, unknown]>
  /** The changed entities. */
  dirtyIterator(): Iterable<number>
  /** Whether no entity is marked as changed. A core from before it had this has none. */
  unchanged?(): boolean
}

/**
 * A native account of which tweens can have changed, kept so that the tween systems need not go
 * through every entity with a `Tween` every tick to find, of nearly all of them, what they found
 * the tick before. The record behind `tweenSystem.tweenCompleted`, the steps of a sequence and
 * every decision stay with the SDK: all the core ever says is which entities there is no need
 * to look at.
 *
 * It can say that because `Tween`, `TweenState` and `TweenSequence` are its to write and to
 * receive: it knows which entities' values were marked as changed, replaced or deleted, and
 * which the engine sent. It errs toward naming an entity, which costs a look that changes
 * nothing. What it cannot know is a value changed through a reference a scene kept from an
 * earlier tick, without telling the component, which the engine is never sent either.
 *
 * An engine may have several tween systems, each with a record of its own: each says which it
 * is when it asks.
 * @alpha
 */
export type NativeTween = {
  /**
   * A tween system that is going to ask, and the numbers of the `Tween`, `TweenState` and
   * `TweenSequence` it reads. The answer is its number to ask with; undefined when the core has
   * not taken all three components, and the system goes through every tween as it does without
   * a core.
   */
  asks(tween: number, tweenState: number, tweenSequence: number): number | undefined
  /**
   * The entities whose `Tween` may have changed since the system last asked, or whose
   * `TweenState` may have become a completed one. False: none. True: any may have, which is the
   * answer the first time.
   */
  look(asker: number): number[] | boolean
  /**
   * The system's record of `entity` now says its tween has completed, or no longer says so.
   */
  completed(asker: number, entity: number, completed: boolean): void
  /**
   * The entities the system has as completed that have a `TweenSequence`, which are the ones a
   * step of a sequence may be due for. False: none. True: the core cannot say.
   */
  sequences(asker: number): number[] | boolean
}

/**
 * A native count of the pointer results a scene is sent, kept so that a question about them
 * can be answered without looking when nothing that could match has arrived, which is nearly
 * always. The results stay with `PointerEventsResult`, and every answer that is not "nothing"
 * is still worked out by the SDK from them: all the core ever says is that there is no need to.
 *
 * An input system's frame is the results whose timestamp is past the one its last frame ended
 * at. The core is told that timestamp (`frame`) and keeps, for each entity, the button and
 * state of each result past it. An engine may have several input systems and several
 * pointer-event systems, each with a frame or a list of deleted entities of its own: each says
 * which it is when it asks.
 * @alpha
 */
export type NativeInput = {
  /**
   * A system that is going to ask: 0 for an input system (`frame`, `has`), 1 for a
   * pointer-event system (`deletions`, `deleting`). The answer is its number to ask with.
   */
  asks(system: number): number
  /** `value` was appended to `PointerEventsResult` for `entity`, by the engine or by the scene. */
  result(entity: number, value: unknown): void
  /**
   * `entity` is being removed and its components have been told. Without an entity: entities
   * became removed that no component was told of.
   */
  deleted(entity?: number): void
  /**
   * An input system is starting a frame: a result is in it if its timestamp is past
   * `previous`. The answer is how many results have ever been appended. If that is what the
   * system was answered the last time, none has been since and there is none for it to find.
   * NaN, which is never what it was answered, when the core cannot say.
   */
  frame(asker: number, previous: number): number
  /**
   * Whether `entity` can have a result of `state` in the input system's frame, and of `button`
   * when one is given; with no state, any result; with no entity, whether any entity can.
   * False only when there is none.
   */
  has(asker: number, entity?: number, state?: number, button?: number): boolean
  /**
   * The entities `deleted` since the pointer-event system last asked. False: none. True: some
   * the core cannot name, so that any entity may have been removed.
   */
  deletions(asker: number): number[] | boolean
  /** Whether any has been `deleted` since the pointer-event system last asked for `deletions`. */
  deleting(asker: number): boolean
}

/**
 * A native implementation of what happens to a user interface's element tree once a scene has
 * described it: matching it against the last one, calling the functions that are components,
 * mounting and unmounting, and writing the UI components of each `entity` element. Those
 * components' values are the core's from then on, not the SDK's. The elements are React's, and
 * so are the rules for matching them.
 * @alpha
 */
export type NativeUi = {
  /**
   * A renderer, with nothing rendered: the number to `render` with. A scene with more than
   * one UI system starts one for each. `components` are the numbers of `UiTransform`, `UiText`,
   * `UiBackground`, `UiInput`, `UiDropdown` and `UiInputBinding`, in that order. Undefined when
   * the core has not taken all six, and the caller renders as it would without a core.
   *
   * `sdk` is the SDK's own UI components, which the core then does not call: an element of
   * one is written from its props as the creator gave them. In this order: `UiEntity`, `Label`,
   * `Button`, `Input`, `Dropdown`, `ScreenInsetArea`, `InteractableArea`. Any other function is
   * called, as all are without `sdk`.
   */
  start(components: number[], host: NativeUiHost, sdk?: unknown[]): number | undefined
  /**
   * Render the tree `root` describes: once a tick, before the tick's messages are sent.
   *
   * `screen` is what the SDK's own UI components read of the screen, as it is for this
   * rendering: the UI scale factor; the canvas's width and height, NaN when the engine has not
   * said; the top, left, right and bottom of the screen's inset area; and of the interactable
   * area. Eleven numbers.
   */
  render(renderer: number, root: unknown, screen?: number[]): void
  /**
   * From a hook, about the component being rendered. 1: it has hooks, so `effects` is to say
   * when it is unmounted. 2: it has an effect to run after this pass.
   */
  mark(what: number): void
  /**
   * The function an entity's latest props have under `name` (`onMouseDown`), or under `name`
   * of the component prop `of` (`onChange` of `uiInput`).
   */
  callback(entity: number, name: string, of?: string): ((...args: any[]) => void) | undefined
  /** What the engine reported as typed into an input, which is not to be sent back to it. */
  reported(entity: number, value: string | undefined): void
}

/**
 * What a `NativeUi` asks of the SDK while it renders.
 * @alpha
 */
export type NativeUiHost = {
  /**
   * Call a component, `type(props)`, and answer with what it returns. `id` is the core's
   * number for this instance of it, which is what its hooks are kept under.
   */
  call(type: (props: unknown) => unknown, props: unknown, id: number): unknown
  addEntity(): number
  removeEntity(entity: number): void
  /**
   * An entity has gained or lost a pointer listener: 0 `onMouseDown`, 1 `onMouseUp`,
   * 2 `onMouseEnter`, 3 `onMouseLeave`, 4 `onMouseDrag`, 5 `onMouseDragLocked`,
   * 6 `onMouseDragEnd`. The function to call is `callback`'s to say, and is called with the
   * event.
   */
  listen(entity: number, listener: number, on: boolean): void
  /** An entity's input (or dropdown) has an `onChange` or `onSubmit` for the first time. */
  results(entity: number, dropdown: boolean): void
  /** Make `value` the context's, under a provider. Answers with the value it had. */
  provide(provider: unknown, value: unknown): unknown
  restore(provider: unknown, value: unknown): void
  /**
   * The rendering is over. `before` is the instances whose effects are to be cleaned up: a
   * number for those of its effects that run again, a negative one for every effect of an
   * instance that is gone. `after` is the instances with effects to run. Both in order.
   */
  effects(before: number[], after: number[]): void
}

/**
 * @public
 */
export type Transport = {
  /**
   *  For Network messages its an Uint8Array[]. Due too the LiveKit MAX_SIZE = 13kb
   *  For Renderer & Other transports we send a single Uint8Array
   */
  send(message: Uint8Array | Uint8Array[]): Promise<void>
  onmessage?(message: Uint8Array): void
  filter(message: Omit<TransportMessage, 'messageBuffer'>): boolean
  type?: string
  /**
   * @alpha
   * Whether this transport may change the entities the renderer reserves (the root, the player,
   * the camera and the avatars). The transport to the renderer says yes, and a message that
   * arrives for such an entity by any other transport (one for peers, or one a scene made) is
   * dropped: it changes nothing here and is not passed on.
   */
  allowReservedEntities?: boolean
  /**
   * @alpha
   * The host's native core, when it has one, on the transport the core sends to.
   */
  core?: NativeCore
}
