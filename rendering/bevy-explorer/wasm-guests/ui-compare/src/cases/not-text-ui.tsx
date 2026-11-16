// A KNOWN DIFFERENCE in what is sent, held to what it is and not compared as equal
// (`text_that_is_not_text_in_a_user_interface` in `tests/ui.rs`): text that is not text, in a
// user interface. `not-text.ts` has what such text is, and what the two engines do with it in
// a component of the scene's: the SDK sends bytes no engine can read as the value, and the
// native core sends nothing for that value. Here it is every text a user interface's props
// have, and the same holds of each: the component that would have had the text is not sent
// that tick, the others of the same element are, and nothing throws.
//
// Every third tick each text is its prop's name and the first half of a surrogate pair; in
// the others it is the name and the tick, so that no value is ever what it was before.
import ReactEcs, { Button, Dropdown, Input, Label, ReactEcsRenderer, UiEntity } from '@dcl/sdk/react-ecs'
import { clock } from '../clock'

function text(name: string): string {
  return clock.t % 3 === 2 ? `${name}\ud83d` : `${name}${clock.t}`
}

const entity = (props: Record<string, unknown>) => ReactEcs.createElement('entity', props)

function Ui() {
  const t = clock.t
  // two keys that are not text, and are not each other: the elements change places
  const keyed = [
    <Label key={'key\ud83d'} value={`one key ${t}`} />,
    <Label key={'key\ud83e'} value={`another key ${t}`} />
  ]
  return (
    <UiEntity uiTransform={{ width: '100%', height: '100%', flexDirection: 'column' }}>
      <Label value={text('label')} fontSize={10 + t} />
      <Button value={text('button')} onMouseDown={() => {}} />
      <UiEntity uiText={{ value: text('uitext') }} uiTransform={{ width: 10 + t }} />
      <UiEntity uiTransform={{ elementId: text('element'), width: 20 } as any} uiText={{ value: `beside ${t}` }} />
      <UiEntity uiBackground={{ texture: { src: text('texture') } }} uiTransform={{ width: 30 + t }} />
      <UiEntity uiBackground={{ avatarTexture: { userId: text('avatar') } }} />
      <Label value={`a font ${t}`} fontSrc={text('font')} />
      <Input placeholder={text('placeholder')} />
      <Input value={text('typed')} />
      <Dropdown options={[text('option'), 'b']} />
      <Dropdown options={['a']} acceptEmpty emptyLabel={text('empty')} />
      {/* its first text is not text: it comes at 5 */}
      {t >= 5 && <Label value={text('late')} />}
      {/* a component given whole */}
      {entity({ uiText: { value: text('whole') } })}
      {entity({ uiInput: { placeholder: text('wholeinput'), disabled: false } })}
      {/* a choice and a size that are none there is: the SDK's own to make something of */}
      <UiEntity uiTransform={{ alignItems: 'cen\ud83d' as any, width: '10\ud83d' as any }} />
      {/* a string that is not text is still a string with something in it, which counts as true */}
      <Button value={`disabled ${t}`} disabled={'\ud83d' as any} onMouseDown={() => {}} />
      <UiEntity>{t % 2 ? keyed : [keyed[1], keyed[0]]}</UiEntity>
      <Label value={`bystander ${t}`} />
    </UiEntity>
  )
}

export function notTextUi() {
  ReactEcsRenderer.setUiRenderer(Ui)
}
