// Open the web client on a scene, let it run, and report what the scene logged: for looking at
// a real scene in the interpreter guest.
//
//     node look_web.mjs <url> <seconds> <screenshot.png>
//
// Prints the scene's log lines as they are first seen, then the page's console errors.
import { writeFileSync } from 'node:fs';
import { launch } from '../../source/local-harness/web-driver/driver.mjs';

const [url, seconds, shot] = process.argv.slice(2);
const driver = await launch({ url, headless: false, args: ['--enable-unsafe-webgpu'], windowSize: [1600, 900] });
try {
  await driver.ready({ timeout: 180_000 });
  const seen = new Set();
  const end = Date.now() + Number(seconds) * 1000;
  let frames;
  while (Date.now() < end) {
    try {
      frames = await driver.console('/scene_frames', { timeout: 5000 });
      const logs = JSON.parse(await driver.console('/scene_logs', { timeout: 5000 }));
      for (const line of Array.isArray(logs) ? logs : [String(logs)]) {
        const text = typeof line === 'string' ? line : JSON.stringify(line);
        if (!seen.has(text)) {
          seen.add(text);
          console.log(text.slice(0, 400));
        }
      }
    } catch (error) {
      // not in a scene yet, or the log is not JSON
      const raw = await driver.console('/scene_logs', { timeout: 5000 }).catch(() => undefined);
      if (raw && !seen.has(raw)) {
        seen.add(raw);
        console.log(String(raw).slice(0, 3000));
      }
    }
    await new Promise((resolve) => setTimeout(resolve, 2000));
  }
  console.log('frames:', frames);
  if (shot) writeFileSync(shot, await driver.screenshot());
  const errors = driver.consoleMessages().filter((message) => /error/i.test(JSON.stringify(message)));
  console.log(`${errors.length} console messages mentioning an error`);
  for (const message of errors.slice(0, 25)) console.log('  ', JSON.stringify(message).slice(0, 400));
} finally {
  await driver.close();
}
