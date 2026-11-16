// Count the frames a scene missed at each load size in the web client, for the wasm scene proof
// of concept. Opens the client in a Chrome window through the repo's web driver, polls
// `/scene_frames` once a second, and writes what bench_frames.py's `table` mode reads.
//
//     node bench_web.mjs <url> <seconds> <out.json>
//
// The window has to stay on screen: a hidden page stops animating.
import { writeFileSync } from 'node:fs';
import { launch } from '../../source/local-harness/web-driver/driver.mjs';

const [url, seconds, out] = process.argv.slice(2);
const driver = await launch({
  url,
  headless: false,
  args: ['--enable-unsafe-webgpu'],
  windowSize: [1600, 900],
});
try {
  await driver.ready({ timeout: 120_000 });
  const samples = [];
  // `/scene_logs` answers with the latest lines only, so the stage lines are kept as they pass
  const stages = new Set();
  // the guest's and the scene's own timing lines, with the tick they were first seen at
  const profiles = new Map();
  const end = Date.now() + Number(seconds) * 1000;
  while (Date.now() < end) {
    try {
      const frames = JSON.parse(await driver.console('/scene_frames', { timeout: 5000 }));
      samples.push([Date.now(), frames.tick, frames.frames, frames.missed]);
      if (samples.length % 5 === 1) {
        const logs = String(await driver.console('/scene_logs', { timeout: 5000 }));
        for (const line of logs.match(/load: \d+ moving entities from tick \d+/g) ?? []) stages.add(line);
        for (const line of logs.match(/(guest|scene|worker) profile: [^"\n]*/g) ?? []) {
          if (!profiles.has(line)) profiles.set(line, frames.tick);
        }
      }
    } catch {
      // not in the scene yet
    }
    await new Promise((resolve) => setTimeout(resolve, 1000));
  }
  writeFileSync(
    out,
    JSON.stringify({ samples, logs: [...stages].join('\n'), profiles: [...profiles].map(([line, tick]) => [tick, line]) })
  );
  console.log(`${samples.length} samples, ${stages.size} stages`);
} finally {
  await driver.close();
}
