// @vitest-environment node
import { beforeEach, describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'

// Chrome takes the focus off a button the moment it gets `hidden`, which jsdom does not; PagedRail.test.tsx stands
// in for it there, and this suite checks the rail in Chrome itself.
const browser = productionBrowser('test/consumer/paged-rail-browser.tsx')

type Rail = 'three' | 'two'
type State = {
  /** The focused arrow or dot's name inside the rail, `body`, or the name of a focused field outside it. */
  focused: string
  focusVisible: boolean
  page: string | null
  previous: boolean
  next: boolean
  /** The arrows' opacity, or null without arrows. */
  arrows: string | null
}

// Two frames after the input, so React has committed, and past the arrows' 140ms fade.
const read = (rail: Rail) =>
  browser.evaluate<State>(`new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(()=>setTimeout(()=>{
    const root=document.getElementById('${rail}')
    const shown=(name)=>{const button=root.querySelector('button[aria-label='+name+']');return button!=null&&!button.hidden}
    const active=document.activeElement
    const name=active.getAttribute('aria-label')
    const arrows=root.querySelector('button[aria-label=Next]')?.parentElement
    resolve({
      focused:active===document.body?'body':root.contains(active)?name:'outside: '+name,
      focusVisible:active.matches(':focus-visible'),
      page:root.querySelector('[aria-current=true]')?.getAttribute('aria-label')??null,
      previous:shown('Previous'),
      next:shown('Next'),
      arrows:arrows?getComputedStyle(arrows).opacity:null
    })
  },250))))`)

/** Waits out the smooth scroll until the rail shows `page`, or until `ready` holds. */
const until = (rail: Rail, ready: string) =>
  browser.evaluate(`(async()=>{
    const root=document.getElementById('${rail}')
    const done=()=>${ready}
    for(let n=0;n<250&&!done();n++)await new Promise(resolve=>setTimeout(resolve,20))
    if(!done())throw new Error('${rail}: never ' + ${JSON.stringify(ready)})
  })()`)
const onPage = (rail: Rail, page: string) =>
  until(
    rail,
    `root.querySelector('[aria-current=true]')?.getAttribute('aria-label')===${JSON.stringify(page)}`
  )

const keys = { Tab: 9, Enter: 13 } as const
async function press(name: keyof typeof keys) {
  for (const type of ['keyDown', 'keyUp'] as const)
    await browser.session.send('Input.dispatchKeyEvent', {
      type,
      key: name,
      code: name,
      windowsVirtualKeyCode: keys[name],
      text: type === 'keyDown' && name === 'Enter' ? '\r' : undefined
    })
}

/** Tabs from the field before the rails to the rail's control named `name`. */
async function tabTo(rail: Rail, name: string) {
  await browser.evaluate(`document.querySelector('input[aria-label=Before]').focus()`)
  for (let n = 0; n < 20; n++) {
    await press('Tab')
    const at = await browser.evaluate<boolean>(
      `document.activeElement===document.querySelector('#${rail} button[aria-label=${JSON.stringify(name)}]')`
    )
    if (at) return
  }
  throw new Error(`${rail}: Tab never reached ${name}`)
}

const move = (x: number, y: number) =>
  browser.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y })

const centre = (selector: string) =>
  browser.evaluate<{ x: number; y: number }>(
    `(()=>{const box=document.querySelector(${JSON.stringify(selector)}).getBoundingClientRect();return{x:Math.round(box.left+box.width/2),y:Math.round(box.top+box.height/2)}})()`
  )

async function click(rail: Rail, name: string) {
  const { x, y } = await centre(`#${rail} button[aria-label=${name}]`)
  await move(x, y)
  for (const type of ['mousePressed', 'mouseReleased'] as const)
    await browser.session.send('Input.dispatchMouseEvent', {
      type,
      x,
      y,
      button: 'left',
      clickCount: 1
    })
}

/** Scrolls the rail's cards with the wheel, the way a hand scrolls them. */
async function wheel(rail: Rail, deltaX: number) {
  const { x, y } = await centre(`#${rail} > div > div:first-child`)
  await browser.session.send('Input.dispatchMouseEvent', {
    type: 'mouseWheel',
    x,
    y,
    deltaX,
    deltaY: 0
  })
}

const resize = (width: number) =>
  browser.evaluate(`document.getElementById('three').style.width='${width}px'`)

beforeEach(async () => {
  await move(0, 0)
  await browser.session.navigate(browser.origin)
  await browser.evaluate(
    '(async()=>{for(let n=0;n<100&&!document.querySelector("#two button[aria-label=Next]");n++)await new Promise(r=>setTimeout(r,20));await document.fonts.ready})()'
  )
})

describe('PagedRail in Chrome, where a button loses the focus the moment it is hidden', () => {
  describe('when the arrow that hides at an end has the keyboard focus', () => {
    it('should move the focus from Next to Previous on the last page, and keep the arrows shown', async () => {
      await tabTo('three', 'Next')
      await press('Enter')
      await onPage('three', 'Page 2')
      expect((await read('three')).focused).toBe('Next')
      await press('Enter')
      await onPage('three', 'Page 3')
      expect(await read('three')).toMatchObject({
        next: false,
        previous: true,
        focused: 'Previous',
        focusVisible: true,
        arrows: '1'
      })
      expect(browser.session.runtimeErrors).toEqual([])
    })

    it('should move the focus from Previous to Next on the first page', async () => {
      await wheel('three', 2000)
      await onPage('three', 'Page 3')
      await move(0, 0)
      await tabTo('three', 'Previous')
      await press('Enter')
      await onPage('three', 'Page 2')
      await press('Enter')
      await onPage('three', 'Page 1')
      expect(await read('three')).toMatchObject({
        previous: false,
        next: true,
        focused: 'Next',
        focusVisible: true,
        arrows: '1'
      })
      expect(browser.session.runtimeErrors).toEqual([])
    })

    it('should move the focus to Previous on a rail of two pages, where Previous was hidden when Next was pressed', async () => {
      await tabTo('two', 'Next')
      await press('Enter')
      await onPage('two', 'Page 2')
      expect(await read('two')).toMatchObject({
        next: false,
        focused: 'Previous',
        focusVisible: true
      })
      await press('Enter')
      await onPage('two', 'Page 1')
      expect(await read('two')).toMatchObject({
        previous: false,
        focused: 'Next',
        focusVisible: true
      })
    })

    it('should move the focus to Previous when a resize makes the page it shows the last', async () => {
      await tabTo('three', 'Next')
      await press('Enter')
      await onPage('three', 'Page 2')
      // 540px holds five cards: the eight travel 330px, one stride, so two pages and the second shown.
      await resize(540)
      await until('three', `root.querySelector('button[aria-label=Next]')?.hidden===true`)
      expect(await read('three')).toMatchObject({
        page: 'Page 2',
        next: false,
        focused: 'Previous'
      })
      expect(browser.session.runtimeErrors).toEqual([])
    })
  })

  describe('when the arrow the keyboard focused is then clicked with the pointer', () => {
    it('should not move the focus to the other arrow at the end', async () => {
      await tabTo('two', 'Next')
      await click('two', 'Next')
      await onPage('two', 'Page 2')
      const state = await read('two')
      expect(state).toMatchObject({ next: false, previous: true })
      expect(state.focused).not.toBe('Previous')
      expect(browser.session.runtimeErrors).toEqual([])
    })

    it('should hand the focus over again on a key press that follows the pointer press', async () => {
      await tabTo('three', 'Next')
      await click('three', 'Next')
      await onPage('three', 'Page 2')
      // Enter, with no pointer behind it, counts as a key press again.
      await press('Enter')
      await onPage('three', 'Page 3')
      expect(await read('three')).toMatchObject({
        next: false,
        focused: 'Previous',
        focusVisible: true
      })
    })
  })

  describe('when the keyboard focuses an arrow again after a pointer press', () => {
    it('should move the focus to Previous when a resize then makes the shown page the last', async () => {
      await click('three', 'Next')
      await onPage('three', 'Page 2')
      // One Tab brings keyboard focus into the rail; Chrome keeps `:focus-visible` on the arrow focused next.
      await press('Tab')
      await browser.evaluate(`document.querySelector('#three button[aria-label=Next]').focus()`)
      await resize(540)
      await until('three', `root.querySelector('button[aria-label=Next]')?.hidden===true`)
      expect(await read('three')).toMatchObject({
        page: 'Page 2',
        next: false,
        focused: 'Previous'
      })
    })
  })

  describe('when the arrow that hides does not have the keyboard focus', () => {
    it('should leave the focus where a pointer click put it, and fade the arrows once the pointer leaves', async () => {
      await click('three', 'Next')
      await onPage('three', 'Page 2')
      await click('three', 'Next')
      await onPage('three', 'Page 3')
      await move(0, 0)
      expect(await read('three')).toMatchObject({ next: false, focused: 'body', arrows: '0' })
    })

    it('should leave the focus on the page dot that takes the rail to its last page', async () => {
      await tabTo('three', 'Page 3')
      await press('Enter')
      await onPage('three', 'Page 3')
      expect(await read('three')).toMatchObject({ next: false, focused: 'Page 3' })
    })

    it('should leave the focus on a field outside the rail when the rail is scrolled to its end', async () => {
      await browser.evaluate(`document.querySelector('input[aria-label=Before]').focus()`)
      await wheel('three', 2000)
      await onPage('three', 'Page 3')
      expect(await read('three')).toMatchObject({ next: false, focused: 'outside: Before' })
    })

    it('should leave the focus on a field outside the rail when a resize makes the shown page the last', async () => {
      await wheel('three', 330)
      await onPage('three', 'Page 2')
      await browser.evaluate(`document.querySelector('input[aria-label=Before]').focus()`)
      await resize(540)
      await until('three', `root.querySelector('button[aria-label=Next]')?.hidden===true`)
      expect(await read('three')).toMatchObject({ page: 'Page 2', focused: 'outside: Before' })
    })

    it('should not take the focus back into the rail after a resize to one page drops its arrows', async () => {
      await tabTo('three', 'Next')
      // 870px holds all eight cards: one page, no arrows.
      await resize(870)
      await until('three', `root.querySelector('button[aria-label=Next]')==null`)
      expect(await read('three')).toMatchObject({ arrows: null, focused: 'body' })
      await resize(320)
      await until('three', `root.querySelector('button[aria-label=Next]')!=null`)
      await wheel('three', 2000)
      await onPage('three', 'Page 3')
      expect(await read('three')).toMatchObject({ next: false, focused: 'body' })
      expect(browser.session.runtimeErrors).toEqual([])
    })
  })
})
