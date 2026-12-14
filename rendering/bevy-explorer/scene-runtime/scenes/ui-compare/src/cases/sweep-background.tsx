// Every prop of `uiBackground`, on `UiEntity`: a colour, each kind of texture with each way of
// wrapping and filtering it, how the texture is laid out, its slices and its coordinates.
import { Color4 } from '@dcl/sdk/math'
import { ReactEcsRenderer, UiEntity } from '@dcl/sdk/react-ecs'
import { ABSENT, Row, given, sweep } from '../sweep'

const some = Color4.create(0.2, 0.4, 0.6, 0.8)
const avatar = '0x0000000000000000000000000000000000000001'

// one prop of a background that also has a colour, so that it is there whatever the prop is
const field = (name: string, base: unknown, values: unknown[]): Row => ({
  name,
  component: UiEntity,
  base,
  values,
  props: (value) => ({ uiBackground: { color: some, ...given(name, value) } })
})

export const backgroundRows: Row[] = [
  {
    name: 'the whole prop',
    component: UiEntity,
    base: { color: some },
    values: [
      ABSENT,
      undefined,
      null,
      {},
      { color: undefined },
      { color: Color4.Red() },
      { texture: { src: 'images/a.png' } },
      { avatarTexture: { userId: avatar } },
      { textureMode: 'stretch' },
      { uvs: [] },
      { texture: undefined, avatarTexture: undefined },
      { texture: { src: 'images/a.png' }, avatarTexture: { userId: avatar } },
      { texture: undefined, avatarTexture: { userId: avatar }, color: Color4.Clear() },
      {
        texture: { src: 'images/b.png' },
        textureMode: 'nine-slices',
        textureSlices: { top: 0.1, bottom: 0.2, left: 0.3, right: 0.4 },
        color: Color4.White()
      }
    ],
    props: (value) => given('uiBackground', value)
  },
  {
    name: 'colour alone',
    component: UiEntity,
    base: some,
    values: [
      Color4.Red(),
      Color4.Clear(),
      Color4.Black(),
      Color4.create(1.5, -0.5, 0.123456789, 1),
      { r: 0.5, g: 0.5, b: 0.5, a: 0.5, extra: 1 }
    ],
    props: (value) => ({ uiBackground: { color: value } })
  },
  field('textureMode', 'stretch', [ABSENT, undefined, null, '', 'nine-slices', 'center', 'stretch']),
  field('textureSlices', { top: 0.1, bottom: 0.2, left: 0.3, right: 0.4 }, [
    ABSENT,
    undefined,
    { top: 0, bottom: 0, left: 0, right: 0 },
    { top: 1, bottom: 0.5, left: 0.25, right: 0.125 },
    { top: 0.5, bottom: 0.5, left: 0.5, right: 0.5, extra: 2 }
  ]),
  field(
    'uvs',
    [0, 0, 0, 1, 1, 1, 1, 0],
    [ABSENT, undefined, null, [], [0.5, 0.25], [0, 0, 0, 0, 0, 0, 0, 0], [1, 2, 3]]
  ),
  // The plain value in between has a way of wrapping and of filtering, neither written as 0:
  // the adapter takes a texture that gains `repeat` or `point`, which are, for one that has
  // not changed (`differs: zero inside a texture`).
  field('texture', { src: 'images/a.png', wrapMode: 'mirror', filterMode: 'tri-linear' }, [
    ABSENT,
    undefined,
    null,
    { src: 'images/b.png' },
    { src: '' },
    { src: 'images/b.png', wrapMode: 'repeat' },
    { src: 'images/b.png', wrapMode: 'clamp' },
    { src: 'images/b.png', wrapMode: 'mirror' },
    { src: 'images/b.png', wrapMode: 'bogus' },
    { src: 'images/b.png', wrapMode: '' },
    { src: 'images/b.png', wrapMode: undefined, filterMode: undefined },
    { src: 'images/b.png', filterMode: 'point' },
    { src: 'images/b.png', filterMode: 'bi-linear' },
    { src: 'images/b.png', filterMode: 'tri-linear' },
    { src: 'images/b.png', filterMode: 'bogus' },
    { src: 'images/c.png', wrapMode: 'mirror', filterMode: 'point' }
  ]),
  field('avatarTexture', { userId: avatar, wrapMode: 'mirror', filterMode: 'tri-linear' }, [
    ABSENT,
    undefined,
    null,
    { userId: '' },
    { userId: '0x0000000000000000000000000000000000000002' },
    { userId: avatar, wrapMode: 'repeat' },
    { userId: avatar, wrapMode: 'clamp', filterMode: 'tri-linear' },
    { userId: avatar, wrapMode: 'bogus', filterMode: 'bogus' },
    { userId: avatar, filterMode: 'point' }
  ])
]

export function sweepBackground() {
  ReactEcsRenderer.setUiRenderer(sweep(backgroundRows))
}
