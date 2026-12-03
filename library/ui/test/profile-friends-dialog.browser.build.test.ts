// @vitest-environment node
import { describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'

const browser = productionBrowser('test/consumer/profile-friends-dialog.tsx')

describe('when loading more Profile friends fails', () => {
  it.each([
    { width: 1440, height: 631, mutual: true },
    { width: 390, height: 604, mutual: false }
  ])(
    'should keep the title, Close and Try again visible at $width by $height',
    async ({ width, height, mutual }) => {
      await browser.session.send('Emulation.setDeviceMetricsOverride', {
        width,
        height,
        deviceScaleFactor: 1,
        mobile: width < 600
      })
      await browser.session.navigate(browser.origin + (mutual ? '?mutual' : ''))

      const geometry = await browser.evaluate<{
        outerScroll: number
        innerScroll: number
        titleShift: number
        closeShift: number
        retryClipped: boolean
        rowsAfterRetry: number
      }>(`(async () => {
      const settle = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      for (let i = 0; i < 120 && !document.querySelector('main button'); i++) await settle();
      document.querySelector('main button').click();
      await settle();
      const dialog = document.querySelector('dialog[open]');
      const button = (text) => [...dialog.querySelectorAll('button')].find(button => button.textContent.trim() === text);
      button('Load more').click();
      await settle();
      button('Load more').click();
      await settle();

      const title = dialog.querySelector('h2');
      const close = dialog.querySelector('button[aria-label="Close"]');
      const list = dialog.querySelector('ul');
      const retry = button('Try again');
      const initialTitleTop = title.getBoundingClientRect().top;
      const initialCloseTop = close.getBoundingClientRect().top;
      const retryBox = retry.getBoundingClientRect();
      const dialogBox = dialog.getBoundingClientRect();
      dialog.scrollTop = 100;
      list.scrollTop = 100;
      const result = {
        outerScroll: dialog.scrollTop,
        innerScroll: list.scrollTop,
        titleShift: title.getBoundingClientRect().top - initialTitleTop,
        closeShift: close.getBoundingClientRect().top - initialCloseTop,
        retryClipped: retryBox.bottom > Math.min(dialogBox.bottom, innerHeight)
      };
      retry.click();
      await settle();
      return {...result, rowsAfterRetry: list.querySelectorAll('li').length};
    })()`)

      expect(geometry).toMatchObject({
        outerScroll: 0,
        titleShift: 0,
        closeShift: 0,
        retryClipped: false,
        rowsAfterRetry: 41
      })
      expect(geometry.innerScroll).toBeGreaterThan(0)
    }
  )
})
