import { describe, expect, it } from 'vitest'
import { changeSound, clickSound, hoverSound } from './uiSounds'

// DOMAIN: which of the HUD's controls sound, on a click, on the pointer coming onto one and on a
// value changing.
describe('HUD control sounds', () => {
  const at = (html: string, selector: string): Element => {
    document.body.innerHTML = html
    return document.querySelector(selector)!
  }
  const click = (html: string, selector: string): string | null => clickSound(at(html, selector))
  const hover = (html: string, selector: string, from: string | null = null): string | null => {
    const target = at(html, selector)
    return hoverSound(target, from != null ? document.querySelector(from) : null)
  }

  it('a button presses and highlights, from any of its children', () => {
    const html = '<button><span></span></button>'
    expect(click(html, 'span')).toBe('buttonPress')
    expect(hover(html, 'button')).toBe('buttonHover')
    // moving between the button's own children is not coming onto it again
    expect(hover(html, 'button', 'span')).toBeNull()
  })

  it('something that is not a control is silent', () => {
    expect(click('<div><p>words</p></div>', 'p')).toBeNull()
    expect(hover('<div><p>words</p></div>', 'p')).toBeNull()
    expect(clickSound(null)).toBeNull()
  })

  it('data-ui-sound picks the softer press, or a press with no highlight', () => {
    expect(click('<button data-ui-sound="soft"></button>', 'button')).toBe('buttonClose')
    expect(hover('<button data-ui-sound="soft"></button>', 'button')).toBe('buttonHover')
    expect(click('<button data-ui-sound="press"></button>', 'button')).toBe('buttonPress')
    expect(hover('<button data-ui-sound="press"></button>', 'button')).toBeNull()
  })

  it('a disabled control is silent, aria-disabled included', () => {
    for (const html of ['<button disabled></button>', '<button aria-disabled="true"></button>', '<div role="button" aria-disabled="true"></div>']) {
      expect(click(html, 'body > *')).toBeNull()
      expect(hover(html, 'body > *')).toBeNull()
    }
  })

  it('data-ui-sound="off" silences a control and everything under it', () => {
    expect(click('<div role="button" data-ui-sound="off"></div>', 'div')).toBeNull()
    const html = '<section data-ui-sound="off"><button><span></span></button><input type="range"></section>'
    expect(click(html, 'span')).toBeNull()
    expect(hover(html, 'button')).toBeNull()
    expect(changeSound(at(html, 'input'))).toBeNull()
  })

  it('a button that closes or dismisses, by its accessible name, has the softer press', () => {
    for (const label of ['Close', 'Close chat', 'close', 'Dismiss', 'Dismiss notification']) {
      expect(click(`<button aria-label="${label}"></button>`, 'button')).toBe('buttonClose')
      expect(hover(`<button aria-label="${label}"></button>`, 'button')).toBe('buttonHover')
    }
    // a name that only begins with the same letters is another button
    expect(click('<button aria-label="Closest places"></button>', 'button')).toBe('buttonPress')
    // and the button's own word wins
    expect(click('<button aria-label="Close" data-ui-sound="press"></button>', 'button')).toBe('buttonPress')
  })

  it('a control inside another sounds as itself', () => {
    const html = '<div role="button" class="row"><span class="name"></span><button aria-label="Close"></button></div>'
    expect(click(html, '.name')).toBe('buttonPress')
    expect(click(html, 'button')).toBe('buttonClose')
    // coming onto the inner one from the row is coming onto a control; going back is not
    expect(hover(html, 'button', '.name')).toBe('buttonHover')
    expect(hover(html, '.name', 'button')).toBeNull()
  })

  describe('a tab', () => {
    it('sounds its own press, and highlights', () => {
      expect(click('<button role="tab" aria-selected="false"></button>', 'button')).toBe('tabSelect')
      expect(hover('<button role="tab" aria-selected="false"></button>', 'button')).toBe('buttonHover')
    })

    it('is silent on a click while it is the selected one', () => {
      expect(click('<button role="tab" aria-selected="true"></button>', 'button')).toBeNull()
    })

    it('is also a button that says it selects a page, silent while that page is the current one', () => {
      expect(click('<button data-ui-sound="tab"></button>', 'button')).toBe('tabSelect')
      expect(click('<button data-ui-sound="tab" aria-current="page"></button>', 'button')).toBeNull()
    })
  })

  describe('a switch or checkbox', () => {
    it('sounds on or off by the state its click leaves it in, with no highlight', () => {
      expect(click('<input type="checkbox" role="switch" checked>', 'input')).toBe('toggleOn')
      expect(click('<input type="checkbox">', 'input')).toBe('toggleOff')
      expect(hover('<input type="checkbox">', 'input')).toBeNull()
      expect(click('<input type="checkbox" disabled>', 'input')).toBeNull()
    })

    it('is silent on its label: the click the browser then gives the checkbox is the one that sounds', () => {
      const html = '<label><span class="track"></span><input type="checkbox" checked></label>'
      expect(click(html, '.track')).toBeNull()
      expect(click(html, 'label')).toBeNull()
      expect(click(html, 'input')).toBe('toggleOn')
    })
  })

  describe("a menu's toggle row", () => {
    const row = (attrs: string, input = ''): string =>
      `<div role="menuitemcheckbox" ${attrs}><span class="name">Auto-Translate</span><label><span class="track"></span><input type="checkbox" role="switch" ${input}></label></div>`

    it('sounds the state the click gives it, from the row and from its switch', () => {
      // the row still announces the old state, the switch already holds the new one
      expect(click(row('aria-checked="false"'), '.name')).toBe('toggleOn')
      expect(click(row('aria-checked="true"'), '.name')).toBe('toggleOff')
      expect(click(row('aria-checked="false"', 'checked'), 'input')).toBe('toggleOn')
      expect(click(row('aria-checked="true"'), 'input')).toBe('toggleOff')
      expect(click(row('aria-checked="false"'), '.track')).toBeNull()
    })

    it('highlights as a row', () => {
      expect(hover(row('aria-checked="false"'), '.name')).toBe('buttonHover')
    })

    it('is silent while its switch is disabled, or while it is announced as disabled', () => {
      expect(click(row('', 'disabled'), '.name')).toBeNull()
      expect(click(row('aria-disabled="true"'), '.name')).toBeNull()
    })

    it('does not count a row with no switch as silent', () => {
      expect(click('<div role="menuitemcheckbox"><span class="name">Auto-Translate</span></div>', '.name')).toBe('toggleOn')
    })
  })

  describe('a dropdown', () => {
    it('presses on its field and on an option, with no highlight on either', () => {
      expect(click('<button aria-haspopup="listbox"></button>', 'button')).toBe('buttonPress')
      expect(hover('<button aria-haspopup="listbox"></button>', 'button')).toBeNull()
      for (const html of ['<button role="option"></button>', '<li role="option"><span></span></li>']) {
        expect(click(html, '[role="option"]')).toBe('buttonPress')
        expect(hover(html, '[role="option"]')).toBeNull()
      }
    })
  })

  describe('a button that opens a menu', () => {
    it('sounds the menu opening, by its popup or by its own word', () => {
      expect(click('<button aria-haspopup="menu" aria-expanded="false"></button>', 'button')).toBe('contextMenuOpen')
      expect(click('<button aria-haspopup="menu"></button>', 'button')).toBe('contextMenuOpen')
      expect(click('<button data-ui-sound="menu"></button>', 'button')).toBe('contextMenuOpen')
      expect(hover('<button data-ui-sound="menu"></button>', 'button')).toBe('buttonHover')
    })

    it('presses while its menu is open: that click closes it', () => {
      expect(click('<button aria-haspopup="menu" aria-expanded="true"></button>', 'button')).toBe('buttonPress')
      expect(click('<button data-ui-sound="menu" aria-expanded="true"></button>', 'button')).toBe('buttonPress')
    })
  })

  describe('a button that says it equips or unequips', () => {
    it('sounds the item going on or coming off, and highlights', () => {
      expect(click('<button data-ui-sound="equip">EQUIP</button>', 'button')).toBe('backpackEquip')
      expect(click('<span role="button" data-ui-sound="unequip">UNEQUIP</span>', 'span')).toBe('backpackUnequip')
      expect(hover('<button data-ui-sound="unequip" aria-label="Unequip Hat"></button>', 'button')).toBe('buttonHover')
      expect(click('<button data-ui-sound="equip" disabled>EQUIP</button>', 'button')).toBeNull()
    })

    it('sounds inside the card it belongs to, which presses as a button', () => {
      const html = '<button aria-label="Cool Hat"><span class="art"></span><span role="button" data-ui-sound="equip">EQUIP</span></button>'
      expect(click(html, '[role="button"]')).toBe('backpackEquip')
      expect(click(html, '.art')).toBe('buttonPress')
    })

    it('is not read from a name, which may be the name of a creator\'s item', () => {
      for (const label of ['Equip', 'EQUIP', 'Unequip', 'Unequip Hat']) {
        expect(click(`<button aria-label="${label}"></button>`, 'button')).toBe('buttonPress')
        expect(click(`<button>${label}</button>`, 'button')).toBe('buttonPress')
      }
    })
  })

  it('a map marker highlights and clicks with the sounds of the map', () => {
    expect(hover('<button data-ui-sound="map"><img></button>', 'img')).toBe('mapHover')
    expect(click('<button data-ui-sound="map"><img></button>', 'img')).toBe('mapClick')
    expect(click('<button data-ui-sound="map" disabled></button>', 'button')).toBeNull()
  })

  it('a control whose press the feature sounds highlights, and its click is silent here', () => {
    expect(hover('<button data-ui-sound="hover" aria-label="Zoom in"></button>', 'button')).toBe('buttonHover')
    expect(click('<button data-ui-sound="hover" aria-label="Zoom in"></button>', 'button')).toBeNull()
  })

  it('a slider sounds as its value changes, and no other field does unless it says so', () => {
    expect(changeSound(at('<input type="range">', 'input'))).toBe('sliderStep')
    expect(changeSound(at('<input type="range" disabled>', 'input'))).toBeNull()
    expect(changeSound(at('<input type="text">', 'input'))).toBeNull()
    expect(changeSound(at('<input type="checkbox">', 'input'))).toBeNull()
  })

  it('a search field sounds as its text changes', () => {
    expect(changeSound(at('<input type="text" data-ui-sound="typing">', 'input'))).toBe('searchInput')
    expect(changeSound(at('<input type="search" data-ui-sound="typing">', 'input'))).toBe('searchInput')
    expect(changeSound(at('<input type="text" data-ui-sound="typing" disabled>', 'input'))).toBeNull()
    expect(changeSound(at('<div data-ui-sound="off"><input type="text" data-ui-sound="typing"></div>', 'input'))).toBeNull()
  })
})
