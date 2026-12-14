// explorer-automation `SkyboxTests` (2): the Night/Day footer of the minimap, as unity-explorer's
// minimap draws it: the time of day beside a Night/Day button, which shows
// and hides the Auto switch and the time slider.
//
// | Unity test                 | Here                                                              | Class   |
// | TestSkyboxWidgetPresence   | the footer shows an HH:mm time; its button shows the switch and the slider | Partial |
// | TestModifySkyboxTime       | the engine's /time sets 18:00 and the footer shows it             | Partial |
//
// Partial:
// - The footer is a group named `Night/Day` in the minimap, which shows only while the rail's Map
//   button is pressed: every scenario shows the minimap first and puts it back as it found it. The
//   switch is named `Auto` by the label it sits in, the slider `Time of day`. The time label is a
//   span with no role, so the time is read from the footer's text.
// - TestModifySkyboxTime writes the slider's value; where a click lands on it depends on its
//   thumb, so the engine's `/time 18 0` stops the clock at 18:00 instead (the same 0.75 of the day).
//   The assertions are Unity's: the label is an HH:mm time within 17:50 to 18:10, and the Auto
//   switch reaches the state asked of it at each change. Added: the slider reads about 18 and is
//   enabled, and turning Auto on again puts the clock on the day cycle's time (`dayCycleHour` in
//   `/sky_state`), not on from 18:00. Unity restores the switch only; here the clock is put back
//   as found too.
//   Where the scene sets the time of day the switch and the slider are disabled and `/time` does
//   not move the sky, so every scenario first checks that the place it runs in does not hold it
//   (`sceneLocked` in `/sky_state`) and fails with that reason otherwise.
import assert from 'node:assert/strict'
import { spec, until, type Explorer, type Selector } from '../driver/index.ts'
import { showMinimap } from './pages.ts'

const scenario = spec(import.meta.url)

const CONTROL_TIMEOUT_MS = 20_000
const TEXT_TIMEOUT_MS = 10_000

const SKYBOX_BUTTON: Selector = { name: 'Night/Day', role: 'button' }
const FOOTER: Selector = { name: 'Night/Day', role: 'group' }
const AUTO: Selector = { name: 'Auto', role: 'switch' }
const SLIDER: Selector = { name: 'Time of day', role: 'slider' }

const TARGET_HOURS = 18
const TOLERANCE_MINUTES = 10

/** Click once the control is one a user could click, as explorer-automation's Click waits for it. */
async function press(explorer: Explorer, selector: Selector): Promise<void> {
  await explorer.hud.wait(selector, { state: 'actionable', timeoutMs: CONTROL_TIMEOUT_MS })
  await explorer.hud.click(selector)
}

/** Show the switch and the slider with the footer's button. */
async function openSkybox(explorer: Explorer): Promise<void> {
  await explorer.hud.wait(FOOTER, { timeoutMs: CONTROL_TIMEOUT_MS })
  if (!(await explorer.hud.isVisible(AUTO))) await press(explorer, SKYBOX_BUTTON)
  await explorer.hud.wait(AUTO, { timeoutMs: CONTROL_TIMEOUT_MS })
}

/** Hide them again with the same button. */
async function closeSkybox(explorer: Explorer): Promise<void> {
  await press(explorer, SKYBOX_BUTTON)
  await explorer.hud.waitHidden(AUTO, CONTROL_TIMEOUT_MS)
}

/** The time the footer shows, in minutes after midnight; undefined when its text holds no HH:mm. */
async function shownMinutes(explorer: Explorer): Promise<number | undefined> {
  const match = /\b([01]\d|2[0-3]):([0-5]\d)\b/.exec(await explorer.hud.text(FOOTER))
  return match ? Number(match[1]) * 60 + Number(match[2]) : undefined
}

/** The engine's sky clock: the hour (to the minute) and the speed, 0 when it is stopped. */
async function readClock(explorer: Explorer): Promise<{ hours: number; speed: number }> {
  const { after, speed } = await explorer.time()
  const [hours, minutes] = after.split(':').map(Number)
  return { hours: hours! + minutes! / 60, speed }
}

/** Wait for the Auto switch to read `on`. */
async function waitAuto(explorer: Explorer, on: boolean): Promise<void> {
  await until(() => explorer.hud.get(AUTO), (control) => control.checked === on, {
    timeoutMs: TEXT_TIMEOUT_MS,
    what: `the Auto switch to be ${on ? 'on' : 'off'}`
  })
}

/** Wait for the engine's clock to run (`running`) or to be stopped. */
async function waitClock(explorer: Explorer, running: boolean): Promise<void> {
  await until(() => readClock(explorer), (clock) => (clock.speed !== 0) === running, {
    timeoutMs: TEXT_TIMEOUT_MS,
    what: `the engine's clock to be ${running ? 'running' : 'stopped'}`
  })
}

/** These scenarios move the sky with the footer and `/time`, which a scene that holds the time of
 *  day does not allow. */
async function requirePlayersSky(explorer: Explorer): Promise<void> {
  const { sceneLocked } = await explorer.json<{ sceneLocked: boolean }>('/sky_state')
  assert.equal(sceneLocked, false, 'the scene here holds the time of day: run the Skybox scenarios where no scene does')
}

scenario('the minimap footer shows a time, and its button the switch and the slider', async ({ explorer }) => {
  await requirePlayersSky(explorer)
  const wasShown = await showMinimap(explorer, true)
  try {
    const footer = await explorer.hud.get(FOOTER)
    assert.match(footer.text, /\b\d{2}:\d{2}\b/, `the footer should show a HH:mm time of day: ${footer.text}`)
    await openSkybox(explorer)
    assert.ok(await explorer.hud.isVisible(AUTO), 'the footer should show the Auto switch')
    assert.ok(await explorer.hud.isVisible(SLIDER), 'the footer should show the time slider')
    await closeSkybox(explorer)
  } finally {
    await showMinimap(explorer, wasShown)
  }
})

scenario('with the day cycle off, the minimap footer shows the time the clock was set to', async ({ explorer }) => {
  await requirePlayersSky(explorer)
  const original = await readClock(explorer)
  const autoWasOn = original.speed !== 0
  const wasShown = await showMinimap(explorer, true)
  try {
    await openSkybox(explorer)
    // The footer sets its switch and its hour from the engine's first report after it opens. A
    // `/time` round trip of ours gives that report time to land before the press below.
    await readClock(explorer)
    await waitAuto(explorer, autoWasOn)
    if (autoWasOn) {
      await press(explorer, AUTO)
      await waitAuto(explorer, false)
      // the footer freezes the clock at the hour it shows: set the time only once that has landed
      await waitClock(explorer, false)
    }
    await closeSkybox(explorer)

    await explorer.time(TARGET_HOURS, 0)
    await openSkybox(explorer)
    await waitAuto(explorer, false)
    await until(() => shownMinutes(explorer), (minutes) => minutes !== undefined && Math.abs(minutes - TARGET_HOURS * 60) <= TOLERANCE_MINUTES, {
      timeoutMs: TEXT_TIMEOUT_MS,
      what: "the footer's time label to read an HH:mm time within 10 minutes of 18:00"
    })
    const slider = await explorer.hud.get(SLIDER)
    assert.equal(slider.disabled, false, 'the slider should react while the day cycle is off')
    assert.ok(Math.abs(Number(slider.value) - TARGET_HOURS) <= TOLERANCE_MINUTES / 60, `the slider should read about ${TARGET_HOURS}: ${slider.value}`)

    if (autoWasOn) {
      await press(explorer, AUTO)
      await waitAuto(explorer, true)
      await waitClock(explorer, true)
      // Auto runs the day cycle from where it is, not from the hour the clock was stopped at
      const { dayCycleHour } = await explorer.json<{ dayCycleHour: number }>('/sky_state')
      const { hours } = await readClock(explorer)
      const apart = Math.abs(hours - dayCycleHour)
      assert.ok(Math.min(apart, 24 - apart) <= TOLERANCE_MINUTES / 60, `the clock should be on the day cycle's time (${dayCycleHour}): ${hours}`)
    }
    await closeSkybox(explorer)
  } finally {
    await explorer.time(original.hours, original.speed)
    await showMinimap(explorer, wasShown)
  }
})
