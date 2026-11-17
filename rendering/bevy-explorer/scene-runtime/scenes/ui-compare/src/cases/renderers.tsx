// More than one renderer: the main one and those added with `addUiRenderer`, which are added,
// replaced, removed by name and removed with their entity, with each choice of screen area
// and with a stacking order. The engine in the test says how big the canvas is, so there is a
// scale factor, which the main renderer's virtual size changes at tick 19.
import { Entity, UiCanvasInformation, engine } from '@dcl/sdk/ecs'
import ReactEcs, { Label, ReactEcsRenderer, UiEntity } from '@dcl/sdk/react-ecs'
import { BEFORE_UI, clock } from '../clock'

function Main() {
  return (
    <UiEntity uiTransform={{ width: 400, height: 100 }}>
      <Label value={`main ${clock.t}`} fontSize={20} />
    </UiEntity>
  )
}

function Other() {
  return <Label value={`the other main ${clock.t}`} uiTransform={{ width: 300, margin: 10 }} />
}

function Second() {
  return <Label value={`second ${clock.t % 3}`} uiTransform={{ width: 200, height: 50 }} />
}

function Third() {
  return (
    <UiEntity uiTransform={{ width: '50%', height: '5vh' }}>
      <Label value="third" />
      {clock.t % 2 === 0 && <Label value="third, even" />}
    </UiEntity>
  )
}

export function renderers() {
  let first: Entity | undefined
  let second: Entity | undefined
  ReactEcsRenderer.setUiRenderer(Main)
  engine.addSystem(() => {
    switch (clock.t) {
      case 2:
        // what the test's engine said of the canvas, for the test to see that it was heard
        console.log(`canvas ${UiCanvasInformation.getOrNull(engine.RootEntity)?.width}`)
        break
      case 4:
        first = engine.addEntity()
        ReactEcsRenderer.addUiRenderer(first, Second)
        break
      case 7:
        second = engine.addEntity()
        ReactEcsRenderer.addUiRenderer(second, Third, { screenInset: 'none', zIndex: 5 })
        break
      case 10:
        ReactEcsRenderer.removeUiRenderer(first!)
        break
      case 13:
        // replaces the one this entity already has
        ReactEcsRenderer.addUiRenderer(second!, Second, { screenInset: 'interactable' })
        break
      case 16:
        // takes its renderer with it
        engine.removeEntity(second!)
        break
      case 19:
        ReactEcsRenderer.setUiRenderer(Other, { screenInset: 'none', virtualWidth: 1280, virtualHeight: 720 })
        break
      case 22:
        ReactEcsRenderer.addUiRenderer(first!, Third, { screenInset: 'none' })
        break
      case 25:
        ReactEcsRenderer.setUiRenderer(Main, { zIndex: 1 })
        break
      case 28:
        ReactEcsRenderer.addUiRenderer(first!, Third, { zIndex: 2 })
        break
    }
  }, BEFORE_UI - 1)
}
