// What the react-ecs of the Explorer's own SDK builds has that a published release has not: drag
// listeners, listeners that are given the event, a video behind an element, a tree that is
// rendered to a texture, and props for where an element is scrolled to and which of its bars
// are shown.
//
// As in `cases/interaction`, the scene plays the player: a system writes the results the engine
// would. The entities of a tree are numbered in the order they are made, children before their
// parents, from 512.
import { Entity, InputAction, PBPointerEventsResult, PointerEventType, PointerEventsResult, engine } from '@dcl/sdk/ecs'
import ReactEcs, { Button, Label, ReactEcsRenderer, UiEntity } from '@dcl/sdk/react-ecs'
import { BEFORE_UI, clock } from './clock'

const SURFACE = 512 as Entity
const BUTTON = 513 as Entity

let said = 'nothing yet'

// a listener says which it is and what it was given
function heard(name: string) {
  return (event: PBPointerEventsResult) => {
    said = `${name}: state ${event?.state} at ${event?.timestamp}`
    console.log(said)
  }
}

// Listeners of each kind, one of them there from tick 4, and a button that is disabled, which
// stops it hearing a press and not a drag. None is taken away: an SDK from before 7.29.0 leaves
// the engine told of a listener that is gone, which the rewrite's own tests hold it to.
function Drags() {
  const t = clock.t
  return (
    <UiEntity uiTransform={{ width: '100%', height: '100%', flexDirection: 'column' }}>
      <UiEntity
        uiTransform={{ width: 100, height: 100 }}
        onMouseDown={heard('down')}
        onMouseDrag={heard('drag')}
        onMouseDragLocked={heard('locked')}
        onMouseDragEnd={t < 4 ? undefined : heard('end')}
      />
      <Button
        value="hold"
        disabled={true}
        onMouseUp={heard('button up')}
        onMouseDragLocked={heard('button locked')}
      />
      <Label value={said} onMouseDragEnd={heard('label end')} />
    </UiEntity>
  )
}

function result(entity: Entity, state: PointerEventType, timestamp: number) {
  PointerEventsResult.addValue(entity, {
    button: InputAction.IA_POINTER,
    state,
    timestamp,
    tickNumber: clock.t,
    hit: undefined,
    analog: undefined
  })
}

function drags() {
  ReactEcsRenderer.setUiRenderer(Drags)
  engine.addSystem(() => {
    switch (clock.t) {
      case 3:
        result(SURFACE, PointerEventType.PET_DOWN, 1)
        // nothing listens for this yet
        result(SURFACE, PointerEventType.PET_DRAG_END, 2)
        break
      case 5:
        result(SURFACE, PointerEventType.PET_DRAG, 3)
        result(SURFACE, PointerEventType.PET_DRAG_LOCKED, 4)
        break
      case 6:
        result(SURFACE, PointerEventType.PET_DRAG_END, 5)
        break
      case 8:
        result(BUTTON, PointerEventType.PET_DRAG_LOCKED, 6)
        result(BUTTON, PointerEventType.PET_UP, 7)
        break
      case 13:
        result(SURFACE, PointerEventType.PET_DRAG, 8)
        result(SURFACE, PointerEventType.PET_DRAG_LOCKED, 9)
        break
      case 15:
        result(BUTTON, PointerEventType.PET_DRAG_LOCKED, 10)
        result(BUTTON, PointerEventType.PET_UP, 11)
        break
    }
  }, BEFORE_UI - 1)
}

const WHITE = { r: 1, g: 1, b: 1, a: 1 }

// A video behind an element: alone, with everything else a background has, and beside the two
// other kinds of texture, either of which is used in its place.
function Video() {
  const t = clock.t
  return (
    <UiEntity uiTransform={{ width: '100%', height: '100%', flexDirection: 'column' }}>
      <UiEntity
        uiTransform={{ width: 64, height: 36 }}
        uiBackground={{ videoTexture: { videoPlayerEntity: (700 + (t >> 2)) as Entity } }}
      />
      <UiEntity
        uiTransform={{ width: 64, height: 36 }}
        uiBackground={{
          color: WHITE,
          textureMode: 'stretch',
          videoTexture: { videoPlayerEntity: 701 as Entity, wrapMode: 'repeat', filterMode: 'point' }
        }}
      />
      <UiEntity
        uiTransform={{ width: 64, height: 36 }}
        uiBackground={
          t < 6
            ? { videoTexture: { videoPlayerEntity: 702 as Entity } }
            : { texture: { src: 'images/a.png' }, videoTexture: { videoPlayerEntity: 702 as Entity } }
        }
      />
      <UiEntity
        uiTransform={{ width: 64, height: 36 }}
        uiBackground={{
          avatarTexture: { userId: '0x0000000000000000000000000000000000000001' },
          videoTexture: { videoPlayerEntity: 703 as Entity }
        }}
      />
      <UiEntity
        uiTransform={{ width: 64, height: 36 }}
        uiBackground={t % 4 < 2 ? { videoTexture: { videoPlayerEntity: 704 as Entity } } : undefined}
      />
    </UiEntity>
  )
}

function video() {
  ReactEcsRenderer.setUiRenderer(Video)
}

// A tree rendered to a texture is a tree whose every entity is a child of one entity, beside the
// tree on the screen. It is taken away at tick 8.
function OnATexture() {
  return (
    <UiEntity uiTransform={{ width: 256, height: 128, flexDirection: 'column' }}>
      <Label value={`on a texture at ${clock.t}`} />
      <UiEntity uiTransform={{ width: 32, height: 32 }} uiBackground={{ color: WHITE }} />
    </UiEntity>
  )
}

function texture() {
  const screen = engine.addEntity()
  ReactEcsRenderer.setUiRenderer(() => <Label value="on the screen" />)
  ReactEcsRenderer.setTextureRenderer(screen, OnATexture)
  engine.addSystem(() => {
    if (clock.t === 8) ReactEcsRenderer.removeTextureRenderer(screen)
  }, BEFORE_UI - 1)
}

const BARS = ['both', 'hidden', 'horizontal', 'vertical'] as const
const TO = [undefined, 'second', { x: 0.5, y: 1 }, 'first', { x: 0, y: 0 }, { x: 0, y: 0.25 }]

// An element that scrolls: which of its bars are shown, by name, and where it is scrolled to, by
// the name of an element in it or by a point. Each comes and goes.
function Scrolls() {
  const t = clock.t
  return (
    <UiEntity
      uiTransform={{
        width: 200,
        height: 100,
        flexDirection: 'column',
        overflow: 'scroll',
        scrollVisible: t < 2 ? undefined : BARS[(t >> 1) % BARS.length],
        scrollPosition: TO[(t >> 1) % TO.length]
      }}
    >
      <UiEntity uiTransform={{ width: 180, height: 80, elementId: 'first' }} />
      <UiEntity uiTransform={{ width: 180, height: 80, elementId: 'second' }} />
    </UiEntity>
  )
}

function scroll() {
  ReactEcsRenderer.setUiRenderer(Scrolls)
}

export const explorer: Record<string, () => void> = {
  'explorer-drags': drags,
  'explorer-video': video,
  'explorer-texture': texture,
  'explorer-scroll': scroll
}
