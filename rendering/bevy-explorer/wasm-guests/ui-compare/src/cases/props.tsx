// `UiEntity`, `Label` and `Button` with props that change, appear and disappear: sizes and
// positions as numbers and as strings, a background's colour and texture, a label's text and
// how it is set, a button's variant and whether it is disabled.
//
// One thing is kept out: an optional prop whose value is written as 0 (the `sans-serif` font,
// a `top-left` alignment, a border 0 wide) is never followed by its absence. The SDK's adapter
// takes that for no change and goes on sending the 0.
import { Color4 } from '@dcl/sdk/math'
import ReactEcs, { Button, Label, ReactEcsRenderer, UiBackgroundProps, UiEntity, UiTransformProps } from '@dcl/sdk/react-ecs'
import { clock, turn } from '../clock'

const sizes: UiTransformProps[] = [
  { width: 100, height: 50 },
  { width: '50%', height: 'auto' },
  { width: 'auto', height: '25px' },
  { width: '120px' },
  {},
  { width: '10vw', height: '5vh', minWidth: 10, maxWidth: '90%', minHeight: '4px', maxHeight: 400 }
]

const places: UiTransformProps[] = [
  {},
  { positionType: 'absolute', position: { top: 4, left: '10%' } },
  { positionType: 'absolute', position: '8px 16px' },
  { positionType: 'relative', position: { bottom: '2%', right: 3 } },
  { position: 12 }
]

const spacing: UiTransformProps[] = [
  { margin: 4, padding: { top: 2, left: '5%' } },
  { margin: '4px 8px', padding: '1px 2px 3px 4px' },
  {},
  { margin: { top: 1, right: 2, bottom: 3, left: 4 } },
  { padding: 6 }
]

const flex: UiTransformProps[] = [
  { flexDirection: 'row', justifyContent: 'center', alignItems: 'center' },
  { flexDirection: 'column', alignSelf: 'stretch', flexWrap: 'wrap' },
  { flexDirection: 'row-reverse', alignContent: 'space-between', flexGrow: 1, flexShrink: 2, flexBasis: 30 },
  { display: 'none' },
  { display: 'flex', flex: 1, overflow: 'hidden' },
  { overflow: 'scroll', pointerFilter: 'block', justifyContent: 'space-evenly' },
  {}
]

const looks: UiTransformProps[] = [
  {},
  { opacity: 0.5, zIndex: 3 },
  { borderRadius: 4, borderWidth: 1, borderColor: Color4.Red() },
  { borderRadius: { topLeft: 2, bottomRight: '10%' }, borderWidth: { top: 2, left: 1 } },
  { borderColor: { top: Color4.Green(), right: Color4.Blue(), bottom: Color4.Black(), left: Color4.White() }, zIndex: -1 }
]

const backgrounds: (UiBackgroundProps | undefined)[] = [
  undefined,
  { color: Color4.create(0.1, 0.2, 0.3, 1) },
  { color: Color4.create(0.4, 0.5, 0.6, 0.5) },
  { texture: { src: 'images/a.png' } },
  { texture: { src: 'images/b.png', wrapMode: 'repeat', filterMode: 'bi-linear' }, textureMode: 'stretch' },
  {
    texture: { src: 'images/b.png' },
    textureMode: 'nine-slices',
    textureSlices: { top: 0.1, bottom: 0.2, left: 0.3, right: 0.4 },
    color: Color4.White()
  },
  { avatarTexture: { userId: '0x0000000000000000000000000000000000000001' }, textureMode: 'center' },
  { texture: { src: 'images/a.png' }, textureMode: 'stretch', uvs: [0, 0, 0, 1, 1, 1, 1, 0] },
  undefined
]

function Ui() {
  const t = clock.t
  return (
    <UiEntity uiTransform={{ width: '100%', height: '100%', flexDirection: 'column' }}>
      <UiEntity uiTransform={turn(sizes)} uiBackground={turn(backgrounds)} />
      <UiEntity uiTransform={{ width: 10 + t, height: 10, ...turn(places) }} />
      <UiEntity uiTransform={{ ...turn(spacing), ...turn(flex, 2) }} uiBackground={turn(backgrounds, 3)} />
      <UiEntity uiTransform={turn(looks)} uiBackground={{ color: Color4.create((t % 10) / 10, 0, 0, 1) }} />
      <UiEntity uiTransform={t % 4 < 2 ? undefined : turn(sizes)} />
      <UiEntity
        uiTransform={{ width: 200, height: 30 }}
        uiText={t % 5 === 0 ? undefined : { value: `entity text ${t}`, fontSize: turn([12, undefined, '2vw' as const]) }}
      />
      <Label value={`tick ${t}`} />
      <Label
        value={turn(['steady', 'steady', 'changed'], 2)}
        color={turn([undefined, Color4.Red(), Color4.create(0, 1, 0, 0.5)])}
        fontSize={turn([undefined, 14, '3vh' as const, 20])}
        font={turn([undefined, 'serif' as const, 'sans-serif' as const, 'monospace' as const])}
        textAlign={turn([undefined, 'top-left' as const, 'middle-center' as const, 'bottom-right' as const])}
        textWrap={turn([undefined, 'nowrap' as const, 'wrap' as const])}
        uiTransform={turn(sizes, 2)}
        uiBackground={turn(backgrounds, 2)}
      />
      <Button
        value={turn(['go', 'stop'], 3)}
        variant={turn([undefined, 'primary' as const, 'secondary' as const])}
        disabled={turn([undefined, false, true, true])}
        fontSize={turn([undefined, 18])}
        color={turn([undefined, undefined, undefined, undefined, Color4.Yellow()])}
        uiTransform={turn([undefined, { width: 80 }, { width: 80, height: 40 }])}
        uiBackground={turn([undefined, { color: Color4.Gray() }, { texture: { src: 'images/a.png' } }], 2)}
      />
      <Button value="plain" />
    </UiEntity>
  )
}

export function props() {
  ReactEcsRenderer.setUiRenderer(Ui)
}
